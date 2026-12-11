use airspace_model::MemoryConfig;

use crate::{Decision, Estimate, scale};

#[derive(Clone, Debug, PartialEq)]
pub struct CapVerdict {
    pub bytes: u64,
    pub decision: Decision,
}

/// The memory cap for a job, never above `mem_total` minus the desktop `cushion`.
pub fn cap_for(estimate: &Estimate, config: &MemoryConfig, mem_total: u64, cushion: u64) -> u64 {
    let margin = scale(estimate.bytes, config.cap_margin).max(config.cap_margin_min);
    estimate
        .bytes
        .saturating_add(margin)
        .min(mem_total.saturating_sub(cushion))
}

/// The estimate for the attempt after a job hit `old_cap`.
pub fn retry_estimate(old_cap: u64, observed_peak: u64, config: &MemoryConfig) -> u64 {
    scale(old_cap.max(observed_peak), config.retry_factor)
}

pub fn retry_allowed(retries_done: u32, config: &MemoryConfig) -> bool {
    retries_done < config.cap_retries
}
