use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use airspace_decl::{GoLister, SerialFile, parse_repo};
use airspace_gate::{
    Followups, GateOptions, GatePlan, GateRun, GateSource, GuardResult, InterruptKind, Outcome,
    RunContext, SerialProposal, ShardKind, ShardOutcome, ShardSpec, StepEnded,
};
use airspace_model::{GateConfig, Guard};

const REASON: &str = "fails when run beside other shards; passes alone";
const NOTE: &str =
    "A parallel-only failure may be a real race in product code, not only test interference.";

struct FakeGo(usize);

impl GoLister for FakeGo {
    fn list(&self, dir: &Path, pattern: &str) -> io::Result<Vec<PathBuf>> {
        assert_eq!(pattern, "./...", "unexpected go list pattern");
        Ok((0..self.0)
            .map(|index| dir.join(format!("u{index}")))
            .collect())
    }
}

const UNIT: &str = r#"
version = 1

[steps.unit]
run = "go test {units}"
units = ["go:./..."]

[steps.lint]
run = "make lint"

[gates]
unit = ["unit"]
both = ["unit", "lint"]
"#;

fn run_with(gate: &str, units: usize, guard: Guard, guard_max_units: u32) -> GateRun {
    let decl = parse_repo(UNIT, Path::new("/repo/airspace.toml")).unwrap();
    let serial =
        SerialFile::parse("version = 1\n", Path::new("/repo/airspace.serial.toml")).unwrap();
    let lister = FakeGo(units);
    let source = GateSource {
        repo_root: Path::new("/repo"),
        decl: Some(&decl),
        fallback_argv: None,
        go: &lister,
    };
    let config = GateConfig {
        shard_target: Duration::from_secs(60),
        max_shards: 64,
        unknown_unit_duration: Duration::from_secs(5),
        default_timeout: Duration::from_secs(1800),
        guard,
        guard_max_units,
        prove_runs: 3,
    };
    let durations = |_: &str, _: &str| Some(Duration::from_secs(30));
    let plan = GatePlan::build(
        &source,
        &serial,
        gate,
        &GateOptions::default(),
        &durations,
        &config,
        8,
    )
    .unwrap();
    GateRun::new(
        plan,
        RunContext {
            gate_id: "g-20261211T101500-0001".into(),
            today: "2026-12-11".into(),
            max_requeues: 3,
        },
    )
}

/// Four 30 s units against a 60 s target pack longest first into shard 1 = u0, u2 and
/// shard 2 = u1, u3.
fn four_units(guard: Guard, guard_max_units: u32) -> (GateRun, Vec<ShardSpec>) {
    let mut run = run_with("unit", 4, guard, guard_max_units);
    let specs = run.ready_shards();
    let units: Vec<Vec<String>> = specs.iter().map(|spec| spec.units.clone()).collect();
    assert_eq!(units, [vec!["./u0", "./u2"], vec!["./u1", "./u3"]]);
    (run, specs)
}

fn proposal(unit: &str, parallel: &str) -> SerialProposal {
    SerialProposal {
        step: "unit".into(),
        unit: unit.into(),
        reason: REASON.into(),
        evidence: format!("gate g-20261211T101500-0001: {parallel} in parallel, passed alone"),
        since: "2026-12-11".into(),
        note: Some(NOTE.into()),
    }
}

fn guard_result(unit: &str, passed_alone: bool) -> GuardResult {
    GuardResult {
        unit: unit.into(),
        failed_in_parallel: true,
        passed_alone,
    }
}

fn only(run: &mut GateRun) -> ShardSpec {
    let mut ready = run.ready_shards();
    assert_eq!(ready.len(), 1, "expected exactly one shard, got {ready:?}");
    ready.remove(0)
}

fn fail_shard_one(run: &mut GateRun, specs: &[ShardSpec], outcome: ShardOutcome) {
    let followups = run.on_shard_finished(specs[0].id, outcome);
    assert_eq!(followups.guard.len(), 2);
    assert_eq!(run.ready_shards().len(), 0, "shard 2 is still running");
    let followups = run.on_shard_finished(specs[1].id, ShardOutcome::Passed);
    assert_eq!(followups, Followups::default());
}

#[test]
fn a_unit_failing_only_in_parallel_becomes_a_proposal_and_the_step_passes() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::Failed(1));

    let alone_a = only(&mut run);
    assert_eq!(alone_a.kind, ShardKind::Guard);
    assert_eq!(alone_a.units, ["./u0"]);
    assert_eq!((alone_a.shard, alone_a.of), (1, 2));
    assert_eq!(run.ready_shards().len(), 0, "guard runs go one at a time");
    let followups = run.on_shard_finished(alone_a.id, ShardOutcome::Passed);
    assert_eq!(followups.proposals, [proposal("./u0", "failed")]);
    assert_eq!(followups.finished, None);

    let alone_c = only(&mut run);
    assert_eq!(alone_c.units, ["./u2"]);
    let followups = run.on_shard_finished(alone_c.id, ShardOutcome::Passed);

    assert_eq!(followups.proposals, [proposal("./u2", "failed")]);
    assert_eq!(
        followups.steps,
        [StepEnded {
            step: "unit".into(),
            outcome: Outcome::Passed
        }]
    );
    assert_eq!(followups.finished, Some(Outcome::Passed));
    let result = run.result();
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(
        result.serial_proposals,
        [proposal("./u0", "failed"), proposal("./u2", "failed")]
    );
    assert_eq!(
        result.steps[0].guard,
        [guard_result("./u0", true), guard_result("./u2", true)]
    );
    assert_eq!(result.steps[0].guard_note, None);
    assert_eq!(result.steps[0].shards[0].outcome, Some(Outcome::Failed));
}

#[test]
fn a_unit_failing_alone_as_well_fails_the_step() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::Failed(1));

    let alone_a = only(&mut run);
    let followups = run.on_shard_finished(alone_a.id, ShardOutcome::Failed(1));
    assert_eq!(followups.proposals.len(), 0);
    assert_eq!(
        followups.guard.len(),
        0,
        "a guard run is never guarded again"
    );
    let alone_c = only(&mut run);
    let followups = run.on_shard_finished(alone_c.id, ShardOutcome::Passed);

    assert_eq!(followups.proposals, [proposal("./u2", "failed")]);
    assert_eq!(followups.finished, Some(Outcome::Failed));
    let result = run.result();
    assert_eq!(result.steps[0].outcome, Some(Outcome::Failed));
    assert_eq!(result.exit_code, Some(1));
    assert_eq!(
        result.steps[0].guard,
        [guard_result("./u0", false), guard_result("./u2", true)]
    );
}

#[test]
fn every_unit_failing_alone_fails_the_step_with_no_proposal() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::Failed(1));

    for _ in 0..2 {
        let alone = only(&mut run);
        run.on_shard_finished(alone.id, ShardOutcome::Failed(1));
    }

    assert_eq!(run.outcome(), Some(Outcome::Failed));
    assert_eq!(run.result().serial_proposals.len(), 0);
}

#[test]
fn a_parallel_timeout_that_passes_alone_says_so_in_the_evidence() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::TimedOut);

    let alone = only(&mut run);
    let followups = run.on_shard_finished(alone.id, ShardOutcome::Passed);

    assert_eq!(followups.proposals, [proposal("./u0", "timed out")]);
}

#[test]
fn guard_report_proposes_like_guard_write() {
    let (mut run, specs) = four_units(Guard::Report, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::Failed(1));
    for _ in 0..2 {
        let alone = only(&mut run);
        run.on_shard_finished(alone.id, ShardOutcome::Passed);
    }

    assert_eq!(run.outcome(), Some(Outcome::Passed));
    assert_eq!(run.result().serial_proposals.len(), 2);
}

#[test]
fn guard_off_skips_the_reruns_and_the_step_fails() {
    let (mut run, specs) = four_units(Guard::Off, 16);

    let followups = run.on_shard_finished(specs[0].id, ShardOutcome::Failed(1));
    assert_eq!(followups.guard.len(), 0);
    let followups = run.on_shard_finished(specs[1].id, ShardOutcome::Passed);

    assert_eq!(followups.finished, Some(Outcome::Failed));
    assert_eq!(run.result().steps[0].guard.len(), 0);
}

#[test]
fn guard_runs_wait_for_other_shards_of_the_gate_and_block_new_ones() {
    let mut run = run_with("both", 4, Guard::Write, 16);
    let specs = run.ready_shards();
    let labels: Vec<(&str, u32)> = specs
        .iter()
        .map(|spec| (spec.step.as_str(), spec.shard))
        .collect();
    assert_eq!(labels, [("unit", 1), ("unit", 2), ("lint", 1)]);

    run.on_shard_finished(specs[0].id, ShardOutcome::Failed(1));
    run.on_shard_finished(specs[1].id, ShardOutcome::Passed);
    assert_eq!(run.ready_shards().len(), 0, "lint is still running");

    run.on_shard_finished(specs[2].id, ShardOutcome::Passed);
    let alone = only(&mut run);
    assert_eq!(alone.kind, ShardKind::Guard);
}

#[test]
fn the_guard_reruns_units_up_to_guard_max_units_per_step() {
    let (mut run, specs) = four_units(Guard::Write, 2);

    let followups = run.on_shard_finished(specs[0].id, ShardOutcome::Failed(1));
    assert_eq!(followups.guard.len(), 2, "two units is exactly the limit");
    let followups = run.on_shard_finished(specs[1].id, ShardOutcome::Failed(1));
    assert_eq!(followups.guard.len(), 0, "two more units pass the limit");

    for _ in 0..2 {
        let alone = only(&mut run);
        run.on_shard_finished(alone.id, ShardOutcome::Passed);
    }

    assert_eq!(run.outcome(), Some(Outcome::Failed));
    let step = &run.result().steps[0];
    let note = step.guard_note.as_deref().expect("the guard says why");
    assert!(note.contains("4 units"), "{note}");
    assert!(note.contains("at most 2"), "{note}");
}

#[test]
fn a_shard_with_more_units_than_guard_max_units_fails_its_step_at_once() {
    let (mut run, specs) = four_units(Guard::Write, 1);

    let followups = run.on_shard_finished(specs[0].id, ShardOutcome::Failed(1));
    assert_eq!(followups.guard.len(), 0);
    let followups = run.on_shard_finished(specs[1].id, ShardOutcome::Passed);

    assert_eq!(followups.finished, Some(Outcome::Failed));
    let step = &run.result().steps[0];
    assert_eq!(step.guard.len(), 0);
    let note = step.guard_note.as_deref().expect("the guard says why");
    assert!(note.contains("2 units"), "{note}");
    assert!(note.contains("at most 1"), "{note}");
}

#[test]
fn an_interrupted_guard_run_leaves_the_parallel_failure_standing() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    fail_shard_one(&mut run, &specs, ShardOutcome::Failed(1));

    let alone_a = only(&mut run);
    run.on_shard_finished(
        alone_a.id,
        ShardOutcome::Interrupted {
            kind: InterruptKind::Setup,
            detail: "setup exited 1".into(),
        },
    );
    let alone_c = only(&mut run);
    run.on_shard_finished(alone_c.id, ShardOutcome::Passed);

    assert_eq!(run.outcome(), Some(Outcome::Failed));
    let result = run.result();
    assert_eq!(result.resource_interruptions.len(), 1);
    assert_eq!(
        result.steps[0].guard,
        [guard_result("./u0", false), guard_result("./u2", true)]
    );
}

#[test]
fn a_single_unit_shard_is_guarded_too() {
    // Three 30 s units make two targets: u0 and u1 open the shards, u2 joins the first.
    let mut run = run_with("unit", 3, Guard::Write, 16);
    let specs = run.ready_shards();
    assert_eq!(specs[1].units, ["./u1"]);

    let followups = run.on_shard_finished(specs[1].id, ShardOutcome::Failed(1));
    assert_eq!(followups.guard.len(), 1);
    run.on_shard_finished(specs[0].id, ShardOutcome::Passed);
    let alone = only(&mut run);
    assert_eq!(alone.units, ["./u1"]);
    let followups = run.on_shard_finished(alone.id, ShardOutcome::Passed);

    assert_eq!(followups.proposals, [proposal("./u1", "failed")]);
    assert_eq!(followups.finished, Some(Outcome::Passed));
}

#[test]
fn guard_runs_are_offered_by_their_own_ids() {
    let (mut run, specs) = four_units(Guard::Write, 16);
    let guards = {
        let followups = run.on_shard_finished(specs[0].id, ShardOutcome::Failed(1));
        followups.guard
    };
    run.on_shard_finished(specs[1].id, ShardOutcome::Passed);

    let first = only(&mut run);
    assert_eq!(first.id, guards[0]);
    assert_eq!(run.shard(guards[1]).unwrap().units, ["./u2"]);
    assert_ne!(first.id, specs[0].id);
    assert_eq!(first.attempt, 1);
}
