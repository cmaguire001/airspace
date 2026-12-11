use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use airspace_model::{
    HostFacts, HostSnapshot, JobId, JobKind, JobSpec, MachineConfig, PressureSample, RequestId,
    ThreadRange, ThreadsHold, WaitReason,
};
use airspace_sched::{
    Controls, Need, NeedKind, RunningJob, SchedPlan, Scheduler, Wait, available_threads,
};
use proptest::prelude::*;

fn all_free(_: u16) -> bool {
    true
}

fn host(threads: u32) -> HostFacts {
    HostFacts {
        name: "test".into(),
        threads,
        mem_total: 60 << 30,
        l3_cpu0: airspace_model::CpuList::default(),
    }
}

fn config(host: &HostFacts, toml: &str) -> MachineConfig {
    MachineConfig::resolve_with_state_dir(Some(toml), host, Path::new("/state")).unwrap()
}

fn snapshot(busy: &[f64]) -> HostSnapshot {
    HostSnapshot {
        sampled_at: "2026-12-11T12:00:00Z".parse().unwrap(),
        cpu_busy: (0..).zip(busy.iter().copied()).collect(),
        mem_total: 60 << 30,
        mem_available: 40 << 30,
        psi_memory: PressureSample::default(),
        psi_cpu: PressureSample::default(),
    }
}

/// Fills CPUs in order: `total` 2.5 on four CPUs is busy 1, 1, 0.5, 0.
fn spread(threads: u32, total: f64) -> Vec<f64> {
    (0..threads)
        .map(|cpu| (total - f64::from(cpu)).clamp(0.0, 1.0))
        .collect()
}

fn job(id: &str, request: &str, min: u32, max: u32) -> JobSpec {
    JobSpec {
        id: JobId(id.into()),
        request: RequestId(request.into()),
        kind: JobKind::Shard,
        argv: vec!["true".into()],
        cwd: PathBuf::from("/repo"),
        env: BTreeMap::new(),
        threads: ThreadRange::new(min, max).unwrap(),
        mem_bytes: None,
        preemptible: true,
        rerunnable: true,
        label: None,
        client: None,
        repo: Some(PathBuf::from("/repo")),
        repo_name: Some("repo".into()),
        gate: Some("unit".into()),
        step: Some("unit".into()),
        shard: Some(1),
        seed: 0,
    }
}

fn scheduler(threads: u32, toml: &str) -> (Scheduler, Controls) {
    let host = host(threads);
    let config = config(&host, toml);
    let controls = Controls::new(&config);
    (Scheduler::new(config, host), controls)
}

fn plan_at(
    sched: &mut Scheduler,
    busy: &[f64],
    now_ms: u64,
    controls: &Controls,
    running: &[RunningJob],
) -> SchedPlan {
    sched.plan(&snapshot(busy), now_ms, controls, running, &all_free)
}

fn granted(plan: &SchedPlan) -> Vec<(&str, u32)> {
    plan.candidates
        .iter()
        .map(|candidate| (candidate.job.as_str(), candidate.threads))
        .collect()
}

fn threads_need(need: u64, free: u64, total: u64) -> Need {
    Need {
        kind: NeedKind::Threads,
        name: None,
        need,
        free,
        total,
        holder: None,
    }
}

#[test]
fn admits_a_shard_at_its_maximum_when_idle_covers_it() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 4, 8), vec![], 0);

    let plan = plan_at(&mut sched, &spread(32, 2.5), 0, &controls, &[]);

    assert_eq!(granted(&plan), [("j1", 8)]);
    assert_eq!(plan.waits, Vec::<airspace_sched::Wait>::new());
    assert_eq!(plan.candidates[0].affinity, None);
}

#[test]
fn grants_the_whole_idle_threads_when_idle_sits_between_minimum_and_maximum() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 2, 8), vec![], 0);

    let plan = plan_at(&mut sched, &spread(32, 25.5), 0, &controls, &[]);

    assert_eq!(granted(&plan), [("j1", 4)]);
}

#[test]
fn admits_when_idle_after_headroom_equals_the_minimum() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 4, 8), vec![], 0);

    let plan = plan_at(&mut sched, &spread(32, 26.0), 0, &controls, &[]);

    assert_eq!(granted(&plan), [("j1", 4)]);
}

#[test]
fn waits_with_cpu_when_idle_is_half_a_thread_short_of_the_minimum() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 4, 8), vec![], 0);

    let plan = plan_at(&mut sched, &spread(32, 26.5), 0, &controls, &[]);

    assert_eq!(plan.candidates, Vec::<airspace_sched::Candidate>::new());
    assert_eq!(
        plan.waits,
        [Wait {
            job: JobId("j1".into()),
            reason: WaitReason::Cpu,
            position: 1,
            need: threads_need(4, 3, 32),
            never_fits: false,
        }]
    );
}

#[test]
fn waits_with_cpu_and_its_minimum_when_thirty_threads_are_busy() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 4, 8), vec![], 0);

    let plan = plan_at(&mut sched, &spread(32, 30.0), 0, &controls, &[]);

    assert_eq!(plan.candidates, Vec::<airspace_sched::Candidate>::new());
    assert_eq!(
        plan.waits,
        [Wait {
            job: JobId("j1".into()),
            reason: WaitReason::Cpu,
            position: 1,
            need: threads_need(4, 0, 32),
            never_fits: false,
        }]
    );
}

#[test]
fn threads_granted_earlier_in_a_plan_leave_later_entries_waiting_at_their_position() {
    let (mut sched, controls) = scheduler(32, "");
    for (index, id) in ["j1", "j2", "j3", "j4"].into_iter().enumerate() {
        sched.enqueue(job(id, id, 4, 8), vec![], u64::try_from(index).unwrap());
    }

    let plan = plan_at(&mut sched, &spread(32, 2.5), 0, &controls, &[]);

    assert_eq!(granted(&plan), [("j1", 8), ("j2", 8), ("j3", 8)]);
    assert_eq!(plan.waits.len(), 1);
    assert_eq!(plan.waits[0].job.as_str(), "j4");
    assert_eq!(plan.waits[0].reason, WaitReason::Cpu);
    assert_eq!(plan.waits[0].position, 4);
    assert_eq!(plan.waits[0].need, threads_need(4, 3, 32));
}

#[test]
fn headroom_threads_stay_out_of_reach() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 31, 31), vec![], 0);
    let plan = plan_at(&mut sched, &spread(32, 0.0), 0, &controls, &[]);
    assert_eq!(plan.waits[0].reason, WaitReason::Cpu);

    let (mut sched, controls) = scheduler(32, "[cpu]\nheadroom_threads = 0\n");
    sched.enqueue(job("j1", "g1", 31, 31), vec![], 0);
    let plan = plan_at(&mut sched, &spread(32, 0.0), 0, &controls, &[]);
    assert_eq!(granted(&plan), [("j1", 31)]);
}

#[test]
fn a_cpu_reported_over_fully_busy_counts_as_no_idle_rather_than_negative() {
    let (mut sched, controls) = scheduler(2, "[cpu]\nheadroom_threads = 0\n");
    sched.enqueue(job("j1", "g1", 1, 1), vec![], 0);

    let plan = plan_at(&mut sched, &[1.5, 0.0], 0, &controls, &[]);

    assert_eq!(granted(&plan), [("j1", 1)]);
}

#[test]
fn a_started_job_is_charged_against_idle_until_start_charge_passes() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j1", "g1", 4, 8), vec![], 0);
    sched.enqueue(job("j2", "g2", 4, 30), vec![], 1);
    let first = plan_at(&mut sched, &spread(32, 2.5), 0, &controls, &[]);
    assert_eq!(granted(&first)[0], ("j1", 8));
    sched.on_started(&JobId("j1".into()), 8, 1_000);

    let charged = plan_at(&mut sched, &spread(32, 2.5), 10_999, &controls, &[]);
    assert_eq!(granted(&charged), [("j2", 19)]);

    let measured = plan_at(&mut sched, &spread(32, 2.5), 11_000, &controls, &[]);
    assert_eq!(granted(&measured), [("j2", 27)]);
}

#[test]
fn a_finished_job_stops_being_charged() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j2", "g2", 4, 30), vec![], 0);
    sched.on_started(&JobId("j1".into()), 8, 0);
    sched.on_finished(&JobId("j1".into()));

    let plan = plan_at(&mut sched, &spread(32, 2.5), 1, &controls, &[]);

    assert_eq!(granted(&plan), [("j2", 27)]);
}

#[test]
fn available_threads_reports_free_threads_without_start_charges() {
    let host = host(32);
    let config = config(&host, "[profiles.desk]\nkeep_cpus = \"0-3\"\n");
    let mut controls = Controls::new(&config);
    controls.holds.threads.insert(
        "build".into(),
        ThreadsHold {
            threads: 5,
            until: "2026-12-11T15:40:00Z".parse().unwrap(),
        },
    );

    let available = available_threads(&snapshot(&spread(32, 2.5)), &config.cpu, &controls, 0, 6);

    // 32 CPUs, 4 kept, 2.5 busy on CPUs 0-2 (all kept): 28 idle - 2 headroom - 5 held.
    assert_eq!(available.free_threads, 21);
    assert_eq!(available.kept_threads, 4);
    assert_eq!(available.held_threads, 5);
    assert!((available.threads - 15.0).abs() < 1e-9);
}

#[test]
fn threads_granted_to_running_work_count_against_the_thread_cap() {
    let (mut sched, controls) = scheduler(32, "");
    sched.enqueue(job("j2", "g2", 4, 16), vec![], 0);
    let running = [RunningJob {
        job: JobId("j1".into()),
        request: RequestId("g1".into()),
        threads: 20,
    }];

    let plan = plan_at(&mut sched, &spread(32, 0.0), 0, &controls, &running);

    assert_eq!(granted(&plan), [("j2", 10)]);
}

/// Per-CPU busy fractions, which CPUs the profile keeps, `max_threads`, held threads, and each
/// job's minimum with the extra its maximum allows.
type Case = (Vec<f64>, Vec<bool>, u32, u32, Vec<(u32, u32)>);

fn arbitrary_case() -> impl Strategy<Value = Case> {
    (1_u32..=48).prop_flat_map(|threads| {
        let cpus = usize::try_from(threads).unwrap();
        (
            prop::collection::vec(0.0_f64..=1.0, cpus),
            prop::collection::vec(any::<bool>(), cpus),
            0_u32..=64,
            0_u32..=16,
            prop::collection::vec((1_u32..=16, 0_u32..=8), 1..=6),
        )
    })
}

proptest! {
    #[test]
    fn no_job_waits_with_cpu_while_idle_with_every_control_lifted_covers_it(
        (busy, kept, max_threads, held, jobs) in arbitrary_case()
    ) {
        let threads = u32::try_from(busy.len()).unwrap();
        let keep: Vec<String> = (0..threads)
            .filter(|&cpu| kept[usize::try_from(cpu).unwrap()])
            .map(|cpu| cpu.to_string())
            .collect();
        let toml = format!(
            "[profiles.desk]\nkeep_cpus = \"{}\"\nmax_threads = {max_threads}\n",
            keep.join(",")
        );
        let (mut sched, mut controls) = scheduler(threads, &toml);
        if held > 0 {
            controls.holds.threads.insert(
                "build".into(),
                ThreadsHold { threads: held, until: "2026-12-11T15:40:00Z".parse().unwrap() },
            );
        }
        for (index, (min, extra)) in jobs.iter().enumerate() {
            let id = format!("j{index}");
            sched.enqueue(job(&id, &id, *min, min + extra), vec![], 0);
        }
        let headroom = f64::from(sched.config().cpu.headroom_threads);

        let plan = plan_at(&mut sched, &busy, 0, &controls, &[]);

        let granted_total: u32 = plan.candidates.iter().map(|candidate| candidate.threads).sum();
        let idle_all: f64 = busy.iter().map(|busy| 1.0 - busy).sum();
        let idle_allowed: f64 = busy
            .iter()
            .zip(&kept)
            .filter(|(_, kept)| !**kept)
            .map(|(busy, _)| 1.0 - busy)
            .sum();
        let controlled =
            (idle_allowed - headroom - f64::from(held)).min(f64::from(max_threads));
        prop_assert!(granted_total <= max_threads);
        prop_assert!(f64::from(granted_total) <= controlled.max(0.0) + 1e-6);
        for candidate in &plan.candidates {
            let index: usize = candidate.job.as_str()[1..].parse().unwrap();
            let (min, extra) = jobs[index];
            prop_assert!(candidate.threads >= min && candidate.threads <= min + extra);
        }
        for wait in plan.waits.iter().filter(|wait| wait.reason == WaitReason::Cpu) {
            let min = f64::from(u32::try_from(wait.need.need).unwrap());
            prop_assert!(idle_all - headroom - f64::from(granted_total) < min + 1e-6);
            prop_assert!(controlled - f64::from(granted_total) < min + 1e-6);
        }
        for wait in &plan.waits {
            prop_assert!(matches!(
                wait.reason,
                WaitReason::Cpu | WaitReason::Profile | WaitReason::Held
            ));
        }
    }

    #[test]
    fn a_lone_job_whose_minimum_the_controlled_idle_covers_is_admitted(
        (busy, kept, max_threads, held, jobs) in arbitrary_case()
    ) {
        let threads = u32::try_from(busy.len()).unwrap();
        let keep: Vec<String> = (0..threads)
            .filter(|&cpu| kept[usize::try_from(cpu).unwrap()])
            .map(|cpu| cpu.to_string())
            .collect();
        let toml = format!(
            "[profiles.desk]\nkeep_cpus = \"{}\"\nmax_threads = {max_threads}\n",
            keep.join(",")
        );
        let (mut sched, mut controls) = scheduler(threads, &toml);
        if held > 0 {
            controls.holds.threads.insert(
                "build".into(),
                ThreadsHold { threads: held, until: "2026-12-11T15:40:00Z".parse().unwrap() },
            );
        }
        let (min, extra) = jobs[0];
        sched.enqueue(job("j0", "g0", min, min + extra), vec![], 0);
        let headroom = f64::from(sched.config().cpu.headroom_threads);

        let plan = plan_at(&mut sched, &busy, 0, &controls, &[]);

        let idle_allowed: f64 = busy
            .iter()
            .zip(&kept)
            .filter(|(_, kept)| !**kept)
            .map(|(busy, _)| 1.0 - busy)
            .sum();
        let controlled =
            (idle_allowed - headroom - f64::from(held)).min(f64::from(max_threads));
        if controlled >= f64::from(min) + 1e-3 {
            prop_assert_eq!(plan.candidates.len(), 1);
            let whole = (0..=max_threads)
                .rev()
                .find(|threads| f64::from(*threads) <= controlled + 1e-9)
                .unwrap();
            let expected = (min + extra).min(whole);
            prop_assert_eq!(plan.candidates[0].threads, expected);
        } else if controlled < f64::from(min) - 1e-3 {
            prop_assert_eq!(plan.candidates, Vec::<airspace_sched::Candidate>::new());
        }
    }
}
