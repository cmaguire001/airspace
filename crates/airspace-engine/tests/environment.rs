mod sim_support;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use airspace_proto::{Guard, Outcome, Request};
use sim_support::{Sim, outcome};

const VARIABLES: [(&str, &str); 2] = [
    ("SERVICE_API_TOKEN", "private-credential-729"),
    ("FAVOURITE_TREE", "sequoia-493"),
];

fn check_files(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            check_files(&path);
        } else {
            let bytes = fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            for needle in VARIABLES
                .into_iter()
                .flat_map(|(k, v)| [k, v])
                .chain(["private-template-331"])
            {
                assert!(!text.contains(needle), "{needle} in {}", path.display());
            }
        }
    }
}

#[test]
fn run_environment_reaches_only_the_child() {
    let sim = Sim::new("", None);
    let mut engine = sim.open();
    let mut request = sim.run(1, 1, false, true);
    let Request::SubmitRun { env, .. } = &mut request else {
        unreachable!()
    };
    for (key, value) in VARIABLES {
        env.insert(key.into(), value.into());
    }
    let id = engine.submit_run(request, sim.stdio()).unwrap();
    let events = engine.attach(id, None).unwrap();
    sim.tick(&mut engine, 1);
    let spawn = &sim.spawner.spawns()[0];
    for (key, value) in VARIABLES {
        assert_eq!(spawn.env[key], value);
    }
    sim.finish(spawn.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    check_files(&sim.state);
}

#[test]
fn gate_and_repro_keep_inputs_only_in_memory() {
    let sim = Sim::new("", None);
    sim.declaration("version = 1\n[steps.unit]\nrun = 'true'\nenv = { EXTRA = 'private-template-331' }\n[gates]\ndefault = ['unit']\n");
    let mut engine = sim.open();
    let mut request = sim.gate(Guard::Off);
    let Request::SubmitGate { env, .. } = &mut request else {
        unreachable!()
    };
    for (key, value) in VARIABLES {
        env.insert(key.into(), value.into());
    }
    let id = engine.submit_gate(request).unwrap();
    let repro = Request::SubmitRepro {
        submission_token: None,
        id: id.to_string(),
        step: None,
        shard: 1,
        label: None,
    };
    for original in [true, false] {
        let current = if original {
            id.clone()
        } else {
            engine.submit_repro(repro.clone()).unwrap()
        };
        let events = engine.attach(current, None).unwrap();
        sim.tick(&mut engine, 1);
        let spawn = sim.spawner.spawns().pop().unwrap();
        for (key, value) in VARIABLES {
            assert_eq!(spawn.env[key], value);
        }
        assert_eq!(spawn.env["EXTRA"], "private-template-331");
        sim.finish(spawn.pid, 0);
        sim.tick(&mut engine, 1);
        assert_eq!(outcome(&events), (Outcome::Passed, 0));
        check_files(&sim.state);
    }
    drop(engine);
    let error = sim.open().submit_repro(repro).unwrap_err().to_string();
    assert!(
        error.contains("environment") && error.contains("resubmit"),
        "{error}"
    );
}

#[test]
fn repro_hooks_get_the_original_environment_or_nothing_runs() {
    let sim = Sim::new("[resources]\nidle_teardown = '1ms'\n", None);
    sim.declaration("version = 1\n[resources.db]\nsetup = 'make {name}'\nteardown = 'drop {name}'\n[steps.unit]\nrun = 'unit'\nuses = ['db']\n[gates]\ndefault = ['unit']\n");
    let mut engine = sim.open();
    let mut request = sim.gate(Guard::Off);
    let Request::SubmitGate { env, .. } = &mut request else {
        unreachable!()
    };
    for (key, value) in VARIABLES {
        env.insert(key.into(), value.into());
    }
    let repro = |id: &str| Request::SubmitRepro {
        submission_token: None,
        id: id.into(),
        step: None,
        shard: 1,
        label: None,
    };
    let mut ids = vec![engine.submit_gate(request).unwrap()];
    // The original gate, a repro of it, then a repro of that repro.
    for round in 0..3 {
        if round > 0 {
            let source = ids[round - 1].to_string();
            ids.push(engine.submit_repro(repro(&source)).unwrap());
        }
        let events = engine.attach(ids[round].clone(), None).unwrap();
        sim.tick(&mut engine, 1);
        let setup = sim.spawner.spawns().pop().unwrap();
        assert!(setup.command.starts_with("make "), "{}", setup.command);
        for (key, value) in VARIABLES {
            assert_eq!(
                setup.env.get(key).map(String::as_str),
                Some(value),
                "round {round}"
            );
        }
        sim.finish(setup.pid, 0);
        sim.tick(&mut engine, 1);
        sim.finish(sim.spawner.spawns().pop().unwrap().pid, 0);
        sim.tick(&mut engine, 1);
        assert_eq!(outcome(&events), (Outcome::Passed, 0));
        sim.tick(&mut engine, 10);
        let teardown = sim.spawner.spawns().pop().unwrap();
        assert!(
            teardown.command.starts_with("drop "),
            "{}",
            teardown.command
        );
        sim.finish(teardown.pid, 0);
        sim.tick(&mut engine, 1);
    }
    check_files(&sim.state);
    drop(engine);
    // A saved environment that startup cannot scrub is still not one the engine holds.
    let run = sim.state.join(format!("runs/{}", ids[0]));
    let path = run.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["shards"][0]["env"] = serde_json::json!({"STALE": "value"});
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o500)).unwrap();
    let mut engine = sim.open();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let spawned = sim.spawner.spawns().len();
    for id in &ids {
        let error = engine.submit_repro(repro(&id.to_string())).unwrap_err();
        assert_eq!(error.code(), "bad_request", "{error}");
        assert!(error.to_string().contains("environment"), "{error}");
    }
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns().len(), spawned);
}

#[test]
fn queued_run_cannot_be_revived_by_attach_after_restart() {
    let sim = Sim::new("", None);
    let mut engine = sim.open();
    let (id, _) = sim.submit_run(&mut engine, 1, 1);
    drop(engine);
    for _ in 0..2 {
        let mut engine = sim.open();
        let events = engine.attach(id.clone(), Some(sim.stdio())).unwrap();
        sim.tick(&mut engine, 31_000);
        assert_eq!(sim.spawner.spawns().len(), 0);
        assert_eq!(outcome(&events), (Outcome::Error, 70));
        assert!(sim.rows("ledger.jsonl").iter().any(|row| {
            row["rec"]["result"]["reason"]
                .as_str()
                .is_some_and(|s| s.contains("environment") && s.contains("resubmit"))
        }));
    }
}

#[test]
fn interrupted_prove_does_not_change_serial_evidence() {
    let sim = Sim::new("", None);
    sim.declaration("version = 1\n[steps.unit]\nrun = 'true'\nunits = ['*.case']\nenv = { EXTRA = 'private-template-331' }\n[gates]\ndefault = ['unit']\n");
    fs::write(sim.repo.join("one.case"), "").unwrap();
    let repo = sim.repo.display().to_string();
    let mut engine = sim.open();
    sim_support::control(
        &mut engine,
        Request::SerialAdd {
            repo: repo.clone(),
            step: "unit".into(),
            unit: "one.case".into(),
            reason: "interference".into(),
            evidence: None,
            note: None,
        },
    );
    let serial = sim.repo.join("airspace.serial.toml");
    let original = fs::read(&serial).unwrap();
    let id = engine
        .submit_prove(Request::SerialProve {
            submission_token: None,
            repo,
            step: "unit".into(),
            unit: "one.case".into(),
            runs: 2,
            seed: Some(13),
            label: None,
            client: None,
        })
        .unwrap();
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns()[0].env["EXTRA"], "private-template-331");
    check_files(&sim.state);
    drop(engine);
    let mut engine = sim.open();
    let events = engine.attach(id, None).unwrap();
    sim.finish(1000, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::ResourceInterrupted, 71));
    assert_eq!(fs::read(serial).unwrap(), original);
    assert_eq!(sim.spawner.spawns().len(), 1);
}

#[test]
fn rotated_and_archived_ledgers_omit_nested_environments() {
    let sim = Sim::new("", None);
    let mut request = sim.run(1, 1, false, true);
    let Request::SubmitRun { env, .. } = &mut request else {
        unreachable!()
    };
    for (key, value) in VARIABLES {
        env.insert(key.into(), value.into());
    }
    let row = airspace_store::LedgerRecord::RequestSubmitted {
        ts: jiff::Timestamp::UNIX_EPOCH,
        id: airspace_model::RequestId("r-explicit".into()),
        fingerprint: request.submission_fingerprint(),
        request: Box::new(request),
    };
    let (mut ledger, _) = airspace_store::Ledger::open(&sim.state).unwrap();
    ledger.append(&row).unwrap();
    assert!(ledger.rotate_if_over(0, &[row]).unwrap().is_some());
    check_files(&sim.state);
}

#[test]
fn submission_tokens_survive_restart_without_the_environment() {
    let sim = Sim::new("", None);
    sim.declaration("version = 1\n[steps.unit]\nrun = 'true'\n[gates]\ndefault = ['unit']\n");
    let mut request = sim.gate(Guard::Off);
    let Request::SubmitGate {
        submission_token,
        env,
        ..
    } = &mut request
    else {
        unreachable!()
    };
    *submission_token = Some("durable".into());
    env.insert(VARIABLES[0].0.into(), VARIABLES[0].1.into());
    let mut engine = sim.open();
    let id = engine.submit_gate(request.clone()).unwrap();
    sim.tick(&mut engine, 1);
    sim.finish(sim.spawner.spawns()[0].pid, 0);
    sim.tick(&mut engine, 1);
    drop(engine);
    let mut engine = sim.open();
    assert_eq!(engine.submit_gate(request).unwrap(), id);
    let events = engine.attach(id, None).unwrap();
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns().len(), 1);
    check_files(&sim.state);
}

#[test]
fn expired_result_does_not_release_the_submission_token() {
    let sim = Sim::new("[queue]\nresult_retention = '1s'\n", None);
    let mut request = sim.run(1, 1, false, true);
    let Request::SubmitRun {
        submission_token,
        env,
        ..
    } = &mut request
    else {
        unreachable!()
    };
    *submission_token = Some("reserved".into());
    env.insert(VARIABLES[0].0.into(), VARIABLES[0].1.into());
    let mut engine = sim.open();
    let id = engine.submit_run(request.clone(), sim.stdio()).unwrap();
    sim.tick(&mut engine, 1);
    sim.finish(sim.spawner.spawns()[0].pid, 0);
    sim.tick(&mut engine, 1);
    sim.tick(&mut engine, 1000);
    drop(engine);
    let mut engine = sim.open();
    assert_eq!(engine.submit_run(request.clone(), sim.stdio()).unwrap(), id);
    assert_eq!(engine.attach(id, None).unwrap_err().code(), "unknown_id");
    let Request::SubmitRun { env, .. } = &mut request else {
        unreachable!()
    };
    env.clear();
    assert_eq!(
        engine.submit_run(request, sim.stdio()).unwrap_err().code(),
        "submission_conflict"
    );
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns().len(), 1);
    check_files(&sim.state);
}

#[test]
fn startup_scrubs_legacy_plans_and_manifests_and_quarantines_hook_logs() {
    let sim = Sim::new("", None);
    let declaration = "version = 1\n[steps.unit]\nrun = 'true'\nenv = { EXTRA = 'private-template-331' }\n[gates]\ndefault = ['unit']\n";
    sim.declaration(declaration);
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    sim.tick(&mut engine, 1);
    sim.finish(sim.spawner.spawns()[0].pid, 0);
    sim.tick(&mut engine, 1);
    drop(engine);

    let run = sim.state.join("runs").join(id.as_str());
    let plan_path = run.join("plan.json");
    let manifest_path = run.join("manifest.json");
    let mut plan: serde_json::Value =
        serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
    plan["declaration"] = serde_json::json!(declaration);
    plan["plan"]["steps"][0]["shards"][0]["env"] =
        serde_json::json!({"Recorded": { VARIABLES[0].0: VARIABLES[0].1 }});
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["shards"][0]["env"] = serde_json::json!({ VARIABLES[1].0: VARIABLES[1].1 });
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let hooks = sim.state.join("hooks");
    fs::create_dir(&hooks).unwrap();
    let log = format!("{}={}\n", VARIABLES[0].0, VARIABLES[0].1);
    fs::write(hooks.join("s-legacy.log"), &log).unwrap();

    for _ in 0..2 {
        let mut engine = sim.open();
        check_files(&run);
        check_files(&hooks);
        let batches = fs::read_dir(sim.state.join("legacy-quarantine"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(
            fs::read_to_string(batches[0].path().join("hooks/s-legacy.log")).unwrap(),
            log
        );
        assert_eq!(
            outcome(&engine.attach(id.clone(), None).unwrap()),
            (Outcome::Passed, 0)
        );
        assert!(plan_path.is_file() && manifest_path.is_file());
    }
}

fn hidden(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
}

const ONE_STEP: &str = "version = 1\n[steps.unit]\nrun = 'true'\n[gates]\ndefault = ['unit']\n";

#[test]
fn shard_tmpdir_is_private_and_removed_with_no_hidden_component_under_a_hidden_state_directory() {
    let sim = Sim::new("", None);
    assert!(
        hidden(&sim.state),
        "tempfile names its directories .tmpXXXXXX"
    );
    sim.declaration(ONE_STEP);
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(id, None).unwrap();
    sim.tick(&mut engine, 1);
    let spawn = sim.spawner.spawns().pop().unwrap();
    let tmpdir = Path::new(&spawn.env["TMPDIR"]).to_path_buf();
    assert_eq!(spawn.env["AIRSPACE_TMPDIR"], spawn.env["TMPDIR"]);
    assert!(!hidden(&tmpdir), "{}", tmpdir.display());
    for dir in [tmpdir.as_path(), tmpdir.parent().unwrap()] {
        let mode = fs::metadata(dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{}", dir.display());
    }
    fs::write(tmpdir.join("left-behind"), "x").unwrap();
    sim.finish(spawn.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    assert!(!tmpdir.exists());
}

#[test]
fn shard_tmpdir_holding_read_only_directories_is_removed_without_following_links() {
    let sim = Sim::new("", None);
    sim.declaration(ONE_STEP);
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(id, None).unwrap();
    sim.tick(&mut engine, 1);
    let spawn = sim.spawner.spawns().pop().unwrap();
    let tmpdir = Path::new(&spawn.env["TMPDIR"]).to_path_buf();

    let outside = tempfile::tempdir().unwrap();
    fs::set_permissions(outside.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let module = tmpdir.join("go/pkg/mod/example");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("go.mod"), "x").unwrap();
    std::os::unix::fs::symlink(outside.path(), tmpdir.join("go/outside")).unwrap();
    fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(module.parent().unwrap(), fs::Permissions::from_mode(0o000)).unwrap();

    sim.finish(spawn.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    assert!(!tmpdir.exists());
    let mode = fs::metadata(outside.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o500, "a linked directory is not changed");
}

#[test]
fn shard_tmpdir_that_cannot_be_removed_does_not_stop_the_engine() {
    let sim = Sim::new("", None);
    sim.declaration(ONE_STEP);
    let mut engine = sim.open();
    let id = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(id, None).unwrap();
    sim.tick(&mut engine, 1);
    let spawn = sim.spawner.spawns().pop().unwrap();
    let tmpdir = Path::new(&spawn.env["TMPDIR"]).to_path_buf();
    fs::remove_dir(&tmpdir).unwrap();
    fs::write(&tmpdir, "not a directory").unwrap();

    sim.finish(spawn.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));
    assert!(tmpdir.exists());
    fs::remove_file(&tmpdir).unwrap();
    fs::remove_dir(tmpdir.parent().unwrap()).unwrap();
}

#[test]
fn shard_is_not_started_in_a_temp_root_other_users_can_enter() {
    let sim = Sim::new("", None);
    sim.declaration(ONE_STEP);
    let mut engine = sim.open();
    let first = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(first, None).unwrap();
    sim.tick(&mut engine, 1);
    let spawn = sim.spawner.spawns().pop().unwrap();
    let root = Path::new(&spawn.env["TMPDIR"])
        .parent()
        .unwrap()
        .to_path_buf();
    sim.finish(spawn.pid, 0);
    sim.tick(&mut engine, 1);
    assert_eq!(outcome(&events), (Outcome::Passed, 0));

    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    let started = sim.spawner.spawns().len();
    let second = engine.submit_gate(sim.gate(Guard::Off)).unwrap();
    let events = engine.attach(second, None).unwrap();
    sim.tick(&mut engine, 1);
    assert_eq!(sim.spawner.spawns().len(), started);
    assert_ne!(outcome(&events).0, Outcome::Passed);
    assert!(root.exists(), "a refused root is left as it was");
    fs::remove_dir(root).unwrap();
}
