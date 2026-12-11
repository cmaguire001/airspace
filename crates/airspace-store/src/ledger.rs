use std::borrow::Borrow;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use airspace_model::{JobId, JobSpec, ProfileSource, RequestId};
use airspace_proto::{GateResult, Outcome, PendingProposal, Request, RunResult};
use jiff::Timestamp;
use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::{
    PendingFile, StoreError, append_line, json_line, private_dir, private_file, sync_parent,
};

pub(crate) const LEDGER: &str = "ledger.jsonl";
const VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestResult {
    Gate(GateResult),
    Run(RunResult),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobStartToken {
    pub boot_id: String,
    pub starttime: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LedgerRecord {
    DaemonStarted {
        ts: Timestamp,
        pid: u32,
    },
    RequestSubmitted {
        ts: Timestamp,
        id: RequestId,
        request: Box<Request>,
    },
    JobQueued {
        ts: Timestamp,
        job: Box<JobSpec>,
    },
    JobStarted {
        ts: Timestamp,
        job: JobId,
        pid: u32,
        start_token: JobStartToken,
        leaf: Option<PathBuf>,
    },
    JobFinished {
        ts: Timestamp,
        job: JobId,
        outcome: Outcome,
        exit_code: i32,
        duration_ms: u64,
        peak_bytes: u64,
    },
    JobRequeued {
        ts: Timestamp,
        job: JobId,
        reason: String,
    },
    RequestFinished {
        ts: Timestamp,
        result: RequestResult,
    },
    ProfileSet {
        ts: Timestamp,
        name: String,
        source: ProfileSource,
        until: Option<Timestamp>,
    },
    HoldSet {
        ts: Timestamp,
        purpose: String,
        threads: u32,
        until: Option<Timestamp>,
    },
    HoldReleased {
        ts: Timestamp,
        purpose: String,
    },
    LimitSet {
        ts: Timestamp,
        id: RequestId,
        threads: Option<u32>,
    },
    ConfigSet {
        ts: Timestamp,
        key: String,
        value: String,
    },
    ProposalPending {
        ts: Timestamp,
        repo: PathBuf,
        proposal: PendingProposal,
    },
    ProposalResolved {
        ts: Timestamp,
        repo: PathBuf,
        step: String,
        unit: String,
    },
    Control {
        ts: Timestamp,
        op: String,
        caller: String,
    },
    InstanceCreated {
        ts: Timestamp,
        repo: PathBuf,
        resource: String,
        name: String,
    },
    InstanceDestroyed {
        ts: Timestamp,
        repo: PathBuf,
        resource: String,
        name: String,
    },
    Attached {
        ts: Timestamp,
        id: RequestId,
    },
    Detached {
        ts: Timestamp,
        id: RequestId,
    },
}

#[derive(Serialize, Deserialize)]
struct Frame<T> {
    v: u32,
    rec: T,
}

#[derive(Debug)]
pub struct Ledger {
    path: PathBuf,
    file: File,
    torn_lines: u64,
}

impl Ledger {
    /// Opening for replay and repair requires the state directory's exclusive writer lock.
    pub fn open(state_dir: &Path) -> Result<(Self, Vec<LedgerRecord>), StoreError> {
        private_dir(state_dir)?;
        let path = state_dir.join(LEDGER);
        let (file, created) = match private_file()
            .read(true)
            .append(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => (file, true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                (private_file().read(true).append(true).open(&path)?, false)
            }
            Err(error) => return Err(error.into()),
        };
        if created {
            sync_parent(&path)?;
        }

        let mut records = Vec::new();
        let torn_lines = if let Some(offset) = scan(&file, |record| records.push(record))? {
            file.set_len(offset)?;
            file.sync_all()?;
            1
        } else {
            0
        };
        Ok((
            Self {
                path,
                file,
                torn_lines,
            },
            records,
        ))
    }

    /// Counts incomplete final frames removed when this instance opened the ledger.
    pub fn torn_lines(&self) -> u64 {
        self.torn_lines
    }

    pub fn append(&mut self, record: impl Borrow<LedgerRecord>) -> Result<(), StoreError> {
        let frame = json_line(&Frame {
            v: VERSION,
            rec: record.borrow(),
        })?;
        append_line(&mut self.file, &frame, |file| file.sync_all())?;
        Ok(())
    }

    /// Keeps the previous ledger and returns its path when the size exceeds the limit.
    pub fn rotate_if_over(
        &mut self,
        bytes: u64,
        live_records: &[LedgerRecord],
    ) -> Result<Option<PathBuf>, StoreError> {
        if self.file.metadata()?.len() <= bytes {
            return Ok(None);
        }

        let mut next = PendingFile::create(&self.path)?;
        for record in live_records {
            let frame = json_line(&Frame {
                v: VERSION,
                rec: record,
            })?;
            next.file.write_all(&frame)?;
        }
        next.file.sync_all()?;
        let new_file = next.file.try_clone()?;

        // Publishing the archive first keeps the active path available throughout rotation.
        let stamp = Timestamp::now().strftime("%Y%m%dT%H%M%S%.9f");
        let mut sequence = 0u64;
        let archive = loop {
            let archive = self
                .path
                .with_file_name(format!("ledger.{stamp}.{sequence:010}.jsonl"));
            match fs::hard_link(&self.path, &archive) {
                Ok(()) => break archive,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => sequence += 1,
                Err(error) => return Err(error.into()),
            }
        };
        if let Err(error) = sync_parent(&self.path).and_then(|()| next.replace(&self.path)) {
            let _ = fs::remove_file(&archive);
            return Err(error.into());
        }
        self.file = new_file;
        sync_parent(&self.path)?;
        Ok(Some(archive))
    }
}

fn scan(file: &File, mut visit: impl FnMut(LedgerRecord)) -> Result<Option<u64>, StoreError> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut offset = 0;
    loop {
        line.clear();
        let size = reader.read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(None);
        }
        if line.last() != Some(&b'\n') {
            return Ok(Some(offset));
        }
        let Frame { v, rec } = serde_json::from_slice(&line)?;
        if v != VERSION {
            return Err(StoreError::LedgerVersion(v));
        }
        visit(rec);
        offset += size as u64;
    }
}

pub(crate) fn visit_records(
    path: &Path,
    visit: impl FnMut(LedgerRecord),
) -> Result<(), StoreError> {
    match File::open(path) {
        Ok(file) => {
            scan(&file, visit)?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Debug)]
#[must_use = "the state directory is locked only while the guard is held"]
pub struct StateDirLock {
    _file: File,
}

pub fn lock_state_dir(state_dir: &Path) -> Result<StateDirLock, StoreError> {
    lock(state_dir, FlockOperation::NonBlockingLockExclusive)
}

pub fn lock_state_dir_blocking(state_dir: &Path) -> Result<StateDirLock, StoreError> {
    lock(state_dir, FlockOperation::LockExclusive)
}

fn lock(state_dir: &Path, operation: FlockOperation) -> Result<StateDirLock, StoreError> {
    private_dir(state_dir)?;
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(state_dir.join("engine.lock"))?;
    loop {
        match flock(&file, operation) {
            Ok(()) => return Ok(StateDirLock { _file: file }),
            Err(Errno::INTR) => {}
            Err(Errno::WOULDBLOCK) => return Err(StoreError::EngineBusy),
            Err(error) => return Err(io::Error::from(error).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use tempfile::tempdir;

    use super::*;

    fn started(pid: u32) -> LedgerRecord {
        LedgerRecord::DaemonStarted {
            ts: Timestamp::UNIX_EPOCH,
            pid,
        }
    }

    #[test]
    fn reopen_preserves_order_and_duplicates() {
        let state = tempdir().unwrap();
        let (mut ledger, records) = Ledger::open(state.path()).unwrap();
        assert_eq!(records, [] as [LedgerRecord; 0]);
        for record in [started(3), started(1), started(3)] {
            ledger.append(record).unwrap();
        }
        drop(ledger);

        for _ in 0..2 {
            let (ledger, records) = Ledger::open(state.path()).unwrap();
            assert_eq!(records, [started(3), started(1), started(3)]);
            assert_eq!(ledger.torn_lines(), 0);
        }
    }

    #[test]
    fn unterminated_records_are_removed_even_when_the_json_is_complete() {
        for tail in [
            &b"{\"v\":"[..],
            &br#"{"v":1,"rec":{"type":"daemon_started","ts":"1970-01-01T00:00:00Z","pid":2}}"#[..],
        ] {
            let state = tempdir().unwrap();
            let path = state.path().join(LEDGER);
            let (mut ledger, _) = Ledger::open(state.path()).unwrap();
            ledger.append(started(1)).unwrap();
            let committed = fs::read(&path).unwrap();
            drop(ledger);
            OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(tail)
                .unwrap();

            let (mut ledger, records) = Ledger::open(state.path()).unwrap();
            assert_eq!(records, [started(1)]);
            assert_eq!(ledger.torn_lines(), 1);
            assert_eq!(fs::read(&path).unwrap(), committed);
            ledger.append(started(3)).unwrap();
            drop(ledger);
            let (ledger, records) = Ledger::open(state.path()).unwrap();
            assert_eq!(records, [started(1), started(3)]);
            assert_eq!(ledger.torn_lines(), 0);
        }
    }

    #[test]
    fn torn_only_file_is_cut_but_committed_corruption_is_preserved() {
        let state = tempdir().unwrap();
        let path = state.path().join(LEDGER);
        fs::write(&path, b"{").unwrap();
        let (ledger, records) = Ledger::open(state.path()).unwrap();
        assert_eq!(records, [] as [LedgerRecord; 0]);
        assert_eq!(ledger.torn_lines(), 1);
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        drop(ledger);

        fs::write(&path, b"{\n").unwrap();
        assert!(matches!(
            Ledger::open(state.path()),
            Err(StoreError::Json(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), b"{\n");
    }

    #[test]
    fn rotation_preserves_each_archive_and_reopens_with_only_live_records() {
        let state = tempdir().unwrap();
        let path = state.path().join(LEDGER);
        let (mut ledger, _) = Ledger::open(state.path()).unwrap();
        ledger.append(started(1)).unwrap();
        let old = fs::read(&path).unwrap();
        let bytes = fs::metadata(&path).unwrap().len();
        assert_eq!(ledger.rotate_if_over(bytes, &[]).unwrap(), None);

        let first = ledger
            .rotate_if_over(bytes - 1, &[started(2)])
            .unwrap()
            .unwrap();
        let name = first.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("ledger."));
        assert_eq!(first.extension().unwrap(), "jsonl");
        assert!(name.contains('T'));
        assert_eq!(fs::read(&first).unwrap(), old);
        ledger.append(started(3)).unwrap();
        drop(ledger);

        let (mut ledger, records) = Ledger::open(state.path()).unwrap();
        assert_eq!(records, [started(2), started(3)]);
        let before_second = fs::read(&path).unwrap();
        let second = ledger.rotate_if_over(0, &[]).unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), old);
        assert_eq!(fs::read(second).unwrap(), before_second);
        drop(ledger);
        assert_eq!(
            Ledger::open(state.path()).unwrap().1,
            [] as [LedgerRecord; 0]
        );
    }

    #[test]
    fn competing_process_gets_engine_busy_and_release_allows_reacquisition() {
        let root = tempdir().unwrap();
        let state = root.path().join("state");
        let guard = lock_state_dir(&state).unwrap();
        let _other = lock_state_dir(&root.path().join("other")).unwrap();
        let (completed, result) = mpsc::channel();
        thread::scope(|scope| {
            let state = &state;
            let directory = root.path();
            scope.spawn(move || {
                let status = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "ledger::tests::lock_check_child"])
                    .env("AIRSPACE_STATE_DIR", state)
                    .env("AIRSPACE_SOCKET", directory.join("socket"))
                    .env("AIRSPACE_CONFIG", directory.join("machine.toml"))
                    .env("AIRSPACE_STORE_LOCK_CHECK", "1")
                    .stdin(Stdio::null())
                    .status();
                let _ = completed.send(status);
            });
            let status = result.recv_timeout(Duration::from_secs(2));
            drop(guard);
            assert!(status.unwrap().unwrap().success());
        });
        drop(lock_state_dir(&state).unwrap());
    }

    #[test]
    fn lock_check_child() {
        if std::env::var_os("AIRSPACE_STORE_LOCK_CHECK").is_some() {
            let path = PathBuf::from(std::env::var_os("AIRSPACE_STATE_DIR").unwrap());
            assert!(matches!(lock_state_dir(&path), Err(StoreError::EngineBusy)));
        }
    }

    #[test]
    fn blocking_lock_waits_for_release() {
        let state = tempdir().unwrap();
        let guard = lock_state_dir(state.path()).unwrap();
        let (acquired, receiver) = mpsc::channel();
        thread::scope(|scope| {
            let path = state.path();
            scope.spawn(move || {
                acquired.send(lock_state_dir_blocking(path)).unwrap();
            });
            let pending = receiver.recv_timeout(Duration::from_millis(30));
            drop(guard);
            assert!(matches!(pending, Err(mpsc::RecvTimeoutError::Timeout)));
            drop(
                receiver
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .unwrap(),
            );
        });
    }
}
