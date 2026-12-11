use std::fs;

use airspace_model::ClassKey;
use airspace_store::Estimates;
use tempfile::tempdir;

fn class(tool: &str) -> ClassKey {
    ClassKey {
        tool: tool.into(),
        repo: "/repo".into(),
    }
}

#[test]
fn newest_peaks_are_bounded_independently_by_class_and_fingerprint() {
    let state = tempdir().unwrap();
    let cargo = class("cargo");
    let bun = class("bun");
    let mut estimates = Estimates::load_with_history_runs(state.path(), 2).unwrap();
    assert_eq!(estimates.peaks(&cargo), [] as [u64; 0]);
    estimates.record_peak(&cargo, 1, 90);
    estimates.record_peak(&cargo, 1, 10);
    assert_eq!(estimates.peaks(&cargo), [90, 10]);
    estimates.record_peak(&cargo, 2, 30);
    assert_eq!(estimates.peaks(&cargo), [10, 30]);
    estimates.record_peak(&bun, 1, 5);
    estimates.record_peak(&cargo, 1, 10);
    assert_eq!(estimates.peaks(&cargo), [30, 10]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 1), [10, 10]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 2), [30]);
    assert_eq!(estimates.fingerprint_peaks(&bun, 1), [5]);
    estimates.record_unit_duration("/repo", "test", "a", 100);
    estimates.record_unit_duration("/repo", "test", "a", 500);
    estimates.record_unit_duration("/repo", "lint", "a", 8);
    estimates.record_unit_duration("/repo", "test", "b", 20);
    estimates.record_unit_duration("/other", "test", "a", 40);
    estimates.save().unwrap();

    let estimates = Estimates::load_with_history_runs(state.path(), 2).unwrap();
    assert_eq!(estimates.peaks(&cargo), [30, 10]);
    assert_eq!(estimates.peaks(&bun), [5]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 1), [10, 10]);
    let estimates = Estimates::load_with_history_runs(state.path(), 1).unwrap();
    assert_eq!(estimates.peaks(&cargo), [10]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 1), [10]);
    assert_eq!(estimates.unit_duration("/repo", "test", "a"), Some(200));
    assert_eq!(estimates.unit_duration("/repo", "lint", "a"), Some(8));
    assert_eq!(estimates.unit_duration("/repo", "test", "b"), Some(20));
    assert_eq!(estimates.unit_duration("/other", "test", "a"), Some(40));
    assert_eq!(estimates.unit_duration("/other", "lint", "a"), None);
}

#[test]
fn zero_limit_keeps_no_peaks() {
    let state = tempdir().unwrap();
    let mut estimates = Estimates::load_with_history_runs(state.path(), 0).unwrap();
    let cargo = class("cargo");
    estimates.record_peak(&cargo, 1, 99);
    assert_eq!(estimates.peaks(&cargo), [] as [u64; 0]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 1), [] as [u64; 0]);
    estimates.save().unwrap();
    assert_eq!(
        Estimates::load(state.path()).unwrap().peaks(&cargo),
        [] as [u64; 0]
    );
}

#[test]
fn corrupt_estimates_are_archived_before_starting_an_empty_store() {
    let state = tempdir().unwrap();
    let path = state.path().join("estimates.json");
    fs::write(&path, b"{broken").unwrap();
    let mut estimates = Estimates::load_with_history_runs(state.path(), 2).unwrap();
    let cargo = class("cargo");
    assert_eq!(estimates.peaks(&cargo), [] as [u64; 0]);
    assert_eq!(estimates.fingerprint_peaks(&cargo, 1), [] as [u64; 0]);
    assert!(!path.exists());
    let archived: Vec<_> = fs::read_dir(state.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(archived.len(), 1);
    assert!(
        archived[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("estimates.json.corrupt-")
    );
    assert_eq!(fs::read(&archived[0]).unwrap(), b"{broken");
    estimates.record_peak(&cargo, 1, 99);
    estimates.save().unwrap();
    assert_eq!(Estimates::load(state.path()).unwrap().peaks(&cargo), [99]);
}
