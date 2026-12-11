use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use airspace_host::{
    CgroupFs, CgroupUsage, Cgroups, Controllers, HostError, LeafSettings, MemoryLimits,
};

/// Every file and directory under `root`, mapped to its content (`None` for a directory).
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<String>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.insert(relative, None);
                stack.push(path);
            } else if meta.file_type().is_symlink() {
                let target = fs::read_link(&path).unwrap();
                out.insert(relative, Some(format!("-> {}", target.display())));
            } else {
                out.insert(relative, Some(fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out
}

/// Files whose content is new or changed between two snapshots, with their new content.
fn written(
    before: &BTreeMap<PathBuf, Option<String>>,
    after: &BTreeMap<PathBuf, Option<String>>,
) -> BTreeMap<String, String> {
    after
        .iter()
        .filter_map(|(path, content)| {
            let content = content.as_ref()?;
            (before.get(path) != Some(&Some(content.clone())))
                .then(|| (path.display().to_string(), content.clone()))
        })
        .collect()
}

struct Layout {
    dir: tempfile::TempDir,
}

impl Layout {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("root")).unwrap();
        fs::create_dir(dir.path().join("outside")).unwrap();
        fs::write(dir.path().join("outside/victim"), "untouched").unwrap();
        fs::write(
            dir.path().join("root/cgroup.controllers"),
            "cpuset cpu io memory hugetlb pids rdma misc\n",
        )
        .unwrap();
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn outside(&self) -> PathBuf {
        self.dir.path().join("outside")
    }

    fn cgroups(&self) -> CgroupFs {
        CgroupFs::new(self.root())
    }

    fn prepared(&self) -> CgroupFs {
        let cgroups = self.cgroups();
        cgroups.prepare().unwrap();
        cgroups
    }

    fn whole(&self) -> BTreeMap<PathBuf, Option<String>> {
        snapshot(self.dir.path())
    }
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn prepare_moves_the_daemon_into_its_leaf_and_enables_three_controllers_twice() {
    let layout = Layout::new();
    let before = layout.whole();
    layout.cgroups().prepare().unwrap();
    assert_eq!(
        written(&before, &layout.whole()),
        map(&[
            ("root/daemon/cgroup.procs", "0"),
            ("root/cgroup.subtree_control", "+cpu +memory +pids"),
            ("root/jobs/cgroup.subtree_control", "+cpu +memory +pids"),
        ])
    );
}

#[test]
fn a_leaf_without_memory_limits_gets_cpu_weight_only() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let before = layout.whole();
    let leaf = cgroups
        .create_leaf(
            "j-0001",
            &LeafSettings {
                threads: 4,
                memory: None,
            },
        )
        .unwrap();
    assert_eq!(
        written(&before, &layout.whole()),
        map(&[("root/jobs/j-0001/cpu.weight", "400")])
    );
    let entries: BTreeSet<String> = fs::read_dir(layout.root().join("jobs/j-0001"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries, BTreeSet::from(["cpu.weight".to_owned()]));
    assert_eq!(leaf.name, "j-0001");
    assert_eq!(
        leaf.procs,
        fs::canonicalize(layout.root())
            .unwrap()
            .join("jobs/j-0001/cgroup.procs")
    );
}

#[test]
fn a_leaf_with_memory_limits_also_gets_max_swap_max_and_oom_group() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let before = layout.whole();
    cgroups
        .create_leaf(
            "g-20261210T175305-0001.unit-3",
            &LeafSettings {
                threads: 2,
                memory: Some(MemoryLimits {
                    max_bytes: 3_221_225_472,
                    swap_max_bytes: 0,
                }),
            },
        )
        .unwrap();
    let leaf = "root/jobs/g-20261210T175305-0001.unit-3";
    assert_eq!(
        written(&before, &layout.whole()),
        map(&[
            (&format!("{leaf}/cpu.weight"), "200"),
            (&format!("{leaf}/memory.max"), "3221225472"),
            (&format!("{leaf}/memory.swap.max"), "0"),
            (&format!("{leaf}/memory.oom.group"), "1"),
        ])
    );
}

#[test]
fn cpu_weight_is_100_per_thread_capped_at_10000_and_never_zero() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    for (threads, expected) in [
        (1, "100"),
        (99, "9900"),
        (100, "10000"),
        (101, "10000"),
        (0, "1"),
    ] {
        let name = format!("t{threads}");
        cgroups
            .create_leaf(
                &name,
                &LeafSettings {
                    threads,
                    memory: None,
                },
            )
            .unwrap();
        let weight =
            fs::read_to_string(layout.root().join("jobs").join(&name).join("cpu.weight")).unwrap();
        assert_eq!(weight, expected, "threads {threads}");
    }
}

#[test]
fn creating_an_existing_leaf_rewrites_its_settings() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let one = LeafSettings {
        threads: 1,
        memory: None,
    };
    cgroups.create_leaf("again", &one).unwrap();
    cgroups
        .create_leaf("again", &LeafSettings { threads: 3, ..one })
        .unwrap();
    assert_eq!(
        fs::read_to_string(layout.root().join("jobs/again/cpu.weight")).unwrap(),
        "300"
    );
}

#[test]
fn create_leaf_before_prepare_fails_and_writes_nothing() {
    let layout = Layout::new();
    let before = layout.whole();
    let result = layout.cgroups().create_leaf(
        "early",
        &LeafSettings {
            threads: 1,
            memory: None,
        },
    );
    assert!(matches!(result, Err(HostError::Io { .. })));
    assert_eq!(layout.whole(), before);
}

#[test]
fn support_reports_listed_controllers_and_child_creation_without_leaving_changes() {
    let layout = Layout::new();
    let before = layout.whole();
    let support = layout.cgroups().support().unwrap();
    assert_eq!(
        support.controllers,
        Controllers {
            cpu: true,
            memory: true,
            pids: true,
        }
    );
    assert!(support.can_create_child);
    assert!(support.enforceable());
    assert_eq!(layout.whole(), before);
}

#[test]
fn support_without_memory_and_pids_is_not_enforceable() {
    let layout = Layout::new();
    fs::write(layout.root().join("cgroup.controllers"), "cpuset cpu io\n").unwrap();
    let support = layout.cgroups().support().unwrap();
    assert_eq!(
        support.controllers,
        Controllers {
            cpu: true,
            memory: false,
            pids: false,
        }
    );
    assert!(!support.enforceable());
}

#[test]
fn support_without_a_controllers_file_lists_no_controller() {
    let layout = Layout::new();
    fs::remove_file(layout.root().join("cgroup.controllers")).unwrap();
    let support = layout.cgroups().support().unwrap();
    assert_eq!(support.controllers, Controllers::default());
}

#[test]
fn support_reports_when_a_child_cannot_be_created() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let layout = Layout::new();
    fs::set_permissions(layout.root(), fs::Permissions::from_mode(0o555)).unwrap();
    let support = layout.cgroups().support();
    fs::set_permissions(layout.root(), fs::Permissions::from_mode(0o755)).unwrap();
    let support = support.unwrap();
    assert!(!support.can_create_child);
    assert!(!support.enforceable());
}

#[test]
fn usage_reads_every_counter_without_writing() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let leaf = layout.root().join("jobs/u1");
    fs::create_dir(&leaf).unwrap();
    fs::write(leaf.join("memory.current"), "812000000\n").unwrap();
    fs::write(leaf.join("memory.peak"), "900000000\n").unwrap();
    fs::write(
        leaf.join("memory.stat"),
        "anon 700000000\nfile 10\nkernel 5\nshmem 1234\nanon_thp 0\n",
    )
    .unwrap();
    fs::write(
        leaf.join("memory.events"),
        "low 0\nhigh 0\nmax 7\noom 2\noom_kill 1\noom_group_kill 0\n",
    )
    .unwrap();
    fs::write(
        leaf.join("cpu.stat"),
        "usage_usec 61000000\nuser_usec 50000000\nsystem_usec 11000000\n",
    )
    .unwrap();
    let before = layout.whole();
    assert_eq!(
        cgroups.usage("u1").unwrap(),
        CgroupUsage {
            memory_current: 812_000_000,
            memory_peak: Some(900_000_000),
            anon: 700_000_000,
            shmem: 1234,
            events_max: 7,
            events_oom: 2,
            events_oom_kill: 1,
            cpu_usage_usec: 61_000_000,
        }
    );
    assert_eq!(layout.whole(), before);

    fs::remove_file(leaf.join("memory.peak")).unwrap();
    assert_eq!(cgroups.usage("u1").unwrap().memory_peak, None);
    fs::remove_file(leaf.join("cpu.stat")).unwrap();
    assert!(matches!(cgroups.usage("u1"), Err(HostError::Io { .. })));
}

#[test]
fn kill_writes_one_to_cgroup_kill_only() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    fs::create_dir(layout.root().join("jobs/k1")).unwrap();
    let before = layout.whole();
    cgroups.kill("k1").unwrap();
    assert_eq!(
        written(&before, &layout.whole()),
        map(&[("root/jobs/k1/cgroup.kill", "1")])
    );
}

#[test]
fn kill_of_a_missing_leaf_fails_and_writes_nothing() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let before = layout.whole();
    assert!(matches!(cgroups.kill("gone"), Err(HostError::Io { .. })));
    assert_eq!(layout.whole(), before);
}

#[test]
fn remove_deletes_the_leaf_and_a_missing_leaf_is_not_an_error() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    fs::create_dir(layout.root().join("jobs/r1")).unwrap();
    cgroups.remove("r1").unwrap();
    assert!(!layout.root().join("jobs/r1").exists());
    cgroups.remove("r1").unwrap();
}

const ESCAPING_NAMES: [&str; 7] = ["..", "../escape", "../../outside", "a/b", "/abs", "", "."];

#[test]
fn names_that_are_not_one_plain_component_are_refused_by_every_operation() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    let settings = LeafSettings {
        threads: 1,
        memory: Some(MemoryLimits {
            max_bytes: 1,
            swap_max_bytes: 0,
        }),
    };
    let before = layout.whole();
    for name in ESCAPING_NAMES {
        assert!(
            matches!(
                cgroups.create_leaf(name, &settings),
                Err(HostError::InvalidName(_))
            ),
            "create {name:?}"
        );
        assert!(
            matches!(cgroups.usage(name), Err(HostError::InvalidName(_))),
            "usage {name:?}"
        );
        assert!(
            matches!(cgroups.kill(name), Err(HostError::InvalidName(_))),
            "kill {name:?}"
        );
        assert!(
            matches!(cgroups.remove(name), Err(HostError::InvalidName(_))),
            "remove {name:?}"
        );
    }
    assert_eq!(layout.whole(), before);
}

#[test]
fn a_leaf_symlinked_outside_the_root_is_refused_by_every_operation() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    symlink(layout.outside(), layout.root().join("jobs/evil")).unwrap();
    let before = layout.whole();
    let settings = LeafSettings {
        threads: 1,
        memory: None,
    };
    assert!(matches!(
        cgroups.create_leaf("evil", &settings),
        Err(HostError::OutsideRoot(_))
    ));
    assert!(matches!(
        cgroups.usage("evil"),
        Err(HostError::OutsideRoot(_))
    ));
    assert!(matches!(
        cgroups.kill("evil"),
        Err(HostError::OutsideRoot(_))
    ));
    assert!(matches!(
        cgroups.remove("evil"),
        Err(HostError::OutsideRoot(_))
    ));
    assert_eq!(layout.whole(), before);
    assert!(layout.outside().is_dir());
}

#[test]
fn a_jobs_group_symlinked_outside_the_root_is_refused() {
    let layout = Layout::new();
    symlink(layout.outside(), layout.root().join("jobs")).unwrap();
    let cgroups = layout.cgroups();
    let before = layout.whole();
    assert!(matches!(cgroups.prepare(), Err(HostError::OutsideRoot(_))));
    let after_prepare = layout.whole();
    let outside_before: BTreeMap<_, _> = before
        .iter()
        .filter(|(path, _)| path.starts_with("outside"))
        .collect();
    let outside_after: BTreeMap<_, _> = after_prepare
        .iter()
        .filter(|(path, _)| path.starts_with("outside"))
        .collect();
    assert_eq!(outside_after, outside_before);

    let before = layout.whole();
    let settings = LeafSettings {
        threads: 1,
        memory: None,
    };
    assert!(matches!(
        cgroups.create_leaf("j1", &settings),
        Err(HostError::OutsideRoot(_))
    ));
    assert_eq!(layout.whole(), before);
}

#[test]
fn a_control_file_symlinked_outside_the_root_is_not_followed() {
    let layout = Layout::new();
    let cgroups = layout.prepared();
    fs::create_dir(layout.root().join("jobs/k2")).unwrap();
    symlink(
        layout.outside().join("victim"),
        layout.root().join("jobs/k2/cgroup.kill"),
    )
    .unwrap();
    assert!(matches!(cgroups.kill("k2"), Err(HostError::Io { .. })));
    assert_eq!(
        fs::read_to_string(layout.outside().join("victim")).unwrap(),
        "untouched"
    );
}
