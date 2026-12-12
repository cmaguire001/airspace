use std::os::unix::net::UnixStream;

use airspace_model::EnforcementMode;
use airspace_proto::{ConflictStatus, Enforcement as EnforcementDoc, EnforcementState};

use crate::Engine;
use crate::engine::millis;

const ADVISORY_JOBS: &str = "waiting for running advisory jobs to finish";

pub(crate) struct Enforcement {
    pub(crate) doc: EnforcementDoc,
    pub(crate) conflicts: Vec<ConflictStatus>,
    pub(crate) delegated: bool,
    pub(crate) next_check: u64,
}

impl Default for Enforcement {
    fn default() -> Self {
        Self {
            doc: EnforcementDoc {
                state: EnforcementState::Advisory,
                reason: String::new(),
            },
            conflicts: Vec::new(),
            delegated: false,
            next_check: 0,
        }
    }
}

impl Engine {
    pub(crate) fn recheck_enforcement(&mut self) {
        let advisory_jobs = self.jobs.values().any(|job| {
            job.running
                .as_ref()
                .is_some_and(|running| running.leaf.is_none())
        }) || self.hooks.iter().any(|hook| hook.running.leaf.is_none())
            || self
                .recovered_setups
                .values()
                .any(|running| running.leaf.is_none());
        if self.time.ms < self.enforcement.next_check
            && (advisory_jobs || self.enforcement.doc.reason != ADVISORY_JOBS)
        {
            return;
        }
        let config = &self.deps.config.enforcement;
        self.enforcement.next_check = self.time.ms.saturating_add(millis(config.recheck));
        self.enforcement.conflicts = config
            .conflicts
            .iter()
            .map(|conflict| {
                let path = conflict.socket.strip_prefix("$XDG_RUNTIME_DIR/");
                let active = match path {
                    Some(path) => {
                        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                            .map(std::path::PathBuf::from)
                            .or_else(|| {
                                std::fs::metadata("/proc/self").ok().map(|metadata| {
                                    use std::os::unix::fs::MetadataExt as _;
                                    std::path::PathBuf::from(format!(
                                        "/run/user/{}",
                                        metadata.uid()
                                    ))
                                })
                            });
                        runtime
                            .is_some_and(|runtime| UnixStream::connect(runtime.join(path)).is_ok())
                    }
                    None => UnixStream::connect(&conflict.socket).is_ok(),
                };
                ConflictStatus {
                    name: conflict.name.clone(),
                    active,
                }
            })
            .collect();
        let supported = self.deps.cgroups.as_ref().map(|groups| groups.support());
        self.enforcement.delegated = supported.as_ref().is_some_and(|support| {
            support
                .as_ref()
                .is_ok_and(airspace_host::CgroupSupport::enforceable)
        });
        let resolved = if self.deps.in_process {
            Err("in-process engine".into())
        } else if config.mode == EnforcementMode::Advisory {
            Err("configured advisory".into())
        } else if let Some(conflict) = self.enforcement.conflicts.iter().find(|entry| entry.active)
        {
            Err(format!("conflicting scheduler {} answers", conflict.name))
        } else {
            match supported {
                None => Err("no delegated cgroup subtree".into()),
                Some(Err(error)) => Err(error.to_string()),
                Some(Ok(support)) if !support.enforceable() => {
                    let missing = [
                        ("cpu", support.controllers.cpu),
                        ("memory", support.controllers.memory),
                        ("pids", support.controllers.pids),
                    ]
                    .into_iter()
                    .filter_map(|(name, present)| (!present).then_some(name))
                    .collect::<Vec<_>>();
                    if missing.is_empty() {
                        Err("cannot create a child cgroup".into())
                    } else {
                        Err(format!(
                            "missing cgroup controllers: {}",
                            missing.join(", ")
                        ))
                    }
                }
                Some(Ok(_)) if advisory_jobs => Err(ADVISORY_JOBS.into()),
                Some(Ok(_)) => self
                    .deps
                    .cgroups
                    .as_ref()
                    .expect("checked cgroup support")
                    .prepare()
                    .map_err(|error| error.to_string()),
            }
        };
        self.enforcement.doc = match resolved {
            Ok(()) => EnforcementDoc {
                state: EnforcementState::Cgroup,
                reason: "cpu, memory and pids delegated".into(),
            },
            Err(reason) => EnforcementDoc {
                state: EnforcementState::Advisory,
                reason,
            },
        };
    }
}
