use std::fs;
use std::os::unix::fs::PermissionsExt;

use airspace_store::AppendLog;
use tempfile::tempdir;

#[test]
fn appends_are_visible_and_rotation_keeps_one_previous_file() {
    let root = tempdir().unwrap();
    let state = root.path().join("state");
    let path = state.join("waits.jsonl");
    let archive = state.join("waits.jsonl.1");
    let mut log = AppendLog::open(&state, "waits.jsonl", 4).unwrap();
    log.append(&1).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"1\n");
    log.append(&2).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"1\n2\n");
    assert!(!archive.exists());
    log.append(&3).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), b"1\n2\n");
    assert_eq!(fs::read(&path).unwrap(), b"3\n");
    log.append(&4).unwrap();
    log.append(&5).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), b"3\n4\n");
    assert_eq!(fs::read(&path).unwrap(), b"5\n");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&state).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn reopening_discards_an_incomplete_frame_before_appending() {
    let state = tempdir().unwrap();
    let path = state.path().join("decisions.jsonl");
    fs::write(&path, b"1\n{").unwrap();
    let mut log = AppendLog::open(state.path(), "decisions.jsonl", u64::MAX).unwrap();
    log.append(&2).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"1\n2\n");
}

#[test]
fn one_oversized_line_is_kept_without_archiving_an_empty_log() {
    let state = tempdir().unwrap();
    let path = state.path().join("utilisation.jsonl");
    let archive = state.path().join("utilisation.jsonl.1");
    let mut log = AppendLog::open(state.path(), "utilisation.jsonl", 1).unwrap();
    log.append(&12).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"12\n");
    assert!(!archive.exists());
    log.append(&3).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), b"12\n");
    assert_eq!(fs::read(&path).unwrap(), b"3\n");
}
