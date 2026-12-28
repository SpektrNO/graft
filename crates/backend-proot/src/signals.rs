//! Wait for `proot` while forwarding recorded signals to the guest.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use crate::capture::{StopHandle, SupervisorSignals};
use crate::sys;

/// Signals forwarded to the guest, in ascending order.
pub(crate) const FORWARDED: [i32; 6] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGUSR1,
    libc::SIGUSR2,
    libc::SIGTERM,
];

const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Kernel-generated signals such as terminal Ctrl-C already reach the guest.
pub(crate) fn should_forward(si_code: i32) -> bool {
    si_code != libc::SI_KERNEL
}

pub(crate) fn wait_forwarding(child: &mut Child) -> io::Result<ExitStatus> {
    wait_with(child, None)
}

/// Wait for a captured `proot`, delivering only the stop handle's `SIGTERM`.
pub(crate) fn wait_captured(child: &mut Child, stop: &StopHandle) -> io::Result<ExitStatus> {
    wait_with(child, Some((&|| u32::from(stop.requests()), stop.grace())))
}

/// Wait for a detached `proot`, turning each counted signal into a stop request.
pub(crate) fn wait_detached(
    child: &mut Child,
    signals: &SupervisorSignals,
    grace: Duration,
) -> io::Result<ExitStatus> {
    wait_with(child, Some((&|| signals.requests(), grace)))
}

/// Stop requests counted so far and the grace period before a kill.
type Stop<'a> = (&'a dyn Fn() -> u32, Duration);

fn wait_with(child: &mut Child, stop: Option<Stop<'_>>) -> io::Result<ExitStatus> {
    let mut stopping: Option<Instant> = None;
    let mut held = 0;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let pending = match stop {
            None => sys::take_pending(),
            Some((count, grace)) => {
                let requests = count();
                if requests > 0 && stopping.is_none() {
                    stopping = Some(Instant::now());
                    held = 1 << libc::SIGTERM;
                }
                if let Some(since) = stopping {
                    if requests > 1 || since.elapsed() >= grace {
                        sys::kill_group(child.id());
                        let _ = child.kill();
                        return child.wait();
                    }
                }
                std::mem::take(&mut held)
            }
        };
        if pending != 0 {
            let guests = guests_of(child.id());
            if guests.is_empty() {
                if stop.is_some() {
                    held = pending;
                } else {
                    sys::requeue_pending(pending);
                }
            } else {
                for signal in FORWARDED {
                    if pending & (1 << signal) != 0 {
                        for &guest in &guests {
                            sys::send_signal(guest, signal);
                        }
                    }
                }
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Children of `proot` that have executed another program. `proot`'s startup
/// probes, and the guest before its `execvp`, still run `proot`'s executable.
fn guests_of(proot: u32) -> Vec<u32> {
    let exe = |pid: u32| executable(&Path::new("/proc").join(pid.to_string()));
    let Some(own) = exe(proot) else {
        return Vec::new();
    };
    children_of(proot)
        .into_iter()
        .filter(|&pid| exe(pid).is_some_and(|child| child != own))
        .collect()
}

/// The executable of the process described by `proc_dir`. After the main
/// thread exits, only the remaining threads still expose it.
fn executable(proc_dir: &Path) -> Option<PathBuf> {
    if let Ok(exe) = fs::read_link(proc_dir.join("exe")) {
        return Some(exe);
    }
    fs::read_dir(proc_dir.join("task"))
        .ok()?
        .flatten()
        .find_map(|task| fs::read_link(task.path().join("exe")).ok())
}

fn children_of(parent: u32) -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = fs::read(entry.path().join("stat")).ok()?;
            (parent_pid(&stat)? == parent).then_some(pid)
        })
        .collect()
}

/// Parse the ppid field of `/proc/<pid>/stat`: `pid (comm) state ppid ...`.
fn parent_pid(stat: &[u8]) -> Option<u32> {
    let close = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[close + 1..]).ok()?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_signals_are_not_forwarded() {
        assert!(!should_forward(libc::SI_KERNEL));
        assert!(should_forward(libc::SI_USER));
        assert!(should_forward(libc::SI_TKILL));
    }

    #[test]
    fn executable_falls_back_to_a_live_thread() {
        let f = crate::test_support::Fixture::new();
        let proc_dir = f.base.join("proc");
        fs::create_dir_all(proc_dir.join("task/10")).unwrap();
        fs::create_dir_all(proc_dir.join("task/11")).unwrap();
        assert_eq!(executable(&proc_dir), None);

        std::os::unix::fs::symlink("/guest", proc_dir.join("task/11/exe")).unwrap();
        assert_eq!(executable(&proc_dir), Some(PathBuf::from("/guest")));

        std::os::unix::fs::symlink("/main", proc_dir.join("exe")).unwrap();
        assert_eq!(executable(&proc_dir), Some(PathBuf::from("/main")));
    }

    #[test]
    fn parent_pid_is_read_after_the_last_parenthesis() {
        assert_eq!(parent_pid(b"42 (a) b) c) S 7 42 42 0"), Some(7));
        assert_eq!(parent_pid(b"garbage"), None);
    }
}
