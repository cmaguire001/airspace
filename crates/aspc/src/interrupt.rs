use std::io;
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, getpgrp, kill_process_group, waitid};
use rustix::termios::{tcgetpgrp, tcsetpgrp};

static SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn remember(signal: i32) {
    let _ = SIGNAL.compare_exchange(0, signal, Ordering::Relaxed, Ordering::Relaxed);
}

#[allow(unsafe_code)]
pub fn install() -> io::Result<()> {
    // The handler runs asynchronously and touches only a lock-free atomic. Exec resets it in children.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = remember as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&raw mut action.sa_mask);
        for signal in [libc::SIGINT, libc::SIGTERM] {
            if libc::sigaction(signal, &raw const action, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

pub fn pending() -> Option<Signal> {
    match SIGNAL.load(Ordering::Relaxed) {
        libc::SIGINT => Some(Signal::INT),
        libc::SIGTERM => Some(Signal::TERM),
        _ => None,
    }
}

#[allow(unsafe_code)]
pub fn wait_direct(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    let input = io::stdin();
    let caller = getpgrp();
    let group = Pid::from_child(child);
    if tcgetpgrp(&input) != Ok(caller) || tcsetpgrp(&input, group).is_err() {
        return wait_group(child, grace);
    }
    // A terminal read before the handoff can leave the new group stopped by SIGTTIN.
    let _ = kill_process_group(group, Signal::CONT);
    let status = wait_group(child, grace);
    // Reclaiming a terminal from the background would stop this single-threaded client.
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
    }
    let _ = tcsetpgrp(&input, caller);
    status
}

fn exited(child: &Child) -> bool {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    matches!(
        waitid(WaitId::Pid(Pid::from_child(child)), options),
        Ok(Some(_))
    )
}

fn wait_group(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    loop {
        if let Some(signal) = pending() {
            // Keep the leader unreaped until the final signal so its group id cannot be reused.
            let group = Pid::from_child(child);
            for sig in [signal, Signal::KILL] {
                match kill_process_group(group, sig) {
                    Ok(()) => {}
                    Err(rustix::io::Errno::SRCH) => break,
                    Err(error) => return Err(error.into()),
                }
                let started = Instant::now();
                while sig != Signal::KILL && !exited(child) && started.elapsed() < grace {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            return child.wait();
        }
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
