//! Deterministic stand-ins for the host interfaces, for tests and the simulation.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use airspace_model::{CpuList, HostFacts, HostSnapshot, PressureLine, PressureSample};

use crate::cgroup::check_name;
use crate::traits::{
    CgroupLeaf, CgroupSupport, CgroupUsage, Cgroups, Clock, CpuTimes, ExitRecord, HostError,
    HostProbe, MemInfo, PortProbe, Pressure, PsiLine, PsiReading, SessionUsage, Signal,
    SpawnRequest, Spawned, Spawner, StartToken,
};

pub const FAKE_BOOT_ID: &str = "fake-boot";
const TICKS_PER_READING: u32 = 1000;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
pub struct FakeClock {
    origin: SystemTime,
    elapsed_ms: AtomicU64,
}

impl FakeClock {
    pub fn new(origin: SystemTime) -> Self {
        Self {
            origin,
            elapsed_ms: AtomicU64::new(0),
        }
    }

    pub fn advance(&self, by: Duration) {
        let ms = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.elapsed_ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new(SystemTime::UNIX_EPOCH)
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.elapsed_ms.load(Ordering::SeqCst)
    }

    fn wall(&self) -> SystemTime {
        self.origin + Duration::from_millis(self.now_ms())
    }
}

/// A host whose readings follow scripted [`HostSnapshot`]s. Each [`HostProbe::cpu_times`] call
/// moves to the next scripted snapshot (keeping the last once the script runs out) and advances
/// every CPU's counters by one interval whose busy share is that snapshot's `cpu_busy`;
/// memory and pressure readings report the current snapshot. The model's pressure lines carry
/// only `avg10`, so the fake reports it for `avg60` and `avg300` too.
#[derive(Debug)]
pub struct FakeHost {
    state: Mutex<FakeHostState>,
}

#[derive(Debug)]
struct FakeHostState {
    facts: HostFacts,
    current: HostSnapshot,
    script: VecDeque<HostSnapshot>,
    counters: BTreeMap<u32, CpuTimes>,
    start_tokens: BTreeMap<u32, StartToken>,
    sessions: BTreeMap<u32, SessionUsage>,
}

impl FakeHost {
    pub fn new(facts: HostFacts, initial: HostSnapshot) -> Self {
        Self {
            state: Mutex::new(FakeHostState {
                facts,
                current: initial,
                script: VecDeque::new(),
                counters: BTreeMap::new(),
                start_tokens: BTreeMap::new(),
                sessions: BTreeMap::new(),
            }),
        }
    }

    pub fn script(&self, snapshots: impl IntoIterator<Item = HostSnapshot>) {
        locked(&self.state).script.extend(snapshots);
    }

    pub fn set_snapshot(&self, snapshot: HostSnapshot) {
        let mut state = locked(&self.state);
        state.script.clear();
        state.current = snapshot;
    }

    pub fn set_start_token(&self, pid: u32, token: Option<StartToken>) {
        let mut state = locked(&self.state);
        match token {
            Some(token) => state.start_tokens.insert(pid, token),
            None => state.start_tokens.remove(&pid),
        };
    }

    pub fn set_session_usage(&self, sid: u32, usage: SessionUsage) {
        locked(&self.state).sessions.insert(sid, usage);
    }
}

fn psi_from(sample: PressureSample) -> PsiReading {
    let line = |line: Option<PressureLine>| {
        line.map(|line| PsiLine {
            avg10: line.avg10,
            avg60: line.avg10,
            avg300: line.avg10,
            total_us: line.total_us,
        })
    };
    PsiReading {
        some: line(sample.some),
        full: line(sample.full),
    }
}

impl HostProbe for FakeHost {
    fn facts(&self) -> Result<HostFacts, HostError> {
        Ok(locked(&self.state).facts.clone())
    }

    fn cpu_times(&self) -> Result<BTreeMap<u32, CpuTimes>, HostError> {
        let mut state = locked(&self.state);
        if let Some(next) = state.script.pop_front() {
            state.current = next;
        }
        let busy: Vec<(u32, f64)> = state
            .current
            .cpu_busy
            .iter()
            .map(|(&cpu, &busy)| (cpu, busy))
            .collect();
        for (cpu, fraction) in busy {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the clamped product lies in 0..=1000"
            )]
            let busy_ticks =
                (fraction.clamp(0.0, 1.0) * f64::from(TICKS_PER_READING)).round() as u64;
            let counters = state.counters.entry(cpu).or_default();
            counters.user += busy_ticks;
            counters.idle += u64::from(TICKS_PER_READING) - busy_ticks;
        }
        Ok(state.counters.clone())
    }

    fn meminfo(&self) -> Result<MemInfo, HostError> {
        let state = locked(&self.state);
        Ok(MemInfo {
            total: state.current.mem_total,
            available: state.current.mem_available,
        })
    }

    fn pressure(&self) -> Result<Pressure, HostError> {
        let state = locked(&self.state);
        Ok(Pressure {
            memory: psi_from(state.current.psi_memory),
            cpu: psi_from(state.current.psi_cpu),
        })
    }

    fn start_token(&self, pid: u32) -> Result<Option<StartToken>, HostError> {
        Ok(locked(&self.state).start_tokens.get(&pid).cloned())
    }

    fn boot_id(&self) -> Result<String, HostError> {
        Ok(FAKE_BOOT_ID.into())
    }

    fn session_usage(&self, sid: u32) -> Result<SessionUsage, HostError> {
        Ok(locked(&self.state)
            .sessions
            .get(&sid)
            .copied()
            .unwrap_or_default())
    }
}

/// An in-memory cgroup tree that applies the same name rules as [`crate::CgroupFs`]. Scripted
/// usage readings are returned in order, the last one repeating.
#[derive(Debug)]
pub struct FakeCgroups {
    state: Mutex<FakeCgroupState>,
}

#[derive(Debug, Default)]
struct FakeCgroupState {
    support: CgroupSupport,
    prepared: bool,
    leaves: BTreeMap<String, crate::traits::LeafSettings>,
    usage: BTreeMap<String, VecDeque<CgroupUsage>>,
    kills: Vec<String>,
    removed: Vec<String>,
}

pub const FAKE_CGROUP_ROOT: &str = "/fake-cgroup";

impl FakeCgroups {
    pub fn new(support: CgroupSupport) -> Self {
        Self {
            state: Mutex::new(FakeCgroupState {
                support,
                ..FakeCgroupState::default()
            }),
        }
    }

    pub fn script_usage(&self, name: &str, readings: impl IntoIterator<Item = CgroupUsage>) {
        locked(&self.state)
            .usage
            .entry(name.to_owned())
            .or_default()
            .extend(readings);
    }

    pub fn prepared(&self) -> bool {
        locked(&self.state).prepared
    }

    pub fn leaves(&self) -> BTreeMap<String, crate::traits::LeafSettings> {
        locked(&self.state).leaves.clone()
    }

    pub fn kills(&self) -> Vec<String> {
        locked(&self.state).kills.clone()
    }

    pub fn removed(&self) -> Vec<String> {
        locked(&self.state).removed.clone()
    }
}

fn missing_leaf(name: &str) -> HostError {
    HostError::io(
        Path::new(FAKE_CGROUP_ROOT).join("jobs").join(name),
        io::ErrorKind::NotFound.into(),
    )
}

impl Cgroups for FakeCgroups {
    fn support(&self) -> Result<CgroupSupport, HostError> {
        Ok(locked(&self.state).support)
    }

    fn prepare(&self) -> Result<(), HostError> {
        locked(&self.state).prepared = true;
        Ok(())
    }

    fn create_leaf(
        &self,
        name: &str,
        settings: &crate::traits::LeafSettings,
    ) -> Result<CgroupLeaf, HostError> {
        check_name(name)?;
        let mut state = locked(&self.state);
        if !state.prepared {
            return Err(HostError::io(
                Path::new(FAKE_CGROUP_ROOT).join("jobs"),
                io::ErrorKind::NotFound.into(),
            ));
        }
        state.leaves.insert(name.to_owned(), *settings);
        Ok(CgroupLeaf {
            name: name.to_owned(),
            procs: Path::new(FAKE_CGROUP_ROOT)
                .join("jobs")
                .join(name)
                .join("cgroup.procs"),
        })
    }

    fn usage(&self, name: &str) -> Result<CgroupUsage, HostError> {
        check_name(name)?;
        let mut state = locked(&self.state);
        if !state.leaves.contains_key(name) {
            return Err(missing_leaf(name));
        }
        let Some(script) = state.usage.get_mut(name) else {
            return Ok(CgroupUsage::default());
        };
        let reading = if script.len() > 1 {
            script.pop_front()
        } else {
            script.front().copied()
        };
        Ok(reading.unwrap_or_default())
    }

    fn kill(&self, name: &str) -> Result<(), HostError> {
        check_name(name)?;
        let mut state = locked(&self.state);
        if !state.leaves.contains_key(name) {
            return Err(missing_leaf(name));
        }
        state.kills.push(name.to_owned());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), HostError> {
        check_name(name)?;
        let mut state = locked(&self.state);
        if state.leaves.remove(name).is_some() {
            state.removed.push(name.to_owned());
        }
        Ok(())
    }
}

/// What [`FakeSpawner`] kept of one spawn; the request's descriptors are dropped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FakeSpawn {
    pub pid: u32,
    pub command: String,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub exit_file: PathBuf,
    pub affinity: Option<CpuList>,
    pub cgroup_procs: Option<PathBuf>,
}

/// Records spawns and signals; a job runs until a test calls [`FakeSpawner::finish`].
#[derive(Debug)]
pub struct FakeSpawner {
    state: Mutex<FakeSpawnState>,
}

#[derive(Debug)]
struct FakeSpawnState {
    next_pid: u32,
    spawns: Vec<FakeSpawn>,
    running: BTreeSet<u32>,
    exits: BTreeMap<PathBuf, ExitRecord>,
    signals: Vec<(u32, Signal)>,
    fail_next: Option<String>,
    next_stdout: Option<String>,
}

pub const FAKE_FIRST_PID: u32 = 1000;

impl Default for FakeSpawner {
    fn default() -> Self {
        Self {
            state: Mutex::new(FakeSpawnState {
                next_pid: FAKE_FIRST_PID,
                spawns: Vec::new(),
                running: BTreeSet::new(),
                exits: BTreeMap::new(),
                signals: Vec::new(),
                fail_next: None,
                next_stdout: None,
            }),
        }
    }
}

impl FakeSpawner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawns(&self) -> Vec<FakeSpawn> {
        locked(&self.state).spawns.clone()
    }

    pub fn running(&self) -> Vec<u32> {
        locked(&self.state).running.iter().copied().collect()
    }

    pub fn signals(&self) -> Vec<(u32, Signal)> {
        locked(&self.state).signals.clone()
    }

    pub fn set_next_stdout(&self, output: &str) {
        locked(&self.state).next_stdout = Some(output.into());
    }

    pub fn fail_next_spawn(&self, message: impl Into<String>) {
        locked(&self.state).fail_next = Some(message.into());
    }

    /// Ends job `pid` with `record`; false when `pid` is not a running fake job.
    pub fn finish(&self, pid: u32, record: ExitRecord) -> bool {
        let mut state = locked(&self.state);
        if !state.running.remove(&pid) {
            return false;
        }
        let Some(exit_file) = state
            .spawns
            .iter()
            .find(|spawn| spawn.pid == pid)
            .map(|spawn| spawn.exit_file.clone())
        else {
            return false;
        };
        state.exits.insert(exit_file, record);
        true
    }

    pub fn start_token_for(pid: u32) -> StartToken {
        StartToken {
            boot_id: FAKE_BOOT_ID.into(),
            starttime: u64::from(pid),
        }
    }
}

impl Spawner for FakeSpawner {
    fn spawn(&self, request: SpawnRequest) -> Result<Spawned, HostError> {
        let mut state = locked(&self.state);
        if let Some(message) = state.fail_next.take() {
            return Err(HostError::InvalidRequest(message));
        }
        if let Some(output) = state.next_stdout.take()
            && let crate::JobStdio::Handed { stdout, .. } = request.stdio
        {
            use std::io::Write as _;
            std::fs::File::from(stdout)
                .write_all(output.as_bytes())
                .unwrap();
        }
        let pid = state.next_pid;
        state.next_pid += 1;
        state.running.insert(pid);
        state.spawns.push(FakeSpawn {
            pid,
            command: request.command,
            cwd: request.cwd,
            env: request.env,
            exit_file: request.exit_file,
            affinity: request.affinity,
            cgroup_procs: request.cgroup_procs,
        });
        Ok(Spawned {
            pid,
            start_token: Self::start_token_for(pid),
        })
    }

    fn signal_session(&self, sid: u32, signal: Signal) -> Result<usize, HostError> {
        let mut state = locked(&self.state);
        state.signals.push((sid, signal));
        Ok(usize::from(state.running.contains(&sid)))
    }

    fn read_exit(&self, exit_file: &Path) -> Result<Option<ExitRecord>, HostError> {
        Ok(locked(&self.state).exits.get(exit_file).cloned())
    }
}

#[derive(Debug, Default)]
pub struct FakePorts {
    busy: Mutex<BTreeSet<u16>>,
}

impl FakePorts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn occupy(&self, port: u16) {
        locked(&self.busy).insert(port);
    }

    pub fn release(&self, port: u16) {
        locked(&self.busy).remove(&port);
    }
}

impl PortProbe for FakePorts {
    fn is_free(&self, port: u16) -> bool {
        port != 0 && !locked(&self.busy).contains(&port)
    }
}
