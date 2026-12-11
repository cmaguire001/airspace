use airspace_model::{CpuConfig, HostSnapshot};

use crate::Controls;

/// Summing per-CPU idle fractions drifts just below whole numbers, which would refuse a job whose
/// minimum the host covers exactly.
pub(crate) const EPSILON: f64 = 1e-6;

/// Threads airspace may use, each figure net of headroom and start charges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Available {
    /// Admission budget with every control applied.
    pub threads: f64,
    /// The status `free_threads`: every control applied, start charges not subtracted.
    pub free_threads: u32,
    pub kept_threads: u32,
    pub held_threads: u32,
    /// Budget with the profile's kept CPUs and thread cap lifted.
    pub without_profile: f64,
    /// Budget with the threads held for named purposes given back.
    pub without_held: f64,
    /// Budget with no control applied.
    pub unrestricted: f64,
}

impl Available {
    pub(crate) fn after(self, consumed: u32) -> Self {
        let consumed = f64::from(consumed);
        Self {
            threads: (self.threads - consumed).max(0.0),
            without_profile: (self.without_profile - consumed).max(0.0),
            without_held: (self.without_held - consumed).max(0.0),
            unrestricted: (self.unrestricted - consumed).max(0.0),
            ..self
        }
    }
}

/// `running_threads` is the sum granted to airspace work still running; `start_charges` the sum
/// granted to jobs started within `start_charge`, whose load the snapshot may not show yet.
pub fn available_threads(
    snapshot: &HostSnapshot,
    cpu: &CpuConfig,
    controls: &Controls,
    running_threads: u32,
    start_charges: u32,
) -> Available {
    let keep = &controls.profile.keep_cpus;
    let (mut idle_all, mut idle_allowed, mut kept) = (0.0, 0.0, 0_u32);
    for (&cpu_id, &busy) in &snapshot.cpu_busy {
        let idle = if busy.is_finite() {
            1.0 - busy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        idle_all += idle;
        if keep.contains(cpu_id) {
            kept += 1;
        } else {
            idle_allowed += idle;
        }
    }
    let headroom = f64::from(cpu.headroom_threads);
    let held_threads = controls.held_threads();
    let held = f64::from(held_threads);
    let charged = f64::from(start_charges);
    let cap = f64::from(controls.profile.max_threads.saturating_sub(running_threads));
    let net = |idle: f64, held: f64| idle - headroom - held;

    Available {
        threads: net(idle_allowed, held + charged).min(cap).max(0.0),
        free_threads: whole(net(idle_allowed, held).min(cap)),
        kept_threads: kept,
        held_threads,
        without_profile: net(idle_all, held + charged).max(0.0),
        without_held: net(idle_allowed, charged).min(cap).max(0.0),
        unrestricted: net(idle_all, charged).max(0.0),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn whole(threads: f64) -> u32 {
    (threads + EPSILON).floor().clamp(0.0, f64::from(u32::MAX)) as u32
}

pub(crate) fn covers(budget: f64, threads: u32) -> bool {
    budget + EPSILON >= f64::from(threads)
}
