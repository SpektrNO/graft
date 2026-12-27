//! Wait for `proot` while forwarding recorded signals to the guest.

use std::fs;
use std::io;
use std::process::{Child, ExitStatus};
use std::thread;
use std::time::Duration;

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
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let pending = sys::take_pending();
        if pending != 0 {
            let guests = guests_of(child.id());
            if guests.is_empty() {
                sys::requeue_pending(pending);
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
    let exe = |pid: u32| fs::read_link(format!("/proc/{pid}/exe")).ok();
    let Some(own) = exe(proot) else {
        return Vec::new();
    };
    children_of(proot)
        .into_iter()
        .filter(|&pid| exe(pid).is_some_and(|child| child != own))
        .collect()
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
    fn parent_pid_is_read_after_the_last_parenthesis() {
        assert_eq!(parent_pid(b"42 (a) b) c) S 7 42 42 0"), Some(7));
        assert_eq!(parent_pid(b"garbage"), None);
    }
}
