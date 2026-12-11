use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use airspace_model::ClassKey;
use jiff::Timestamp;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::{StoreError, private_dir, sync_parent, write_json};

const DEFAULT_HISTORY_RUNS: u32 = 100;

#[derive(Debug, Default, Serialize, Deserialize)]
struct ClassPeaks {
    all: Vec<u64>,
    fingerprints: BTreeMap<u64, Vec<u64>>,
}

type UnitDurations = BTreeMap<String, BTreeMap<String, BTreeMap<String, u64>>>;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Data {
    peaks: BTreeMap<String, BTreeMap<String, ClassPeaks>>,
    unit_ms: UnitDurations,
}

#[derive(Debug)]
pub struct Estimates {
    path: PathBuf,
    history_runs: usize,
    data: Data,
}

impl Estimates {
    pub fn load(state_dir: &Path) -> Result<Self, StoreError> {
        Self::load_with_history_runs(state_dir, DEFAULT_HISTORY_RUNS)
    }

    pub fn load_with_history_runs(state_dir: &Path, history_runs: u32) -> Result<Self, StoreError> {
        let path = state_dir.join("estimates.json");
        let history_runs = history_runs as usize;
        let mut data: Data = match fs::read(&path) {
            Ok(bytes) => {
                if let Ok(data) = serde_json::from_slice(&bytes) {
                    data
                } else {
                    quarantine(&path)?;
                    Data::default()
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Data::default(),
            Err(error) => return Err(error.into()),
        };
        for peaks in data.peaks.values_mut().flat_map(BTreeMap::values_mut) {
            retain_newest(&mut peaks.all, history_runs);
            for samples in peaks.fingerprints.values_mut() {
                retain_newest(samples, history_runs);
            }
        }
        Ok(Self {
            path,
            history_runs,
            data,
        })
    }

    pub fn record_peak(&mut self, class: &ClassKey, fingerprint: u64, bytes: u64) {
        if self.history_runs == 0 {
            return;
        }
        let peaks = self
            .data
            .peaks
            .entry(class.repo.clone())
            .or_default()
            .entry(class.tool.clone())
            .or_default();
        peaks.all.push(bytes);
        retain_newest(&mut peaks.all, self.history_runs);
        let samples = peaks.fingerprints.entry(fingerprint).or_default();
        samples.push(bytes);
        retain_newest(samples, self.history_runs);
    }

    pub fn peaks(&self, class: &ClassKey) -> &[u64] {
        self.class_peaks(class)
            .map_or(&[], |peaks| peaks.all.as_slice())
    }

    pub fn fingerprint_peaks(&self, class: &ClassKey, fingerprint: u64) -> &[u64] {
        self.class_peaks(class)
            .and_then(|peaks| peaks.fingerprints.get(&fingerprint))
            .map_or(&[], Vec::as_slice)
    }

    fn class_peaks(&self, class: &ClassKey) -> Option<&ClassPeaks> {
        self.data.peaks.get(&class.repo)?.get(&class.tool)
    }

    pub fn record_unit_duration(&mut self, repo: &str, step: &str, unit: &str, ms: u64) {
        self.data
            .unit_ms
            .entry(repo.into())
            .or_default()
            .entry(step.into())
            .or_default()
            .entry(unit.into())
            .and_modify(|previous| {
                let weighted = 3 * u128::from(*previous) + u128::from(ms);
                *previous = ((weighted + 2) / 4)
                    .try_into()
                    .expect("weighted average fits in u64");
            })
            .or_insert(ms);
    }

    pub fn unit_duration(&self, repo: &str, step: &str, unit: &str) -> Option<u64> {
        self.data.unit_ms.get(repo)?.get(step)?.get(unit).copied()
    }

    pub fn save(&self) -> Result<(), StoreError> {
        private_dir(crate::parent_dir(&self.path))?;
        write_json(&self.path, &self.data)
    }
}

fn retain_newest(samples: &mut Vec<u64>, limit: usize) {
    samples.drain(..samples.len().saturating_sub(limit));
}

fn quarantine(path: &Path) -> io::Result<()> {
    let now = Timestamp::now();
    let stamp = now.strftime("%Y%m%dT%H%M%S%.9f");
    let mut sequence = 0u64;
    loop {
        let archive = path.with_file_name(format!("estimates.json.corrupt-{stamp}.{sequence:010}"));
        match renameat_with(CWD, path, CWD, archive, RenameFlags::NOREPLACE) {
            Ok(()) => return sync_parent(path),
            Err(Errno::EXIST) => sequence += 1,
            Err(Errno::NOENT) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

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
    fn zero_limit_and_corrupt_store() {
        let state = tempdir().unwrap();
        let path = state.path().join("estimates.json");
        fs::write(&path, b"{broken").unwrap();
        let mut estimates = Estimates::load_with_history_runs(state.path(), 0).unwrap();
        let cargo = class("cargo");
        estimates.record_peak(&cargo, 1, 99);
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
        estimates.save().unwrap();
        assert_eq!(
            Estimates::load(state.path()).unwrap().peaks(&cargo),
            [] as [u64; 0]
        );
    }
}
