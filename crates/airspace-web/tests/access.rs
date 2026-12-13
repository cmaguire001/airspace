mod support;

use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc;

use airspace_proto::{Message, Request, Response};
use support::{
    ScriptedBackend, connect, exchange, get, log_backend, log_read, log_reply, profiles_fixture,
    run, status_fixture,
};

const ARG_SECRET: &str = "synthetic-command-argument-secret";
const LOG_SECRET: &str = "synthetic-job-output-secret";

fn with_live_command() -> ScriptedBackend {
    let mut status = status_fixture();
    status
        .running
        .last_mut()
        .unwrap()
        .argv
        .push(ARG_SECRET.into());
    ScriptedBackend::script([
        (
            Request::Status {},
            Response::Status(Box::new(status)).into(),
        ),
        (
            Request::ProfileList {},
            Response::Profiles(profiles_fixture()).into(),
        ),
    ])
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
