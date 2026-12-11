use airspace_model::MemoryConfig;

use crate::scale;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confidence {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Estimate {
    pub bytes: u64,
    pub confidence: Confidence,
    /// At or above `memory.large_cutoff`.
    pub large: bool,
}

impl Estimate {
    /// Whether this start may only launch while no other bursty start is unobserved.
    pub fn bursty(&self) -> bool {
        self.large || self.confidence == Confidence::Low
    }
}

/// `peaks` lists a class's recorded peak bytes oldest first; only the last `history_runs` count.
pub fn estimate(peaks: &[u64], declared: Option<u64>, config: &MemoryConfig) -> Estimate {
    let keep = usize::try_from(config.history_runs).unwrap_or(usize::MAX);
    let recent = &peaks[peaks.len().saturating_sub(keep)..];
    let tail = usize::try_from(config.min_runs_for_tail).unwrap_or(usize::MAX);
    let (bytes, confidence) = if !recent.is_empty() && recent.len() >= tail {
        let base = percentile(recent, config.estimate_percentile);
        (base.saturating_add(margin(base, config)), Confidence::High)
    } else {
        let observed = recent.iter().max().map_or(0, |&largest| {
            largest.saturating_add(margin(largest, config))
        });
        (observed.max(config.unknown_estimate), Confidence::Low)
    };
    let bytes = bytes.max(declared.unwrap_or(0));
    Estimate {
        bytes,
        confidence,
        large: bytes >= config.large_cutoff,
    }
}

fn margin(base: u64, config: &MemoryConfig) -> u64 {
    scale(base, config.estimate_margin).max(config.estimate_margin_min)
}

/// Nearest rank, so the estimate is always a peak that was actually recorded.
fn percentile(peaks: &[u64], percentile: u32) -> u64 {
    let mut sorted = peaks.to_vec();
    sorted.sort_unstable();
    let percentile = usize::try_from(percentile).unwrap_or(100);
    let rank = (sorted.len() * percentile)
        .div_ceil(100)
        .clamp(1, sorted.len());
    sorted[rank - 1]
}
