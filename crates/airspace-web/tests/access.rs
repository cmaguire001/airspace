mod support;

use std::io::{BufRead, BufReader, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use airspace_proto::{Message, Request, Response};
use airspace_server::{Caller, ServeError};
use airspace_web::{Backend, serve};
use support::{
    ScriptedBackend, connect, exchange, get, log_backend, log_read, log_reply, profiles_fixture,
    run, status_fixture,
};

const ARG_SECRET: &str = "synthetic-command-argument-secret";
const LOG_SECRET: &str = "synthetic-job-output-secret";

fn with_live_command() -> ScriptedBackend {
    ScriptedBackend::script([
        (
            Request::Status {},
            Response::Status(Box::new(live_status())).into(),
        ),
        (
            Request::ProfileList {},
            Response::Profiles(profiles_fixture()).into(),
        ),
    ])
}

fn live_status() -> airspace_proto::StatusDoc {
    let mut status = status_fixture();
    status
        .running
        .last_mut()
        .unwrap()
        .argv
        .push(ARG_SECRET.into());
    status
}

#[test]
fn unauthenticated_now_does_not_expose_command_arguments() {
    let addr = run(&with_live_command());
    let response = exchange(
        addr,
        format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes(),
    );
    assert!(get(addr, "/").text().contains(ARG_SECRET));
    assert!(!response.text().contains(ARG_SECRET));
    assert_eq!(response.status, 401);
}

#[test]
fn unauthenticated_now_events_do_not_expose_command_arguments() {
    let addr = run(&with_live_command());
    let mut stream = connect(addr);
    write!(
        stream,
        "GET /events?view=%2F HTTP/1.1\r\nHost: {addr}\r\n\r\n"
    )
    .unwrap();
    let mut wire = BufReader::new(stream);
    let mut status = String::new();
    wire.read_line(&mut status).unwrap();
    if status.contains(" 200 ") {
        let mut line = String::new();
        while !line.starts_with("data: ") {
            line.clear();
            assert_ne!(wire.read_line(&mut line).unwrap(), 0);
        }
        assert!(!line.contains(ARG_SECRET));
    }
    assert!(status.contains(" 401 "), "{status}");
}

#[test]
fn unauthenticated_full_log_does_not_expose_job_output() {
    let backend = log_backend([(
        log_read(0, 6),
        log_reply(0, 6, LOG_SECRET.into(), true, LOG_SECRET.len() as u64),
    )]);
    let addr = run(&backend);
    let path = "/gates/g-91c0/log/unit%20+%20test/6";
    let response = exchange(
        addr,
        format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes(),
    );
    assert!(get(addr, path).text().contains(LOG_SECRET));
    assert!(!response.text().contains(LOG_SECRET));
    assert_eq!(response.status, 401);
}

#[test]
fn unknown_hosts_are_rejected_before_pages_logs_events_and_writes() {
    let mut statuses = Vec::new();
    for (method, path, extra) in [
        ("GET", "/", ""),
        ("GET", "/gates/g-91c0/log/unit%20+%20test/6", ""),
        ("GET", "/events?view=%2F", ""),
        (
            "POST",
            "/api/hold_starts",
            "Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        ),
    ] {
        let backend = ScriptedBackend::reading();
        let addr = run(&backend);
        let host = format!("unknown.example:{}", addr.port());
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n{extra}{}",
            if extra.is_empty() { "\r\n" } else { "" }
        );
        let response = exchange(addr, request.as_bytes());
        statuses.push(response.status);
    }
    assert_eq!(statuses, [421, 421, 421, 421]);
}

#[test]
fn logout_during_a_pending_download_discards_the_chunk() {
    let (release, pending) = mpsc::channel();
    let backend = log_backend([(log_read(0, 6), support::Reply::Wait(pending))]);
    let addr = run(&backend);
    let origin = format!("http://{addr}");
    let login = support::post(
        addr,
        "/login",
        &[
            ("Origin", &origin),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        format!("token={}", support::LOGIN_TOKEN).as_bytes(),
    );
    assert_eq!(login.status, 303);
    let cookie = login
        .header("set-cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let request = format!(
        "GET /gates/g-91c0/log/unit%20+%20test/6 HTTP/1.1\r\nHost: {addr}\r\nCookie: {cookie}\r\n\r\n"
    );
    let download = std::thread::spawn(move || exchange(addr, request.as_bytes()));
    backend.wait_for_calls(3);
    let logout = support::post(
        addr,
        "/logout",
        &[("Origin", &origin), ("Cookie", &cookie)],
        b"",
    );
    let support::Reply::Document(chunk) =
        log_reply(0, 6, LOG_SECRET.into(), true, LOG_SECRET.len() as u64)
    else {
        unreachable!();
    };
    release.send(Message::Response(chunk)).unwrap();
    let response = download.join().unwrap();
    assert_eq!(response.status, 401);
    assert!(!response.text().contains(LOG_SECRET));
    assert_eq!(logout.status, 303);
}

#[test]
fn logout_during_page_render_returns_unauthorized() {
    let (release, pending) = mpsc::channel();
    let backend = ScriptedBackend::script([
        (Request::Status {}, support::Reply::Wait(pending)),
        (
            Request::ProfileList {},
            Response::Profiles(profiles_fixture()).into(),
        ),
    ]);
    let addr = run(&backend);
    let cookie = support::session(addr, support::LOGIN_TOKEN);
    let page_cookie = cookie.clone();
    let page = std::thread::spawn(move || support::session_get(addr, "/", &page_cookie));
    backend.wait_for_calls(1);
    assert_eq!(support::logout(addr, &cookie), 303);
    release
        .send(Message::Response(Response::Status(Box::new(live_status()))))
        .unwrap();
    let response = page.join().unwrap();
    assert_eq!(response.status, 401);
    assert!(!response.text().contains(ARG_SECRET));
}

struct PausingTokenReader {
    armed: Arc<AtomicBool>,
    pause: support::Pause,
}

impl Backend for PausingTokenReader {
    fn dashboard_token_matches(&self, token: &str) -> bool {
        if self.armed.swap(false, Ordering::Relaxed) {
            self.pause.once();
        }
        token == support::LOGIN_TOKEN
    }

    fn dispatch(&self, _: Caller, request: Message) -> Result<mpsc::Receiver<Message>, ServeError> {
        let response = match request {
            Message::Request(Request::Status {}) => Response::Status(Box::new(status_fixture())),
            Message::Request(Request::ProfileList {}) => Response::Profiles(profiles_fixture()),
            _ => panic!("unexpected dashboard query"),
        };
        let (send, receive) = mpsc::channel();
        send.send(Message::Response(response)).unwrap();
        Ok(receive)
    }
}

#[test]
fn stalled_token_read_leaves_logout_and_other_sessions_responsive() {
    let (pause, waiting, release) = support::Pause::new();
    let armed = Arc::new(AtomicBool::new(false));
    let addr = serve(
        support::config(),
        PausingTokenReader {
            armed: armed.clone(),
            pause,
        },
    )
    .unwrap()
    .bound[0];
    let cookie = support::session(addr, support::LOGIN_TOKEN);
    let other = support::session(addr, support::LOGIN_TOKEN);
    let stalled_cookie = cookie.clone();
    armed.store(true, Ordering::Relaxed);
    let stalled =
        std::thread::spawn(move || support::session_get(addr, "/", &stalled_cookie).status);
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();

    let (signed_out, signout_status) = mpsc::channel();
    let logout = std::thread::spawn(move || {
        signed_out.send(support::logout(addr, &cookie)).unwrap();
    });
    let (served, other_status) = mpsc::channel();
    let page = std::thread::spawn(move || {
        served
            .send(support::session_get(addr, "/", &other).status)
            .unwrap();
    });
    let timeout = Duration::from_secs(1);
    let signout = signout_status.recv_timeout(timeout);
    let response = other_status.recv_timeout(timeout);
    release.send(()).unwrap();
    logout.join().unwrap();
    page.join().unwrap();

    assert_eq!(
        signout,
        Ok(303),
        "logout waited for another session's token read"
    );
    assert_eq!(
        response,
        Ok(200),
        "another session waited for the token read"
    );
    assert_eq!(stalled.join().unwrap(), 401);
}
