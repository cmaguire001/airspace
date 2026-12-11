use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use airspace_host::{
    ExitRecord, HostError, HostProbe, JobStdio, LinuxHost, PortProbe, ShimProgram, Signal,
    SpawnRequest, Spawned, Spawner,
};
use airspace_model::CpuList;
use jiff::Timestamp;

const SHIM_MARKER: &str = "__shim";

/// The test binary doubles as the shim: run with only this test selected, it hands the
/// arguments after the marker to `shim_main` and exits with its status. libtest's own banner
/// lands in the job's stdout, so log assertions look for lines rather than whole files.
#[test]
fn shim_entry() {
    let args: Vec<OsString> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == SHIM_MARKER) {
        std::process::exit(airspace_host::shim_main(args[at + 1..].iter().cloned()));
    }
}

fn host() -> LinuxHost {
    let shim = ShimProgram {
        program: std::env::current_exe().unwrap(),
        args: [
            "shim_entry",
            "--exact",
            "--quiet",
            "--nocapture",
            "--test-threads=1",
            "--",
            SHIM_MARKER,
        ]
        .map(OsString::from)
        .to_vec(),
    };
    LinuxHost::with_roots("/proc", "/sys", shim)
}

struct Job {
    dir: tempfile::TempDir,
}

impl Job {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn exit_file(&self) -> PathBuf {
        self.dir.path().join("exit.json")
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("job.log")
    }

    fn request(&self, command: &str) -> SpawnRequest {
        SpawnRequest {
            command: command.into(),
            cwd: self.dir.path().to_path_buf(),
            env: BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]),
            stdio: JobStdio::Log(self.log()),
            exit_file: self.exit_file(),
            affinity: None,
            cgroup_procs: None,
        }
    }

    fn log_lines(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn wait_exit(host: &LinuxHost, exit_file: &Path) -> ExitRecord {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(record) = host.read_exit(exit_file).unwrap() {
            return record;
        }
        assert!(
            Instant::now() < deadline,
            "no exit record at {}",
            exit_file.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn run(command: &str) -> (Job, ExitRecord) {
    let host = host();
    let job = Job::new();
    host.spawn(job.request(command)).unwrap();
    let record = wait_exit(&host, &job.exit_file());
    (job, record)
}

fn proc_stat_field(pid: u32, field: usize) -> u64 {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let after = &text[text.rfind(')').unwrap() + 2..];
    after.split(' ').nth(field - 3).unwrap().parse().unwrap()
}

fn wait_for_job_process(host: &LinuxHost, sid: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while host.session_usage(sid).unwrap().processes < 2 {
        assert!(Instant::now() < deadline, "the command never started");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn exit_3_is_recorded_as_exit_code_3() {
    let before = Timestamp::now();
    let (_job, record) = run("exit 3");
    assert_eq!(record.exit_code, Some(3));
    assert_eq!(record.signal, None);
    assert!(record.ended_at >= before && record.ended_at <= Timestamp::now());
}

#[test]
fn true_false_and_the_largest_status_are_recorded_exactly() {
    assert_eq!(run("true").1.exit_code, Some(0));
    assert_eq!(run("false").1.exit_code, Some(1));
    assert_eq!(run("exit 255").1.exit_code, Some(255));
}

#[test]
fn a_command_that_is_not_found_is_recorded_as_127() {
    let (_job, record) = run("airspace-no-such-command-x9");
    assert_eq!(record.exit_code, Some(127));
    assert_eq!(record.signal, None);
}

#[test]
fn the_exit_record_replaces_the_file_by_rename_and_leaves_no_temporary() {
    let host = host();
    let job = Job::new();
    fs::write(job.exit_file(), "stale").unwrap();
    let observer = job.dir.path().join("observer");
    fs::hard_link(job.exit_file(), &observer).unwrap();
    host.spawn(job.request("exit 3")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let record = loop {
        if let Ok(record) = host.read_exit(&job.exit_file()) {
            break record.unwrap();
        }
        assert!(Instant::now() < deadline, "exit file never became a record");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(record.exit_code, Some(3));
    assert_eq!(fs::read_to_string(&observer).unwrap(), "stale");
    let mut names: Vec<String> = fs::read_dir(job.dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["exit.json", "job.log", "observer"]);
    let raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(job.exit_file()).unwrap()).unwrap();
    assert_eq!(raw["exit_code"], 3);
    assert!(raw["signal"].is_null());
}

#[test]
fn killing_the_session_records_the_signal_and_no_exit_code() {
    let host = host();
    let job = Job::new();
    let Spawned { pid, .. } = host.spawn(job.request("sleep 30")).unwrap();
    thread::sleep(Duration::from_millis(100));
    wait_for_job_process(&host, pid);
    assert_eq!(host.signal_session(pid, Signal::TERM).unwrap(), 1);
    let record = wait_exit(&host, &job.exit_file());
    assert_eq!(record.signal, Some(15));
    assert_eq!(record.exit_code, None);
    let raw: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(job.exit_file()).unwrap()).unwrap();
    assert!(raw["exit_code"].is_null());
    assert_eq!(raw["signal"], 15);
}

#[test]
fn a_command_killed_by_sigkill_records_signal_9() {
    let (_job, record) = run("kill -KILL $$");
    assert_eq!(record.signal, Some(9));
    assert_eq!(record.exit_code, None);
}

#[test]
fn a_running_command_reports_a_resident_peak() {
    let (_job, record) = run("sleep 0.6");
    assert!(record.max_rss_kib > 0);
}

#[test]
fn the_start_token_matches_proc_and_the_shim_leads_its_session() {
    let host = host();
    let job = Job::new();
    let spawned = host.spawn(job.request("sleep 30")).unwrap();
    let pid = spawned.pid;
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    assert_eq!(spawned.start_token.boot_id, boot_id.trim());
    assert_eq!(spawned.start_token.starttime, proc_stat_field(pid, 22));
    assert_eq!(
        host.start_token(pid).unwrap(),
        Some(spawned.start_token.clone())
    );
    assert_eq!(proc_stat_field(pid, 6), u64::from(pid));
    wait_for_job_process(&host, pid);
    host.signal_session(pid, Signal::KILL).unwrap();
    wait_exit(&host, &job.exit_file());
}

#[test]
fn the_environment_is_exactly_the_one_given_and_cwd_is_applied() {
    let job = Job::new();
    let host = host();
    let mut request = job.request(r#"echo "foo=$FOO home=${HOME-unset}"; pwd"#);
    request.env.insert("FOO".into(), "bar baz".into());
    host.spawn(request).unwrap();
    wait_exit(&host, &job.exit_file());
    let lines = job.log_lines();
    assert!(
        lines.contains(&"foo=bar baz home=unset".to_owned()),
        "{lines:?}"
    );
    let cwd = fs::canonicalize(job.dir.path()).unwrap();
    assert!(lines.contains(&cwd.display().to_string()), "{lines:?}");
}

#[test]
fn log_stdio_appends_stdout_and_stderr_and_reads_stdin_from_dev_null() {
    let job = Job::new();
    fs::write(job.log(), "earlier\n").unwrap();
    let host = host();
    host.spawn(job.request(r#"echo out; echo err >&2; read line; echo "read=$?""#))
        .unwrap();
    wait_exit(&host, &job.exit_file());
    let lines = job.log_lines();
    assert_eq!(lines.first().map(String::as_str), Some("earlier"));
    for expected in ["out", "err", "read=1"] {
        assert!(
            lines.contains(&expected.to_owned()),
            "{expected}: {lines:?}"
        );
    }
}

#[test]
fn handed_descriptors_carry_the_commands_stdio() {
    let job = Job::new();
    let input = job.dir.path().join("in");
    let output = job.dir.path().join("out");
    let errors = job.dir.path().join("err");
    fs::write(&input, "from caller\n").unwrap();
    let host = host();
    let mut request = job.request("read line; echo \"got $line\"; echo oops >&2");
    request.stdio = JobStdio::Handed {
        stdin: OwnedFd::from(File::open(&input).unwrap()),
        stdout: OwnedFd::from(File::create(&output).unwrap()),
        stderr: OwnedFd::from(File::create(&errors).unwrap()),
    };
    host.spawn(request).unwrap();
    wait_exit(&host, &job.exit_file());
    let out = fs::read_to_string(&output).unwrap();
    assert!(out.lines().any(|line| line == "got from caller"), "{out:?}");
    assert_eq!(fs::read_to_string(&errors).unwrap(), "oops\n");
}

#[test]
fn affinity_limits_the_command_to_the_given_cpus() {
    let allowed = rustix::thread::sched_getaffinity(None).unwrap();
    let cpu = (0..rustix::thread::CpuSet::MAX_CPU)
        .rfind(|&cpu| allowed.is_set(cpu))
        .unwrap();
    let job = Job::new();
    let host = host();
    let mut request = job.request("grep Cpus_allowed_list /proc/self/status");
    request.affinity = Some(CpuList::parse(&cpu.to_string()).unwrap());
    host.spawn(request).unwrap();
    wait_exit(&host, &job.exit_file());
    let expected = format!("Cpus_allowed_list:\t{cpu}");
    assert!(job.log_lines().contains(&expected), "{:?}", job.log_lines());
}

#[test]
fn an_empty_affinity_is_refused_before_anything_starts() {
    let job = Job::new();
    let mut request = job.request("true");
    request.affinity = Some(CpuList::parse("").unwrap());
    assert!(matches!(
        host().spawn(request),
        Err(HostError::InvalidRequest(_))
    ));
    assert!(!job.log().exists());
}

#[test]
fn cgroup_placement_writes_zero_to_the_procs_file_before_exec() {
    let job = Job::new();
    let procs = job.dir.path().join("cgroup.procs");
    fs::write(&procs, "").unwrap();
    let host = host();
    let mut request = job.request("true");
    request.cgroup_procs = Some(procs.clone());
    host.spawn(request).unwrap();
    assert_eq!(wait_exit(&host, &job.exit_file()).exit_code, Some(0));
    assert_eq!(fs::read_to_string(&procs).unwrap(), "0");
}

#[test]
fn a_missing_procs_file_fails_the_spawn() {
    let job = Job::new();
    let mut request = job.request("true");
    request.cgroup_procs = Some(job.dir.path().join("absent/cgroup.procs"));
    assert!(matches!(host().spawn(request), Err(HostError::Io { .. })));
    assert!(!job.log().exists());
}

#[test]
fn signalling_a_session_with_no_job_group_signals_nothing() {
    let host = host();
    let job = Job::new();
    let Spawned { pid, .. } = host.spawn(job.request("true")).unwrap();
    wait_exit(&host, &job.exit_file());
    assert_eq!(host.signal_session(pid, Signal::TERM).unwrap(), 0);
}

#[test]
fn a_port_with_a_listener_is_not_free() {
    let listener = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    assert!(!host().is_free(port));
    assert!(!host().is_free(0));
}
