use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
use airspace_model::CpuList;
use rustix::fs::{Mode, OFlags};
use rustix::process::Pid;
#[cfg(target_os = "linux")]
use rustix::thread::CpuSet;

use crate::LinuxHost;
use crate::traits::{
    ExitRecord, HostError, HostProbe, JobStdio, PortProbe, Signal, SpawnRequest, Spawned, Spawner,
};

impl Spawner for LinuxHost {
    fn spawn(&self, request: SpawnRequest) -> Result<Spawned, HostError> {
        self.reap();
        let SpawnRequest {
            command,
            cwd,
            env,
            stdio,
            exit_file,
            affinity,
            cgroup_procs,
        } = request;
        #[cfg(target_os = "linux")]
        let cpu_set = affinity.as_ref().map(cpu_set_for).transpose()?;
        #[cfg(not(target_os = "linux"))]
        let _ = affinity;
        let procs = cgroup_procs
            .as_deref()
            .map(|path| {
                let flags = OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                rustix::fs::open(path, flags, Mode::empty())
                    .map_err(|err| HostError::io(path, err.into()))
            })
            .transpose()?;
        let (stdin, stdout, stderr) = job_stdio(stdio)?;

        let mut command_line = Command::new(&self.shim.program);
        command_line
            .args(&self.shim.args)
            .arg(&exit_file)
            .arg(&command)
            .current_dir(&cwd)
            .env_clear()
            .envs(&env)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr);
        place_in_session(
            &mut command_line,
            #[cfg(target_os = "linux")]
            cpu_set,
            procs,
        );
        let child = command_line
            .spawn()
            .map_err(|err| HostError::io(&self.shim.program, err))?;
        let pid = child.id();
        self.children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(child);
        let start_token = self.start_token(pid)?.ok_or_else(|| {
            HostError::InvalidRequest(format!("shim {pid} vanished before it could be identified"))
        })?;
        Ok(Spawned { pid, start_token })
    }

    fn signal_session(&self, sid: u32, signal: Signal) -> Result<usize, HostError> {
        if sid == 0 {
            return Err(HostError::InvalidRequest("session id 0".into()));
        }
        let groups: BTreeSet<u32> = self
            .procfs
            .session_members(sid)?
            .into_iter()
            .map(|(_, stat)| stat.pgrp)
            .filter(|&pgrp| pgrp != sid && pgrp != 0)
            .collect();
        let mut signalled = 0;
        for pgrp in groups {
            let Some(pid) = i32::try_from(pgrp).ok().and_then(Pid::from_raw) else {
                continue;
            };
            match rustix::process::kill_process_group(pid, signal) {
                Ok(()) => signalled += 1,
                Err(rustix::io::Errno::SRCH) => {}
                Err(err) => {
                    return Err(HostError::InvalidRequest(format!(
                        "signal process group {pgrp}: {err}"
                    )));
                }
            }
        }
        Ok(signalled)
    }

    fn read_exit(&self, exit_file: &Path) -> Result<Option<ExitRecord>, HostError> {
        self.reap();
        match fs::read(exit_file) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|err| HostError::parse(exit_file, err.to_string())),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(HostError::io(exit_file, err)),
        }
    }
}

impl PortProbe for LinuxHost {
    fn is_free(&self, port: u16) -> bool {
        port != 0 && TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
    }
}

#[cfg(target_os = "linux")]
fn cpu_set_for(list: &CpuList) -> Result<CpuSet, HostError> {
    let mut set = CpuSet::new();
    let mut any = false;
    for cpu in list.iter() {
        let index = usize::try_from(cpu).unwrap_or(usize::MAX);
        if index >= CpuSet::MAX_CPU {
            return Err(HostError::InvalidRequest(format!(
                "CPU {cpu} is beyond the affinity mask"
            )));
        }
        set.set(index);
        any = true;
    }
    if any {
        Ok(set)
    } else {
        Err(HostError::InvalidRequest("empty CPU affinity".into()))
    }
}

fn job_stdio(stdio: JobStdio) -> Result<(Stdio, Stdio, Stdio), HostError> {
    match stdio {
        JobStdio::Log(path) => {
            let log = OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&path)
                .map_err(|err| HostError::io(&path, err))?;
            let second = log.try_clone().map_err(|err| HostError::io(&path, err))?;
            Ok((Stdio::null(), Stdio::from(log), Stdio::from(second)))
        }
        JobStdio::Handed {
            stdin,
            stdout,
            stderr,
        } => Ok((stdin.into(), stdout.into(), stderr.into())),
    }
}

#[allow(unsafe_code)]
fn place_in_session(
    command: &mut Command,
    #[cfg(target_os = "linux")] cpu_set: Option<CpuSet>,
    procs: Option<OwnedFd>,
) {
    // SAFETY: the closure runs in the forked child before exec, where only async-signal-safe
    // work is allowed: it makes raw system calls on values built before the fork and never
    // allocates (errno converts to io::Error without allocation).
    unsafe {
        command.pre_exec(move || {
            if let Some(fd) = &procs {
                rustix::io::write(fd, b"0")?;
            }
            rustix::process::setsid()?;
            #[cfg(target_os = "linux")]
            if let Some(set) = &cpu_set {
                rustix::thread::sched_setaffinity(None, set)?;
            }
            Ok(())
        });
    }
}
