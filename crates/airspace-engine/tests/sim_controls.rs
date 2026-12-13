mod sim_support;

use std::fs;

use airspace_proto::{GateState, Guard, Outcome, ProfileSource, Request, Response, ShardState};
use sim_support::{Sim, control, outcome};

const SINGLE: &str = "version = 1\n[steps.unit]\nrun = 'test {units}'\nunits = ['*.case']\nshards = 2\n[gates]\ndefault = ['unit']\n";

#[test]
fn profile_duration_expires_exactly_and_replays() {
    let sim = Sim::new("[profiles.work]\nmax_threads = 3\n", None);
    let mut engine = sim.open();
    control(
        &mut engine,
        Request::ProfileUse {
            name: "work".into(),
            for_ms: Some(3_600_000),
            until: None,
        },
    );
    let status = engine.status();
    assert_eq!(
        (
            status.mode.as_str(),
            status.profile.source,
            status.profile.until.as_deref()
        ),
        ("work", ProfileSource::Set, Some("2026-12-11T01:00:00Z"))
    );
    drop(engine);
    let mut engine = sim.open();
    assert_eq!(engine.status().mode, "work");
    sim.tick(&mut engine, 3_599_999);
    assert_eq!(engine.status().mode, "work");
    sim.tick(&mut engine, 1);
    let status = engine.status();
    assert_eq!(
        (
            status.mode.as_str(),
            status.profile.source,
            status.profile.until
        ),
        ("desk", ProfileSource::Default, None)
    );
    let records = sim.rows("ledger.jsonl");
    let profiles = records
        .iter()
        .filter(|r| r["rec"]["type"] == "profile_set")
        .map(|r| &r["rec"])
        .collect::<Vec<_>>();
    assert_eq!(profiles.len(), 2);
    assert_eq!(
        profiles[1],
        &serde_json::json!({"type":"profile_set","ts":"2026-12-11T01:00:00Z","name":"desk","source":"default","until":null})
    );
    drop(engine);
    let engine = sim.open();
    assert_eq!(engine.status().mode, "desk");
}

#[test]
fn profile_unknown_and_invalid_config_leave_controls_and_file_intact() {
    let config = "# host settings\n[cpu]\nheadroom_threads = 1 # keep this\n";
    let sim = Sim::new(config, None);
    let mut engine = sim.open();
    for (request, code) in [
        (
            Request::ProfileUse {
                name: String::new(),
                for_ms: None,
                until: None,
            },
            "unknown_profile",
        ),
        (
            Request::ProfileUse {
                name: "missing".into(),
                for_ms: None,
                until: None,
            },
            "unknown_profile",
        ),
        (
            Request::ProfileUse {
                name: "desk".into(),
                for_ms: Some(1),
                until: Some("bad".into()),
            },
            "bad_request",
        ),
        (
            Request::ProfileUse {
                name: "desk".into(),
                for_ms: None,
                until: Some("bad".into()),
            },
            "bad_request",
        ),
        (
            Request::ConfigSet {
                key: "cpu.headroom_threads".into(),
                value: "-1".into(),
            },
            "decl_invalid",
        ),
        (
            Request::ConfigSet {
                key: String::new(),
                value: "1".into(),
            },
            "decl_invalid",
        ),
    ] {
        assert_eq!(
            engine
                .control(
                    airspace_proto::Message::Request(request),
                    airspace_engine::CallerKind::Local
                )
                .unwrap_err()
                .code(),
            code
        );
        assert_eq!(engine.status().mode, "desk");
        assert_eq!(fs::read_to_string(&sim.config).unwrap(), config);
    }
}

#[test]
fn atomic_config_update_keeps_comments_and_applies_on_next_tick() {
    use std::io::Read as _;
    let sim = Sim::new(
        "# host settings\n[cpu]\nheadroom_threads = 7 # keep this\n",
        None,
    );
    let mut old = fs::File::open(&sim.config).unwrap();
    let mut engine = sim.open();
    let (id, _) = sim.submit_run(&mut engine, 2, 2);
    sim.tick(&mut engine, 1);
    assert_eq!(engine.queue()[0].reason, "cpu");
    let reply = control(
        &mut engine,
        Request::ConfigSet {
            key: "cpu.headroom_threads".into(),
            value: "6".into(),
        },
    );
    assert!(matches!(reply, Response::Applied { op, .. } if op == "config_set"));
    assert_eq!(
        fs::read_to_string(&sim.config).unwrap(),
        "# host settings\n[cpu]\nheadroom_threads = 6 # keep this\n"
    );
    let mut old_text = String::new();
    old.read_to_string(&mut old_text).unwrap();
    assert_eq!(
        old_text,
        "# host settings\n[cpu]\nheadroom_threads = 7 # keep this\n"
    );
    sim.tick(&mut engine, 1);
    assert_eq!(engine.status().running[0].id, id.as_str());
    assert!(sim.rows("ledger.jsonl").iter().any(|row| row["rec"] == serde_json::json!({"type":"control","ts":"2026-12-11T00:00:00.001Z","op":"config_set","caller":"local"})));
}

#[test]
fn holds_change_wait_reason_and_free_threads_then_release() {
    let sim = Sim::new("", None);
    let mut engine = sim.open();
    control(
        &mut engine,
        Request::HoldStarts {
            for_ms: None,
            until: None,
        },
    );
    control(
        &mut engine,
        Request::HoldThreads {
            purpose: "editor".into(),
            threads: 6,
            for_ms: Some(50),
            until: None,
        },
    );
    let (id, _) = sim.submit_run(&mut engine, 2, 2);
    sim.tick(&mut engine, 1);
    assert_eq!(engine.queue()[0].reason, "hold");
    assert_eq!(engine.status().free_threads, 1);
    control(&mut engine, Request::ReleaseStarts {});
    sim.tick(&mut engine, 1);
    assert_eq!(engine.queue()[0].reason, "held");
    control(
        &mut engine,
        Request::ReleaseThreads {
            purpose: "editor".into(),
        },
    );
    sim.tick(&mut engine, 1);
    assert_eq!(engine.status().running[0].id, id.as_str());
    assert_eq!(
        engine.status().holds.threads,
        [] as [airspace_proto::ThreadsHold; 0]
    );
}

#[test]
fn limit_lowering_keeps_running_and_finished_controls_are_too_late() {
    let sim = Sim::new("", None);
    sim.declaration(SINGLE);
    for unit in ["one.case", "two.case"] {
        fs::write(sim.repo.join(unit), "").unwrap();
    }
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(id.clone(), None).unwrap();
    control(
        &mut engine,
        Request::Limit {
            id: id.to_string(),
            threads: Some(1),
        },
    );
    sim.tick(&mut engine, 1);
    assert_eq!(engine.status().running.len(), 1);
    assert_eq!(engine.queue()[0].reason, "gate_limit");
    control(
        &mut engine,
        Request::Limit {
            id: id.to_string(),
            threads: Some(0),
        },
    );
    sim.tick(&mut engine, 1);
    assert_eq!(engine.status().running.len(), 1);
    assert_eq!(
        sim.spawner.signals(),
        [] as [(u32, airspace_host::Signal); 0]
    );
    sim.finish(1000, 0);
    control(
        &mut engine,
        Request::Limit {
            id: id.to_string(),
            threads: None,
        },
    );
    sim.tick(&mut engine, 1);
    sim.finish(1001, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    let ledger = fs::read(sim.state.join("ledger.jsonl")).unwrap();
    let error = engine.cancel(id.clone()).unwrap_err();
    assert_eq!(error.code(), "too_late");
    assert!(error.to_string().contains("passed"));
    let error = engine
        .control(
            airspace_proto::Message::Request(Request::Limit {
                id: id.to_string(),
                threads: Some(9),
            }),
            airspace_engine::CallerKind::Local,
        )
        .unwrap_err();
    assert_eq!(error.code(), "too_late");
    assert!(error.to_string().contains("passed"));
    assert_eq!(fs::read(sim.state.join("ledger.jsonl")).unwrap(), ledger);
}

#[test]
fn running_argv_detail_timestamps_log_boundaries_and_history() {
    let sim = Sim::new("", None);
    sim.declaration(SINGLE);
    fs::write(sim.repo.join("one.case"), "").unwrap();
    let mut engine = sim.open();
    let (run, _) = sim.submit_run(&mut engine, 1, 1);
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let detail = |engine: &mut airspace_engine::Engine| match control(
        engine,
        Request::GateDetail { id: id.to_string() },
    ) {
        Response::GateDetail(detail) => detail,
        other => panic!("expected detail, got {other:?}"),
    };
    sim.tick(&mut engine, 1);
    let status = engine.status();
    let entry = status
        .running
        .iter()
        .find(|entry| entry.id == run.as_str())
        .unwrap();
    assert_eq!(entry.argv, ["printf", "%s", "two words", ""]);
    assert_eq!(
        status
            .running
            .iter()
            .find(|entry| entry.id == id.as_str())
            .unwrap()
            .argv,
        [] as [String; 0]
    );
    let running = detail(&mut engine);
    assert_eq!(running.state, GateState::Running);
    let shard = &running.shards[0];
    assert_eq!(shard.state, ShardState::Running);
    assert_eq!(shard.queued_at.as_deref(), Some(sim_support::EPOCH));
    assert_eq!(
        shard.started_at.as_deref(),
        Some("2026-12-11T00:00:00.001Z")
    );
    assert_eq!(shard.finished_at, None);
    assert_eq!(shard.estimate_ms, Some(5_000));
    let path = shard.log.clone().unwrap();
    let read = |engine: &mut airspace_engine::Engine, offset, max_bytes| match control(
        engine,
        Request::Log {
            id: id.to_string(),
            step: "unit".into(),
            shard: 1,
            offset,
            max_bytes,
        },
    ) {
        Response::Log(value) => value,
        other => panic!("expected log, got {other:?}"),
    };
    fs::write(&path, b"abcde").unwrap();
    for (offset, max, data, eof) in [
        (1, 2, "bc", false),
        (5, 5, "", true),
        (9, 1, "", true),
        (2, 0, "", false),
    ] {
        let log = read(&mut engine, offset, max);
        assert_eq!(
            (log.offset, log.data.as_str(), log.eof, log.size_bytes),
            (offset, data, eof, 5)
        );
    }
    fs::write(path, "").unwrap();
    let log = read(&mut engine, 0, 524_288);
    assert_eq!((log.data.as_str(), log.eof, log.size_bytes), ("", true, 0));
    let pid = sim
        .spawner
        .spawns()
        .into_iter()
        .find(|spawn| spawn.env.contains_key("AIRSPACE_STEP"))
        .unwrap()
        .pid;
    sim.finish(pid, 0);
    sim.tick(&mut engine, 2);
    let finished = detail(&mut engine);
    assert_eq!(finished.outcome, Some(Outcome::Passed));
    assert_eq!(
        finished.shards[0].finished_at.as_deref(),
        Some("2026-12-11T00:00:00.001Z")
    );
    let Response::History(history) = control(&mut engine, Request::History { days: 7 }) else {
        panic!("history")
    };
    assert_eq!((history.days, history.gates.count), (7, 1));
}

#[test]
fn serial_prove_requires_all_runs_and_names_only_failed_seeds() {
    for codes in [[0, 0, 0], [0, 7, 0], [7, 0, 7]] {
        let sim = Sim::new("", None);
        sim.declaration(SINGLE);
        fs::write(sim.repo.join("one.case"), "").unwrap();
        let repo = sim.repo.display().to_string();
        let mut engine = sim.open();
        control(
            &mut engine,
            Request::SerialAdd {
                repo: repo.clone(),
                step: "unit".into(),
                unit: "one.case".into(),
                reason: "interference".into(),
                evidence: Some("original".into()),
                note: None,
            },
        );
        let id = engine
            .submit_prove(Request::SerialProve {
                submission_token: None,
                repo: repo.clone(),
                step: "unit".into(),
                unit: "one.case".into(),
                runs: 3,
                seed: Some(12),
                label: None,
                client: None,
            })
            .unwrap();
        let events = engine.attach(id, None).unwrap();
        for (index, code) in codes.into_iter().enumerate() {
            sim.tick(&mut engine, 1);
            let spawned = sim.spawner.spawns();
            assert_eq!(spawned.len(), index + 1);
            assert_eq!(
                spawned[index].env["AIRSPACE_SEED"],
                (12 + index).to_string()
            );
            sim.finish(spawned[index].pid, code);
        }
        sim.tick(&mut engine, 1);
        let failed = codes != [0, 0, 0];
        assert_eq!(
            outcome(&events),
            if failed {
                (Outcome::Failed, 1)
            } else {
                (Outcome::Passed, 0)
            }
        );
        let Response::Serial(serial) = control(&mut engine, Request::SerialList { repo }) else {
            panic!("serial")
        };
        match codes {
            [0, 0, 0] => assert_eq!(serial.entries, [] as [airspace_proto::SerialProposal; 0]),
            [0, 7, 0] => assert_eq!(
                serial.entries[0].evidence,
                "original | prove 2026-12-11: failed 1/3 (seeds 13)"
            ),
            _ => assert_eq!(
                serial.entries[0].evidence,
                "original | prove 2026-12-11: failed 2/3 (seeds 12, 14)"
            ),
        }
    }
}

#[test]
fn guard_report_proposal_survives_reopen_and_can_be_dismissed() {
    let sim = Sim::new("", None);
    sim.declaration(SINGLE);
    for unit in ["one.case", "two.case"] {
        fs::write(sim.repo.join(unit), "").unwrap();
    }
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Report)).unwrap();
    let events = engine.attach(id.clone(), None).unwrap();
    sim.tick(&mut engine, 1);
    let jobs = sim.spawner.spawns();
    assert_eq!(
        jobs.iter()
            .map(|job| job.command.as_str())
            .collect::<Vec<_>>(),
        ["test 'one.case'", "test 'two.case'"]
    );
    sim.finish(jobs[0].pid, 1);
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns().len(), 2);
    sim.finish(jobs[1].pid, 0);
    sim.tick(&mut engine, 1);
    let guard = sim.spawner.spawns().pop().unwrap();
    assert_eq!(guard.command, "test 'one.case'");
    sim.finish(guard.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    assert!(!sim.repo.join("airspace.serial.toml").exists());
    drop(engine);
    let mut engine = sim.open();
    let repo = sim.repo.display().to_string();
    let Response::Serial(serial) = control(&mut engine, Request::SerialList { repo: repo.clone() })
    else {
        panic!("serial")
    };
    assert_eq!(
        serial.proposals,
        [airspace_proto::PendingProposal {
            step: "unit".into(),
            unit: "one.case".into(),
            gate: id.to_string(),
            observed_at: "2026-12-11T00:00:00.004Z".into(),
            failed_in_parallel: true,
            passed_alone: true,
        }]
    );
    control(
        &mut engine,
        Request::SerialDismiss {
            repo: repo.clone(),
            step: "unit".into(),
            unit: "one.case".into(),
        },
    );
    let Response::Serial(serial) = control(&mut engine, Request::SerialList { repo }) else {
        panic!("serial")
    };
    assert_eq!(serial.proposals, [] as [airspace_proto::PendingProposal; 0]);
    assert_eq!(serial.entries, [] as [airspace_proto::SerialProposal; 0]);
}

#[test]
fn cancellation_preserves_an_exit_recorded_before_the_next_tick() {
    let sim = Sim::new("", None);
    let mut engine = sim.open();
    let mut request = sim.run(1, 1, false, true);
    let Request::SubmitRun {
        submission_token, ..
    } = &mut request
    else {
        unreachable!()
    };
    *submission_token = Some("already-exited".into());
    let fingerprint = request.submission_fingerprint().unwrap();
    let id = engine.submit_run(request, sim.stdio()).unwrap();
    let owner = engine.attach(id, None).unwrap();
    sim.tick(&mut engine, 1);
    sim.finish(sim.spawner.spawns()[0].pid, 0);

    let cancel = engine
        .cancel_and_wait(
            Request::CancelSubmission {
                submission_token: "already-exited".into(),
                fingerprint,
            },
            airspace_engine::CallerKind::Local,
        )
        .unwrap();
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&cancel), (Outcome::Passed, 0));
    assert_eq!(outcome(&owner), (Outcome::Passed, 0));
    assert_eq!(
        sim.spawner.signals(),
        [] as [(u32, airspace_host::Signal); 0]
    );
}
