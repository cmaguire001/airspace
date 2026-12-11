use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags};

use crate::traits::{
    CgroupLeaf, CgroupSupport, CgroupUsage, Cgroups, Controllers, HostError, LeafSettings,
};

const DAEMON_LEAF: &str = "daemon";
const JOBS_GROUP: &str = "jobs";
const PROBE: &str = "airspace-probe";
const SUBTREE_CONTROLLERS: &str = "+cpu +memory +pids";
const MAX_CPU_WEIGHT: u64 = 10_000;

/// cgroup v2 access confined to one directory, the daemon's own delegated subtree: the daemon
/// moves into `daemon/` and every job gets a leaf under `jobs/`.
#[derive(Clone, Debug)]
pub struct CgroupFs {
    root: PathBuf,
}

impl CgroupFs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn canonical_root(&self) -> Result<PathBuf, HostError> {
        fs::canonicalize(&self.root).map_err(|err| HostError::io(&self.root, err))
    }

    fn ensure_dir(&self, parent: &Path, name: &str) -> Result<PathBuf, HostError> {
        let path = parent.join(name);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(HostError::io(path, err)),
        }
        confined(&path, &self.canonical_root()?)
    }

    fn jobs_dir(&self) -> Result<PathBuf, HostError> {
        let root = self.canonical_root()?;
        confined(&root.join(JOBS_GROUP), &root)
    }

    fn existing_leaf(&self, name: &str) -> Result<PathBuf, HostError> {
        check_name(name)?;
        let jobs = self.jobs_dir()?;
        confined(&jobs.join(name), &jobs)
    }
}

impl Cgroups for CgroupFs {
    fn support(&self) -> Result<CgroupSupport, HostError> {
        let root = self.canonical_root()?;
        let controllers = read_control(&root, "cgroup.controllers")?.unwrap_or_default();
        let has = |name: &str| controllers.split_ascii_whitespace().any(|c| c == name);
        let probe = root.join(PROBE);
        let can_create_child = match fs::create_dir(&probe) {
            Ok(()) => true,
            Err(err) => err.kind() == io::ErrorKind::AlreadyExists,
        };
        if can_create_child {
            fs::remove_dir(&probe).map_err(|err| HostError::io(&probe, err))?;
        }
        Ok(CgroupSupport {
            controllers: Controllers {
                cpu: has("cpu"),
                memory: has("memory"),
                pids: has("pids"),
            },
            can_create_child,
        })
    }

    /// cgroup v2 lets a group enable controllers for its children only once it holds no process
    /// itself, so the daemon leaves the root before the root's `subtree_control` is written.
    fn prepare(&self) -> Result<(), HostError> {
        let root = self.canonical_root()?;
        let daemon = self.ensure_dir(&root, DAEMON_LEAF)?;
        write_control(&daemon, "cgroup.procs", "0")?;
        write_control(&root, "cgroup.subtree_control", SUBTREE_CONTROLLERS)?;
        let jobs = self.ensure_dir(&root, JOBS_GROUP)?;
        write_control(&jobs, "cgroup.subtree_control", SUBTREE_CONTROLLERS)
    }

    fn create_leaf(&self, name: &str, settings: &LeafSettings) -> Result<CgroupLeaf, HostError> {
        check_name(name)?;
        let jobs = self.jobs_dir()?;
        let leaf = jobs.join(name);
        match fs::create_dir(&leaf) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(HostError::io(leaf, err)),
        }
        let leaf = confined(&leaf, &jobs)?;
        let weight = (u64::from(settings.threads) * 100).clamp(1, MAX_CPU_WEIGHT);
        write_control(&leaf, "cpu.weight", &weight.to_string())?;
        if let Some(memory) = settings.memory {
            write_control(&leaf, "memory.max", &memory.max_bytes.to_string())?;
            write_control(&leaf, "memory.swap.max", &memory.swap_max_bytes.to_string())?;
            write_control(&leaf, "memory.oom.group", "1")?;
        }
        Ok(CgroupLeaf {
            name: name.to_owned(),
            procs: leaf.join("cgroup.procs"),
        })
    }

    fn usage(&self, name: &str) -> Result<CgroupUsage, HostError> {
        let leaf = self.existing_leaf(name)?;
        let number = |file: &str| -> Result<Option<u64>, HostError> {
            read_control(&leaf, file)?
                .map(|text| {
                    text.trim()
                        .parse::<u64>()
                        .map_err(|_| HostError::parse(leaf.join(file), "expected a byte count"))
                })
                .transpose()
        };
        let required = |file: &str| -> Result<String, HostError> {
            read_control(&leaf, file)?
                .ok_or_else(|| HostError::io(leaf.join(file), io::ErrorKind::NotFound.into()))
        };
        let memory_current = number("memory.current")?.ok_or_else(|| {
            HostError::io(leaf.join("memory.current"), io::ErrorKind::NotFound.into())
        })?;
        let stat = required("memory.stat")?;
        let events = required("memory.events")?;
        let cpu = required("cpu.stat")?;
        Ok(CgroupUsage {
            memory_current,
            memory_peak: number("memory.peak")?,
            anon: keyed(&stat, "anon"),
            shmem: keyed(&stat, "shmem"),
            events_max: keyed(&events, "max"),
            events_oom: keyed(&events, "oom"),
            events_oom_kill: keyed(&events, "oom_kill"),
            cpu_usage_usec: keyed(&cpu, "usage_usec"),
        })
    }

    fn kill(&self, name: &str) -> Result<(), HostError> {
        let leaf = self.existing_leaf(name)?;
        write_control(&leaf, "cgroup.kill", "1")
    }

    fn remove(&self, name: &str) -> Result<(), HostError> {
        check_name(name)?;
        let jobs = self.jobs_dir()?;
        let leaf = jobs.join(name);
        if let Err(err) = fs::symlink_metadata(&leaf) {
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(());
            }
            return Err(HostError::io(leaf, err));
        }
        let leaf = confined(&leaf, &jobs)?;
        fs::remove_dir(&leaf).map_err(|err| HostError::io(leaf, err))
    }
}

/// Resolves symlinks so a link planted inside the root cannot carry a write outside it.
fn confined(path: &Path, within: &Path) -> Result<PathBuf, HostError> {
    let canonical = fs::canonicalize(path).map_err(|err| HostError::io(path, err))?;
    if canonical.starts_with(within) {
        Ok(canonical)
    } else {
        Err(HostError::OutsideRoot(canonical))
    }
}

pub(crate) fn check_name(name: &str) -> Result<(), HostError> {
    let plain = !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if plain {
        Ok(())
    } else {
        Err(HostError::InvalidName(name.to_owned()))
    }
}

/// `NOFOLLOW` keeps a control file that is really a symlink from redirecting the write.
/// `CREATE` is harmless on cgroupfs, where interface files already exist and new ones cannot be
/// made, and lets a plain directory stand in for cgroupfs in tests.
fn write_control(dir: &Path, file: &str, value: &str) -> Result<(), HostError> {
    let path = dir.join(file);
    let flags =
        OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(&path, flags, Mode::from_raw_mode(0o644))
        .map_err(|err| HostError::io(&path, err.into()))?;
    File::from(fd)
        .write_all(value.as_bytes())
        .map_err(|err| HostError::io(path, err))
}

fn read_control(dir: &Path, file: &str) -> Result<Option<String>, HostError> {
    let path = dir.join(file);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::open(&path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(err) => return Err(HostError::io(path, err.into())),
    };
    let mut text = String::new();
    File::from(fd)
        .read_to_string(&mut text)
        .map_err(|err| HostError::io(&path, err))?;
    Ok(Some(text))
}

fn keyed(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(' ')?;
            (name == key).then(|| value.trim().parse::<u64>().ok())?
        })
        .unwrap_or(0)
}
