use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use airspace_model::{
    CpuList, EnforcementMode, Guard, HostFacts, MachineConfig, MemoryMode, NewWork, Priority,
};

fn host(threads: u32, mem_total: u64) -> HostFacts {
    HostFacts {
        name: "workstation".into(),
        threads,
        mem_total,
        l3_cpu0: CpuList::parse("0-7,16-23").unwrap(),
    }
}

#[test]
fn no_file_resolves_every_published_default() {
    let facts = host(32, 64_424_509_440);
    let c = MachineConfig::resolve(None, facts.clone()).unwrap();
    assert_eq!(MachineConfig::resolve(Some(""), facts).unwrap(), c);

    assert_eq!(c.cpu.headroom_threads, 2);
    assert_eq!(c.cpu.window, Duration::from_secs(10));
    assert_eq!(c.cpu.start_charge, Duration::from_secs(10));

    assert_eq!(c.memory.mode, MemoryMode::Shadow);
    assert_eq!(c.memory.desktop_cushion, 4_509_715_660);
    assert_eq!(c.memory.growth_horizon, Duration::from_secs(5));
    assert_eq!(c.memory.sample_interval, Duration::from_millis(250));
    assert_eq!(c.memory.idle_sample_interval, Duration::from_secs(1));
    assert_eq!(c.memory.startup_settle, Duration::from_secs(2));
    assert_eq!(c.memory.large_cutoff, 8_375_186_227);
    assert_eq!(c.memory.unknown_estimate, 4_509_715_660);
    assert_eq!(c.memory.estimate_percentile, 95);
    assert!((c.memory.estimate_margin - 0.15).abs() < f64::EPSILON);
    assert_eq!(c.memory.estimate_margin_min, 268_435_456);
    assert_eq!(c.memory.history_runs, 100);
    assert_eq!(c.memory.min_runs_for_tail, 40);
    assert!((c.memory.cap_margin - 0.25).abs() < f64::EPSILON);
    assert_eq!(c.memory.cap_margin_min, 536_870_912);
    assert!((c.memory.retry_factor - 1.25).abs() < f64::EPSILON);
    assert_eq!(c.memory.cap_retries, 1);

    assert_eq!(c.pressure.window, Duration::from_secs(2));
    assert!((c.pressure.pause_some - 0.05).abs() < f64::EPSILON);
    assert!((c.pressure.urgent_full - 0.02).abs() < f64::EPSILON);
    assert!((c.pressure.stop_some - 0.10).abs() < f64::EPSILON);
    assert_eq!(c.pressure.stop_windows, 2);
    assert!((c.pressure.resume_some - 0.02).abs() < f64::EPSILON);
    assert_eq!(c.pressure.resume_windows, 2);

    assert_eq!(c.queue.backfill_age_limit, Duration::from_secs(600));
    assert_eq!(c.queue.client_grace, Duration::from_secs(30));
    assert_eq!(c.queue.ready_hold, Duration::from_secs(120));
    assert_eq!(c.queue.result_retention, Duration::from_secs(86_400));
    assert_eq!(c.queue.max_requeues, 3);

    assert_eq!(c.profile.default, "desk");
    assert_eq!(c.profiles.len(), 1);
    assert_eq!(c.profile("gaming"), None);
    let desk = c.profile("desk").unwrap();
    assert_eq!(desk.keep_cpus.to_string(), "");
    assert_eq!(desk.max_threads, 30);
    assert_eq!(desk.margin, 4_509_715_660);
    assert_eq!(desk.new_work, NewWork::Start);
    assert_eq!(desk.priority, BTreeMap::new());

    assert!(c.dashboard.enabled);
    assert_eq!(
        c.dashboard.listen,
        SocketAddr::from((Ipv4Addr::LOCALHOST, 7461))
    );
    assert_eq!(c.dashboard.lan, None);
    assert_eq!(
        c.dashboard.token_file.file_name().unwrap(),
        "dashboard.token"
    );
    assert_eq!(c.ports.range, 20_000..=29_999);
    assert_eq!(c.resources.setup_timeout, Duration::from_secs(300));
    assert_eq!(c.resources.teardown_timeout, Duration::from_secs(120));
    assert_eq!(c.resources.idle_teardown, Duration::from_secs(600));
    assert_eq!(c.gate.shard_target, Duration::from_secs(60));
    assert_eq!(c.gate.max_shards, 64);
    assert_eq!(c.gate.unknown_unit_duration, Duration::from_secs(5));
    assert_eq!(c.gate.default_timeout, Duration::from_secs(1800));
    assert_eq!(c.gate.guard, Guard::Write);
    assert_eq!(c.gate.guard_max_units, 16);
    assert_eq!(c.gate.prove_runs, 3);
    assert_eq!(c.stop.grace, Duration::from_secs(10));
    assert_eq!(c.sampler.history_interval, Duration::from_secs(60));
    assert_eq!(c.sampler.rotate_bytes, 67_108_864);
    assert_eq!(c.enforcement.mode, EnforcementMode::Auto);
    assert_eq!(c.enforcement.recheck, Duration::from_secs(30));
    assert_eq!(c.enforcement.conflicts.len(), 1);
    assert_eq!(c.enforcement.conflicts[0].name, "dp-referee");
    assert_eq!(
        c.enforcement.conflicts[0].socket,
        "$XDG_RUNTIME_DIR/dp-referee/dp-referee.sock"
    );
    assert!(c.route.enabled);
    assert_eq!(c.route.heavy, Vec::<String>::new());
}

#[test]
fn automatic_token_path_uses_the_state_directory() {
    let facts = host(32, 64_424_509_440);
    for input in [None, Some("[dashboard]\ntoken_file = 'auto'")] {
        let config =
            MachineConfig::resolve_with_state_dir(input, &facts, Path::new("/state/airspace"))
                .unwrap();
        assert_eq!(
            config.dashboard.token_file,
            Path::new("/state/airspace/dashboard.token")
        );
    }
}

#[test]
fn low_capacity_uses_absolute_floors_and_zero_threads_do_not_underflow() {
    for threads in [0, 1, 15, 16, 31] {
        let config = MachineConfig::resolve(None, host(threads, 0)).unwrap();
        assert_eq!(config.cpu.headroom_threads, 1);
        assert_eq!(config.memory.desktop_cushion, 2_147_483_648);
        assert_eq!(config.memory.large_cutoff, 4_294_967_296);
        assert_eq!(config.memory.unknown_estimate, 1_073_741_824);
        assert_eq!(
            config.profile("desk").unwrap().max_threads,
            threads.saturating_sub(1)
        );
    }
}

#[test]
fn gaming_resolves_with_only_one_dial_and_inherits_resolved_desk() {
    let before_desk = r#"
[profiles.gaming]
max_threads = 12
[profiles.desk]
keep_cpus = "0-1"
margin = "3GiB"
new_work = "hold-all"
priority = { dp = "high" }
"#;
    let defaults = MachineConfig::resolve(
        Some("[profiles.gaming]\nmax_threads = 12"),
        host(32, 64_424_509_440),
    )
    .unwrap();
    let configured = MachineConfig::resolve(Some(before_desk), host(32, 64_424_509_440)).unwrap();
    for (config, cpus, margin, new_work, priority) in [
        (defaults, "", 4_509_715_660, NewWork::Start, BTreeMap::new()),
        (
            configured,
            "0-1",
            3_221_225_472,
            NewWork::HoldAll,
            BTreeMap::from([("dp".to_owned(), Priority::High)]),
        ),
    ] {
        let gaming = config.profile("gaming").unwrap();
        assert_eq!(gaming.max_threads, 12);
        assert_eq!(gaming.keep_cpus.to_string(), cpus);
        assert_eq!(gaming.margin, margin);
        assert_eq!(gaming.new_work, new_work);
        assert_eq!(gaming.priority, priority);
    }
}

#[test]
fn gaming_example_uses_overrides_and_inherits_omitted_values() {
    let input = r#"
[profile]
default = "gaming"
[profiles.gaming]
keep_cpus = "0-7,16-23"
max_threads = 12
margin = "8GiB"
"#;
    let c = MachineConfig::resolve(Some(input), host(32, 64_424_509_440)).unwrap();
    assert_eq!(c.profile.default, "gaming");
    let gaming = c.profile("gaming").unwrap();
    assert_eq!(gaming.keep_cpus.to_string(), "0-7,16-23");
    assert_eq!(gaming.keep_cpus.count(), 16);
    assert_eq!(gaming.max_threads, 12);
    assert_eq!(gaming.margin, 8_589_934_592);
    assert_eq!(gaming.new_work, NewWork::Start);
    assert!(gaming.priority.is_empty());

    let configured = MachineConfig::resolve(
        Some(&format!(
            "{input}new_work = \"hold-heavy\"\npriority = {{ rucode = \"low\" }}"
        )),
        host(32, 64_424_509_440),
    )
    .unwrap();
    let gaming = configured.profile("gaming").unwrap();
    assert_eq!(gaming.new_work, NewWork::HoldHeavy);
    assert_eq!(
        gaming.priority,
        BTreeMap::from([("rucode".into(), Priority::Low)])
    );
}

#[test]
fn explicit_values_and_auto_references_resolve() {
    let input = r#"
[cpu]
headroom_threads = 3
[memory]
desktop_cushion = "3GiB"
[dashboard]
enabled = false
listen = "[::1]:80"
lan = "192.168.1.20:7461"
token_file = "/state/token"
[enforcement]
conflicts = []
[gate]
max_shards = 7
[profiles.other]
max_threads = "auto"
margin = "auto"
priority = {}
"#;
    let c = MachineConfig::resolve(Some(input), host(32, 64_424_509_440)).unwrap();
    assert_eq!(c.profile("other").unwrap().max_threads, 29);
    assert_eq!(c.profile("other").unwrap().margin, 3_221_225_472);
    assert!(!c.dashboard.enabled);
    assert_eq!(
        c.dashboard.listen,
        "[::1]:80".parse::<SocketAddr>().unwrap()
    );
    assert_eq!(
        c.dashboard.lan,
        Some(SocketAddr::from(([192, 168, 1, 20], 7461)))
    );
    assert_eq!(c.dashboard.token_file, Path::new("/state/token"));
    assert_eq!(c.enforcement.conflicts, Vec::new());
    assert_eq!(c.gate.max_shards, 7);
}

#[test]
fn config_errors_name_the_unknown_key_and_its_line() {
    for (input, key, line) in [
        ("sudden = 1\n", "sudden", 1),
        (
            "# start\n\n[cpu]\nwindow = '5s'\nwidnow = '5s'\n",
            "widnow",
            5,
        ),
        (
            "[profiles.gaming]\nmax_threads = 12\nboost = 'auto'\n",
            "boost",
            3,
        ),
        ("[profiles.desk]\n# comment\nboost = 1\n", "boost", 3),
        (
            "[[enforcement.conflicts]]\nname = 'old'\nsocket = '/socket'\nunknown = true\n",
            "unknown",
            4,
        ),
    ] {
        let error = MachineConfig::resolve(Some(input), host(32, 64_424_509_440)).unwrap_err();
        assert_eq!(error.line(), line, "{error}");
        assert!(error.to_string().contains(key), "{error}");
    }
}

#[test]
fn config_rejects_malformed_and_invalid_known_values() {
    for (input, key) in [
        ("[cpu\n", "cpu"),
        ("[cpu]\nheadroom_threads = -1\n", "headroom_threads"),
        ("[memory]\ndesktop_cushion = '3GB'\n", "desktop_cushion"),
        ("[memory]\nmode = 'other'\n", "mode"),
        ("[pressure]\npause_some = '101%'\n", "pause_some"),
        ("[profile]\ndefault = 'unknown'\n", "unknown"),
        ("[profiles.gaming]\nkeep_cpus = '4-2'\n", "keep_cpus"),
        ("[profiles.gaming]\nnew_work = 'stop'\n", "new_work"),
        ("[profiles.gaming.priority]\ndp = 'higher'\n", "higher"),
        ("[ports]\nrange = '29999-20000'\n", "range"),
        ("[dashboard]\nlisten = '127.0.0.1'\n", "listen"),
        ("[cpu]\nwindow = 'tomorrow'\n", "window"),
    ] {
        let error = MachineConfig::resolve(Some(input), host(32, 64_424_509_440)).unwrap_err();
        assert!(error.to_string().contains(key), "{error}");
    }
}
