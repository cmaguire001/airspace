mod support;

use std::fs;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use airspace_decl::GoLister;
use airspace_engine::{Engine, EngineDeps};
use airspace_host::fake::{FakeClock, FakeHost, FakePorts, FakeSpawner};
use airspace_model::{CounterIds, CpuList, HostFacts, HostSnapshot, MachineConfig, PressureSample};
use airspace_proto::{Message, Request, Response};
use airspace_server::{Caller, Running, ServerConfig, start};
use airspace_web::{WebConfig, serve};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};
use support::{HttpResponse, post};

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
    _dir: tempfile::TempDir,
    config: PathBuf,
    running: Running,
    web: SocketAddr,
}

impl Daemon {
    fn start() -> Self {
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
            clock: Arc::new(FakeClock::new(
                SystemTime::try_from(EPOCH.parse::<Timestamp>().unwrap()).unwrap(),
            )),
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
            _dir: dir,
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
