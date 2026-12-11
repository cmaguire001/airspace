use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::CpuList;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostFacts {
    pub name: String,
    pub threads: u32,
    pub mem_total: u64,
    pub l3_cpu0: CpuList,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostSnapshot {
    pub sampled_at: Timestamp,
    /// Busy fraction in 0..=1 for each measured CPU.
    pub cpu_busy: BTreeMap<u32, f64>,
    pub mem_total: u64,
    pub mem_available: u64,
    pub psi_memory: PressureSample,
    pub psi_cpu: PressureSample,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PressureSample {
    pub some: Option<PressureLine>,
    pub full: Option<PressureLine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PressureLine {
    /// Percent of time stalled over the kernel’s ten-second average.
    pub avg10: f64,
    pub total_us: u64,
}
