use std::path::Path;

use airspace_memory::{Confidence, Estimate, estimate};
use airspace_model::{CpuList, HostFacts, MachineConfig, MemoryConfig};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

fn memory(raw: &str) -> MemoryConfig {
    let host = HostFacts {
        name: "test".into(),
        threads: 32,
        mem_total: 64 * GIB,
        l3_cpu0: CpuList::default(),
    };
    MachineConfig::resolve_with_state_dir(Some(raw), &host, Path::new("/nonexistent-state"))
        .expect("valid machine config")
        .memory
}

fn config() -> MemoryConfig {
    memory("[memory]\nunknown_estimate = \"4GiB\"\nlarge_cutoff = \"8GiB\"\n")
}

fn runs(groups: &[(usize, u64)]) -> Vec<u64> {
    groups
        .iter()
        .flat_map(|&(count, bytes)| std::iter::repeat_n(bytes, count))
        .collect()
}

#[test]
fn no_history_estimates_exactly_unknown_estimate() {
    assert_eq!(
        estimate(&[], None, &config()),
        Estimate {
            bytes: 4 * GIB,
            confidence: Confidence::Low,
            large: false,
        }
    );
}

#[test]
fn small_peaks_below_tail_count_are_raised_to_unknown_estimate() {
    let peaks = runs(&[(39, GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config()),
        Estimate {
            bytes: 4 * GIB,
            confidence: Confidence::Low,
            large: false,
        }
    );
}

#[test]
fn thirty_nine_runs_use_largest_observed_plus_margin() {
    let peaks = runs(&[(38, GIB), (1, 10 * GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config()),
        Estimate {
            bytes: 10 * GIB + 1536 * MIB,
            confidence: Confidence::Low,
            large: true,
        }
    );
}

#[test]
fn forty_runs_use_the_tail_with_the_minimum_margin() {
    let peaks = runs(&[(39, GIB), (1, 10 * GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config()),
        Estimate {
            bytes: GIB + 256 * MIB,
            confidence: Confidence::High,
            large: false,
        }
    );
}

#[test]
fn tail_is_the_ninety_fifth_percentile_with_percent_margin() {
    let peaks = runs(&[(36, GIB), (3, 5 * GIB), (1, 10 * GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config()),
        Estimate {
            bytes: 5 * GIB + 768 * MIB,
            confidence: Confidence::High,
            large: false,
        }
    );
}

#[test]
fn percent_margin_has_no_rounding_byte() {
    let peaks = runs(&[(40, 2000 * MIB)]);
    assert_eq!(estimate(&peaks, None, &config()).bytes, 2300 * MIB);
}

#[test]
fn only_the_last_history_runs_count() {
    let peaks = runs(&[(10, 50 * GIB), (100, GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config()),
        Estimate {
            bytes: GIB + 256 * MIB,
            confidence: Confidence::High,
            large: false,
        }
    );
}

#[test]
fn history_runs_also_bounds_the_tail_count() {
    let config = memory("[memory]\nunknown_estimate = \"4GiB\"\nhistory_runs = 30\n");
    let peaks = runs(&[(50, GIB)]);
    assert_eq!(
        estimate(&peaks, None, &config),
        Estimate {
            bytes: 4 * GIB,
            confidence: Confidence::Low,
            large: false,
        }
    );
}

#[test]
fn declared_mem_raises_a_tail_estimate() {
    let peaks = runs(&[(40, GIB)]);
    assert_eq!(
        estimate(&peaks, Some(3 * GIB), &config()),
        Estimate {
            bytes: 3 * GIB,
            confidence: Confidence::High,
            large: false,
        }
    );
}

#[test]
fn declared_mem_below_the_estimate_changes_nothing() {
    let peaks = runs(&[(40, GIB)]);
    assert_eq!(
        estimate(&peaks, Some(MIB), &config()).bytes,
        GIB + 256 * MIB
    );
}

#[test]
fn declared_mem_raises_an_unknown_estimate_and_keeps_low_confidence() {
    assert_eq!(
        estimate(&[], Some(9 * GIB), &config()),
        Estimate {
            bytes: 9 * GIB,
            confidence: Confidence::Low,
            large: true,
        }
    );
}

#[test]
fn large_starts_at_the_cutoff() {
    let peaks = runs(&[(40, GIB)]);
    let at = memory("[memory]\nlarge_cutoff = 1342177280\n");
    let above = memory("[memory]\nlarge_cutoff = 1342177281\n");
    assert!(estimate(&peaks, None, &at).large);
    assert!(!estimate(&peaks, None, &above).large);
}

#[test]
fn bursty_means_large_or_low_confidence() {
    let make = |confidence, large| Estimate {
        bytes: GIB,
        confidence,
        large,
    };
    assert!(make(Confidence::Low, false).bursty());
    assert!(make(Confidence::High, true).bursty());
    assert!(make(Confidence::Low, true).bursty());
    assert!(!make(Confidence::High, false).bursty());
}
