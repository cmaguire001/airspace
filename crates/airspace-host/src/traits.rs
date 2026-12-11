use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use airspace_model::{CpuList, HostFacts, PressureLine, PressureSample};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

pub use rustix::process::Signal;

pub trait Clock: Send + Sync {
    /// Milliseconds on a monotonic clock whose origin is arbitrary.
    fn now_ms(&self) -> u64;
    fn wall(&self) -> SystemTime;
}

pub trait HostProbe: Send + Sync {
    fn facts(&self) -> Result<HostFacts, HostError>;
    /// Cumulative per-CPU times keyed by CPU number, in kernel clock ticks.
    fn cpu_times(&self) -> Result<BTreeMap<u32, CpuTimes>, HostError>;
    fn meminfo(&self) -> Result<MemInfo, HostError>;
    /// A kernel without pressure files yields empty readings rather than an error.
    fn pressure(&self) -> Result<Pressure, HostError>;
    /// `None` when no process `pid` exists.
    fn start_token(&self, pid: u32) -> Result<Option<StartToken>, HostError>;
    fn boot_id(&self) -> Result<String, HostError>;
    fn session_usage(&self, sid: u32) -> Result<SessionUsage, HostError>;
}

/// Every operation is confined to the implementation's own subtree; a leaf name that is not
/// one plain path component, or that resolves outside the subtree, is refused.
pub trait Cgroups: Send + Sync {
    fn support(&self) -> Result<CgroupSupport, HostError>;
    fn prepare(&self) -> Result<(), HostError>;
    fn create_leaf(&self, name: &str, settings: &LeafSettings) -> Result<CgroupLeaf, HostError>;
    fn usage(&self, name: &str) -> Result<CgroupUsage, HostError>;
    fn kill(&self, name: &str) -> Result<(), HostError>;
    /// Removing a leaf that does not exist succeeds.
    fn remove(&self, name: &str) -> Result<(), HostError>;
}

pub trait Spawner: Send + Sync {
    fn spawn(&self, request: SpawnRequest) -> Result<Spawned, HostError>;
    /// Signals every process group of session `sid` except the leader's own, so the shim that
    /// leads the session survives to record how its command ended. Returns the groups signalled.
    fn signal_session(&self, sid: u32, signal: Signal) -> Result<usize, HostError>;
    /// `None` while the shim has not yet written the file.
    fn read_exit(&self, exit_file: &Path) -> Result<Option<ExitRecord>, HostError>;
}

pub trait PortProbe: Send + Sync {
    fn is_free(&self, port: u16) -> bool;
}

#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn wall(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Identifies one process incarnation: a pid alone is reused after exit and across boots.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct StartToken {
    pub boot_id: String,
    /// Field 22 of `/proc/PID/stat`: start time after boot, in clock ticks.
    pub starttime: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExitRecord {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub ended_at: Timestamp,
    pub max_rss_kib: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(&self) -> u64 {
        self.busy() + self.idle + self.iowait
    }

    pub fn busy(&self) -> u64 {
        self.user + self.nice + self.system + self.irq + self.softirq + self.steal
    }

    /// Busy share of the interval between `earlier` and `self`, in 0..=1; 0 for an empty interval.
    pub fn busy_fraction_since(&self, earlier: &CpuTimes) -> f64 {
        let total = self.total().saturating_sub(earlier.total());
        if total == 0 {
            return 0.0;
        }
        let busy = self.busy().saturating_sub(earlier.busy()).min(total);
        #[expect(
            clippy::cast_precision_loss,
            reason = "tick deltas stay far below 2^52"
        )]
        let fraction = busy as f64 / total as f64;
        fraction
    }
}

/// Bytes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemInfo {
    pub total: u64,
    pub available: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PsiLine {
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    pub total_us: u64,
}

impl From<PsiLine> for PressureLine {
    fn from(line: PsiLine) -> Self {
        Self {
            avg10: line.avg10,
            total_us: line.total_us,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PsiReading {
    pub some: Option<PsiLine>,
    pub full: Option<PsiLine>,
}

impl PsiReading {
    pub fn sample(&self) -> PressureSample {
        PressureSample {
            some: self.some.map(Into::into),
            full: self.full.map(Into::into),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pressure {
    pub memory: PsiReading,
    pub cpu: PsiReading,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SessionUsage {
    pub processes: u32,
    pub rss_bytes: u64,
    pub cpu_usec: u64,
}

/// Which controllers `cgroup.controllers` lists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Controllers {
    pub cpu: bool,
    pub memory: bool,
    pub pids: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CgroupSupport {
    pub controllers: Controllers,
    pub can_create_child: bool,
}

impl CgroupSupport {
    pub fn enforceable(&self) -> bool {
        let Controllers { cpu, memory, pids } = self.controllers;
        cpu && memory && pids && self.can_create_child
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LeafSettings {
    /// Granted threads; the leaf's `cpu.weight` is 100 per thread, kept within 1..=10000.
    pub threads: u32,
    /// `None` writes no memory control file at all.
    pub memory: Option<MemoryLimits>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryLimits {
    pub max_bytes: u64,
    pub swap_max_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CgroupLeaf {
    pub name: String,
    /// The leaf's `cgroup.procs`, for [`SpawnRequest::cgroup_procs`].
    pub procs: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CgroupUsage {
    pub memory_current: u64,
    /// `memory.peak` exists only on kernels from 5.19.
    pub memory_peak: Option<u64>,
    pub anon: u64,
    pub shmem: u64,
    pub events_max: u64,
    pub events_oom: u64,
    pub events_oom_kill: u64,
    pub cpu_usage_usec: u64,
}

#[derive(Debug)]
pub enum JobStdio {
    /// stdin from `/dev/null`; stdout and stderr appended to the one log file.
    Log(PathBuf),
    Handed {
        stdin: OwnedFd,
        stdout: OwnedFd,
        stderr: OwnedFd,
    },
}

#[derive(Debug)]
pub struct SpawnRequest {
    /// Run by `/bin/sh -c` under the shim.
    pub command: String,
    pub cwd: PathBuf,
    /// The complete environment; nothing is inherited from the spawner.
    pub env: BTreeMap<String, String>,
    pub stdio: JobStdio,
    pub exit_file: PathBuf,
    /// CPUs the job may run on; `None` leaves affinity unchanged.
    pub affinity: Option<CpuList>,
    pub cgroup_procs: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Spawned {
    /// The shim's pid, which is also the job's session id.
    pub pid: u32,
    pub start_token: StartToken,
}

/// The program and leading arguments that make a process act as the shim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShimProgram {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl ShimProgram {
    pub fn current_exe() -> io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: vec![OsString::from("__shim")],
        })
    }
}

#[derive(Debug)]
pub enum HostError {
    Io { path: PathBuf, source: io::Error },
    Parse { path: PathBuf, detail: String },
    InvalidName(String),
    OutsideRoot(PathBuf),
    InvalidRequest(String),
}

impl HostError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }

    pub(crate) fn parse(path: impl Into<PathBuf>, detail: impl Into<String>) -> Self {
        Self::Parse {
            path: path.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Parse { path, detail } => write!(f, "{}: {detail}", path.display()),
            Self::InvalidName(name) => write!(f, "invalid cgroup name {name:?}"),
            Self::OutsideRoot(path) => {
                write!(
                    f,
                    "{} is outside the configured cgroup root",
                    path.display()
                )
            }
            Self::InvalidRequest(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for HostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
