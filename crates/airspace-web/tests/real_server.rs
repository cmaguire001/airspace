mod support;

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::SocketAddr;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use airspace_decl::GoLister;
use airspace_engine::{Engine, EngineDeps};
use airspace_host::Clock;
use airspace_host::fake::{FakeClock, FakeHost, FakePorts, FakeSpawner};
use airspace_model::{CounterIds, CpuList, HostFacts, HostSnapshot, MachineConfig, PressureSample};
use airspace_proto::{Message, Request, Response};
use airspace_server::{Caller, Running, ServerConfig, start};
use airspace_web::{WebConfig, serve};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use support::{HttpResponse, connect, exchange, post};

const GIB: u64 = 1 << 30;
const EPOCH: &str = "2026-12-11T00:00:00Z";
const MACHINE: &str = "\
[memory]
sample_interval = '20ms'
idle_sample_interval = '20ms'
[enforcement]
conflicts = []
[profiles.gaming]
max_threads = 4
";

struct NoGo;

impl GoLister for NoGo {
    fn list(&self, _dir: &Path, pattern: &str) -> io::Result<Vec<PathBuf>> {
        Err(io::Error::other(format!(
            "unexpected go list for {pattern}"
        )))
    }
}

struct Daemon {
    dir: tempfile::TempDir,
    config: PathBuf,
    running: Running,
    web: SocketAddr,
}

impl Daemon {
    fn start() -> Self {
        Self::with_clock(Arc::new(fake_clock()))
    }

    fn with_clock(clock: Arc<dyn Clock>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let config = dir.path().join("machine.toml");
        fs::write(&config, MACHINE).unwrap();
        let facts = HostFacts {
            name: "fake".into(),
            threads: 8,
            mem_total: 16 * GIB,
            l3_cpu0: CpuList::parse("0-7").unwrap(),
        };
        let machine = MachineConfig::resolve_with_state_dir(Some(MACHINE), &facts, &state).unwrap();
        let host = Arc::new(FakeHost::new(
            facts,
            HostSnapshot {
                sampled_at: EPOCH.parse().unwrap(),
                cpu_busy: (0..8).map(|cpu| (cpu, 0.0)).collect(),
                mem_available: 16 * GIB,
                mem_total: 16 * GIB,
                psi_cpu: PressureSample::default(),
                psi_memory: PressureSample::default(),
            },
        ));
        let server = ServerConfig::new(dir.path().join("run/aspc.sock"), &machine, &state);
        let engine = Engine::open(EngineDeps {
            state_dir: state,
            config_path: config.clone(),
            config: machine,
            clock,
            host,
            cgroups: None,
            spawner: Arc::new(FakeSpawner::new()),
            ports: Arc::new(FakePorts::new()),
            ids: Arc::new(CounterIds::default()),
            go: Arc::new(NoGo),
            in_process: false,
            zone: TimeZone::UTC,
        })
        .unwrap();
        let running = start(server, engine).unwrap();
        let web = serve(
            WebConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                lan: None,
                config_path: config.clone(),
                zone: TimeZone::UTC,
            },
            running.handle.clone(),
        )
        .unwrap();
        Self {
            dir,
            config,
            running,
            web: web.bound[0],
        }
    }

    fn local(&self, request: Request) -> Response {
        let events = self
            .running
            .handle
            .dispatch(Caller::Local, Message::Request(request))
            .unwrap();
        match events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Message::Response(response) => response,
            Message::Request(request) => panic!("expected a response, got {request:?}"),
        }
    }

    fn mint(&self) -> String {
        match self.local(Request::DashboardToken { rotate: false }) {
            Response::Token { token } => token,
            other => panic!("expected a token, got {other:?}"),
        }
    }

    fn queued_gate(&self) -> String {
        self.local(Request::HoldStarts {
            for_ms: None,
            until: None,
        });
        fs::write(
            self.dir.path().join("airspace.toml"),
            "version = 1\n[steps.unit]\nrun = 'true'\n[gates]\ndefault = ['unit']\n",
        )
        .unwrap();
        let repo = self.dir.path().to_str().unwrap();
        let Message::Request(request) = serde_json::from_value(json!({
            "type": "submit_gate", "repo": repo, "gate": "default", "steps": [], "base": null,
            "env": {}, "fallback_argv": null, "fail_fast": false, "deadline_ms": null,
            "guard": "off", "label": "history read", "client": "test",
        }))
        .unwrap() else {
            panic!("expected a gate request");
        };
        let Response::Accepted { id, .. } = self.local(request) else {
            panic!("expected a queued gate");
        };
        id
    }

    fn starts_held(&self) -> bool {
        match self.local(Request::Status {}) {
            Response::Status(status) => status.holds.starts.is_some(),
            other => panic!("expected status, got {other:?}"),
        }
    }

    fn write(&self, op: &str, token: Option<&str>, body: &str) -> HttpResponse {
        let authorization = token.map(|token| format!("Bearer {token}"));
        let mut headers = vec![("Content-Type", "application/json")];
        headers.extend(
            authorization
                .as_deref()
                .map(|value| ("Authorization", value)),
        );
        let response = post(self.web, &format!("/api/{op}"), &headers, body.as_bytes());
        if let Some(token) = token {
            assert!(!response.text().contains(token), "{}", response.text());
        }
        response
    }
}

fn fake_clock() -> FakeClock {
    FakeClock::new(SystemTime::try_from(EPOCH.parse::<Timestamp>().unwrap()).unwrap())
}

fn body(response: &HttpResponse) -> Value {
    serde_json::from_slice(&response.body).unwrap()
}

#[test]
fn hold_starts_over_http_obeys_the_servers_token_rule() {
    let daemon = Daemon::start();
    let token = daemon.mint();

    let missing = daemon.write("hold_starts", None, "{}");
    assert_eq!(missing.status, 401, "{}", missing.text());
    assert_eq!(body(&missing)["code"], "token_required");
    assert!(!daemon.starts_held());

    let wrong = if token.starts_with('0') {
        "1".repeat(64)
    } else {
        "0".repeat(64)
    };
    let refused = daemon.write("hold_starts", Some(&wrong), "{}");
    assert_eq!(refused.status, 403, "{}", refused.text());
    assert_eq!(body(&refused)["code"], "forbidden");
    assert!(!daemon.starts_held());

    let held = daemon.write("hold_starts", Some(&token), "{}");
    assert_eq!(held.status, 200, "{}", held.text());
    assert!(daemon.starts_held());

    daemon.local(Request::ReleaseStarts {});
    let Response::Applied { op, detail } = daemon.local(Request::HoldStarts {
        for_ms: None,
        until: None,
    }) else {
        panic!("a local hold_starts applies");
    };
    assert_eq!(body(&held), json!({"op": op, "detail": detail}));
}

#[test]
fn config_set_of_a_dashboard_key_is_refused_by_the_server_even_with_the_token() {
    let daemon = Daemon::start();
    let token = daemon.mint();
    let response = daemon.write(
        "config_set",
        Some(&token),
        r#"{"key":"dashboard.lan","value":"0.0.0.0:7461"}"#,
    );
    assert_eq!(response.status, 403, "{}", response.text());
    assert_eq!(body(&response)["code"], "forbidden");
    assert_eq!(fs::read_to_string(&daemon.config).unwrap(), MACHINE);
}

#[test]
fn a_dashboard_token_does_not_allow_socket_submission_tokens_on_serial_prove() {
    let daemon = Daemon::start();
    let token = daemon.mint();
    let response = daemon.write(
        "serial_prove",
        Some(&token),
        r#"{"repo":"/src/repo","step":"unit","unit":"a","runs":3,"submission_token":"socket-only"}"#,
    );
    assert_eq!(response.status, 403, "{}", response.text());
    assert_eq!(body(&response)["code"], "forbidden");
}

#[test]
fn browser_login_authenticates_reads_and_writes_across_navigation() {
    let daemon = Daemon::start();
    let token = daemon.mint();
    let addr = daemon.web;
    let origin = format!("http://{addr}");
    let form = format!("token={token}");
    let login = |origin: &str| {
        post(
            addr,
            "/login",
            &[
                ("Origin", origin),
                ("Content-Type", "application/x-www-form-urlencoded"),
            ],
            form.as_bytes(),
        )
    };
    assert_eq!(login("http://unknown.example").status, 403);
    let response = login(&origin);
    assert_eq!(response.status, 303);
    assert_eq!(response.header("location"), "/");
    assert!(!response.text().contains(&token));
    let cookie = response.header("set-cookie");
    assert!(cookie.contains("; HttpOnly; SameSite=Strict"));
    let cookie = cookie.split(';').next().unwrap();
    let read = |header: &str| {
        exchange(
            addr,
            format!("GET /profiles HTTP/1.1\r\nHost: {addr}\r\n{header}\r\n\r\n").as_bytes(),
        )
    };
    assert_eq!(read(&format!("Cookie: {cookie}")).status, 200);
    assert_eq!(read(&format!("Authorization: Bearer {token}")).status, 200);
    let mut stream = connect(addr);
    write!(
        stream,
        "GET /events?view=%2F HTTP/1.1\r\nHost: {addr}\r\nCookie: {cookie}\r\n\r\n"
    )
    .unwrap();
    let mut stream = BufReader::new(stream);
    let mut first = String::new();
    stream.read_line(&mut first).unwrap();
    assert_eq!(first, "HTTP/1.1 200 OK\r\n");
    read_event(&mut stream, "regions");
    let write = |extra: &[(&str, &str)]| {
        let mut headers = vec![("Cookie", cookie), ("Content-Type", "application/json")];
        headers.extend_from_slice(extra);
        post(addr, "/api/hold_starts", &headers, b"{}")
    };
    assert_eq!(write(&[]).status, 403);
    assert_eq!(write(&[("Origin", "http://unknown.example")]).status, 403);
    assert_eq!(write(&[("Origin", &origin)]).status, 200);
    assert!(daemon.starts_held());
    assert!(matches!(
        daemon.local(Request::DashboardToken { rotate: true }),
        Response::Token { .. }
    ));
    read_event(&mut stream, "signed-out");
    assert_eq!(read(&format!("Cookie: {cookie}")).status, 401);
}

fn read_event(stream: &mut impl BufRead, name: &str) {
    let mut line = String::new();
    let event = format!("event: {name}");
    loop {
        line.clear();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        if line.trim_end() == event {
            return;
        }
    }
}

fn request_socket(daemon: &Daemon, request: Request) -> Option<Message> {
    let mut socket = UnixStream::connect(daemon.dir.path().join("run/aspc.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(250)))
        .unwrap();
    let hello = Request::Hello {
        proto: airspace_proto::PROTOCOL,
        client: "test".into(),
        client_version: "0".into(),
    };
    airspace_proto::write_line(&mut socket, &Message::Request(hello)).unwrap();
    let mut socket = BufReader::new(socket);
    assert!(matches!(
        airspace_proto::read_line(&mut socket).unwrap(),
        Some(Message::Response(Response::Hello { .. }))
    ));
    airspace_proto::write_line(socket.get_mut(), &Message::Request(request)).unwrap();
    airspace_proto::read_line(&mut socket).expect("socket request stalled during the archive read")
}

#[test]
fn history_archive_cannot_stall_socket_status_or_cancel() {
    let daemon = Daemon::start();
    let token = daemon.mint();
    let archive = daemon.dir.path().join("state/ledger.blocked.jsonl");
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        &archive,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .unwrap();
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&archive)
        .unwrap();
    let (reply, waiting) = mpsc::channel();
    let addr = daemon.web;
    std::thread::spawn(move || {
        let request = format!(
            "GET /history HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        let _ = reply.send(exchange(addr, request.as_bytes()).status);
    });
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        assert!(matches!(
            request_socket(&daemon, Request::Status {}),
            Some(Message::Response(Response::Status(_)))
        ));
        assert!(
            matches!(request_socket(&daemon, Request::Cancel { id: "missing".into() }), Some(Message::Response(Response::Error { code, .. })) if code == "unknown_id")
        );
        if let Ok(status) = waiting.try_recv() {
            assert_eq!(status, 503);
            break;
        }
        assert!(Instant::now() < deadline, "archive read never returned");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(writer);
    check_history_worker_limit_and_timeout();
}

struct HistoryClock {
    clock: FakeClock,
    entered: Sender<()>,
    resume: Mutex<Receiver<()>>,
}

impl Clock for HistoryClock {
    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    fn wall(&self) -> SystemTime {
        if std::thread::current().name() == Some("airspace-http-dispatch") {
            let _ = self.entered.send(());
            let _ = self.resume.lock().unwrap().recv();
        }
        self.clock.wall()
    }
}

fn check_history_worker_limit_and_timeout() {
    let (entered, entering) = mpsc::channel();
    let (resume, paused) = mpsc::channel();
    let daemon = Daemon::with_clock(Arc::new(HistoryClock {
        clock: fake_clock(),
        entered,
        resume: Mutex::new(paused),
    }));
    let id = daemon.queued_gate();
    let addr = daemon.web;
    let token = daemon.mint();
    let get_history = move || {
        let request = format!(
            "GET /history HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        exchange(addr, request.as_bytes()).status
    };
    let pending = [get_history.clone(), get_history.clone()].map(std::thread::spawn);
    for _ in 0..2 {
        entering.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    let (extra, refused) = mpsc::channel();
    let third = get_history.clone();
    std::thread::spawn(move || {
        let _ = extra.send(third());
    });
    assert_eq!(
        refused.recv_timeout(Duration::from_millis(250)).unwrap(),
        503
    );
    assert!(entering.try_recv().is_err());
    assert!(matches!(
        request_socket(&daemon, Request::Status {}),
        Some(Message::Response(Response::Status(_)))
    ));
    assert!(
        matches!(request_socket(&daemon, Request::Cancel { id }), Some(Message::Response(Response::Applied { op, .. })) if op == "cancel")
    );

    for request in pending {
        assert_eq!(request.join().unwrap(), 503);
    }
    drop(resume);
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        if get_history() == 200 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expired history workers kept their slots"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
