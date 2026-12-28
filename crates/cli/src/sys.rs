//! The only unsafe code in the `graft` binary: sessions, locks, signals, and
//! descriptor redirection.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

pub(crate) const SIGTERM: i32 = libc::SIGTERM;
pub(crate) const SIGKILL: i32 = libc::SIGKILL;

/// Make this process the leader of a new session.
pub(crate) fn setsid() -> io::Result<()> {
    // SAFETY: setsid has no memory-safety preconditions.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Lock {
    Shared,
    Exclusive,
}

/// Take a `flock` on `file`. With `wait` false, returns `Ok(false)` when
/// another open file description holds a conflicting lock.
pub(crate) fn flock(file: &File, lock: Lock, wait: bool) -> io::Result<bool> {
    let mut operation = match lock {
        Lock::Shared => libc::LOCK_SH,
        Lock::Exclusive => libc::LOCK_EX,
    };
    if !wait {
        operation |= libc::LOCK_NB;
    }
    loop {
        // SAFETY: `file` is an open descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), operation) } == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => {}
            io::ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(err),
        }
    }
}

fn target(pid: u32) -> io::Result<libc::pid_t> {
    match libc::pid_t::try_from(pid) {
        Ok(pid) if pid > 1 => Ok(pid),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid process id {pid}"),
        )),
    }
}

pub(crate) fn kill(pid: u32, signal: i32) -> io::Result<()> {
    let pid = target(pid)?;
    // SAFETY: kill has no memory-safety preconditions.
    if unsafe { libc::kill(pid, signal) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Send `signal` to every process in the group led by `leader`.
pub(crate) fn kill_group(leader: u32, signal: i32) -> io::Result<()> {
    let leader = target(leader)?;
    // SAFETY: kill has no memory-safety preconditions.
    if unsafe { libc::kill(-leader, signal) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Point stdin, stdout, and stderr at `file`.
pub(crate) fn redirect_stdio(file: &File) -> io::Result<()> {
    for fd in 0..=2 {
        // SAFETY: both descriptors are valid; 0 to 2 are the standard streams.
        if unsafe { libc::dup2(file.as_raw_fd(), fd) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
