//! Architecture-neutral wrappers for ptrace, waiting, memory, and host facts.

use std::ffi::{c_void, CStr};
use std::io;
use std::mem;
use std::ptr;
use std::time::{Duration, Instant};

use super::uapi::*;

/// Issue a ptrace request whose result is a status or a count.
///
/// # Safety
/// `addr` and `data` must be valid for `request`.
pub(super) unsafe fn ptrace(request: u32, pid: i32, addr: usize, data: usize) -> io::Result<i64> {
    // SAFETY: the caller guarantees `addr` and `data` for this request.
    let result = unsafe {
        libc::ptrace(
            request as _,
            pid as libc::pid_t,
            addr as *mut c_void,
            data as *mut c_void,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result as i64)
    }
}

/// A live child process whose memory the tracer may access.
///
/// Only the owner of a forked child creates one, and it borrows that owner,
/// so a write cannot target the tracer's own address space or a reaped pid.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RemotePid<'a>(i32, std::marker::PhantomData<&'a ()>);

impl RemotePid<'_> {
    /// # Safety
    /// `pid` must be an unreaped child of this process for the whole
    /// lifetime `'a`.
    pub(super) unsafe fn new(pid: i32) -> Self {
        RemotePid(pid, std::marker::PhantomData)
    }
}

pub(crate) fn set_options(pid: i32, options: u32) -> io::Result<()> {
    // SAFETY: PTRACE_SETOPTIONS takes an integer option mask.
    unsafe { ptrace(PTRACE_SETOPTIONS, pid, 0, options as usize) }.map(drop)
}

/// Resume a stopped tracee until its next syscall stop.
pub(crate) fn resume_syscall(pid: i32, signal: i32) -> io::Result<()> {
    // SAFETY: PTRACE_SYSCALL takes an integer signal number.
    unsafe { ptrace(PTRACE_SYSCALL, pid, 0, signal as usize) }.map(drop)
}

/// New TID reported by `PTRACE_EVENT_CLONE`, `FORK`, or `VFORK`.
pub(crate) fn geteventmsg(pid: i32) -> io::Result<u64> {
    let mut msg = 0u64;
    // SAFETY: PTRACE_GETEVENTMSG writes one unsigned long through `data`.
    unsafe { ptrace(PTRACE_GETEVENTMSG, pid, 0, ptr::addr_of_mut!(msg) as usize)? };
    Ok(msg)
}

pub(crate) fn siginfo(pid: i32) -> io::Result<SigInfo> {
    let mut raw = RawSiginfo([0; 128]);
    // SAFETY: `raw` is a writable, aligned 128-byte siginfo_t buffer.
    unsafe { ptrace(PTRACE_GETSIGINFO, pid, 0, ptr::addr_of_mut!(raw) as usize)? };
    Ok(raw.decode())
}

/// Read one word of tracee memory with the raw ptrace syscall, so a word of
/// all ones is not mistaken for an error.
pub(crate) fn peek_word(pid: RemotePid<'_>, addr: u64) -> io::Result<u64> {
    let mut word = 0u64;
    // SAFETY: the raw PTRACE_PEEKDATA stores one word through `data`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_ptrace,
            PTRACE_PEEKDATA as libc::c_long,
            pid.0 as libc::c_long,
            addr as libc::c_long,
            ptr::addr_of_mut!(word) as libc::c_long,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(word)
    }
}

pub(crate) fn poke_word(pid: RemotePid<'_>, addr: u64, word: u64) -> io::Result<()> {
    // SAFETY: PTRACE_POKEDATA takes the word itself as `data`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_ptrace,
            PTRACE_POKEDATA as libc::c_long,
            pid.0 as libc::c_long,
            addr as libc::c_long,
            word as libc::c_long,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn iovec(base: *mut c_void, len: usize) -> libc::iovec {
    libc::iovec {
        iov_base: base,
        iov_len: len,
    }
}

fn transferred(result: isize) -> io::Result<usize> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result as usize)
    }
}

pub(crate) fn process_vm_readv(pid: RemotePid<'_>, addr: u64, buf: &mut [u8]) -> io::Result<usize> {
    let local = iovec(buf.as_mut_ptr().cast(), buf.len());
    let remote = iovec(addr as usize as *mut c_void, buf.len());
    // SAFETY: `local` covers `buf`; the kernel validates `remote`.
    let result = unsafe { libc::process_vm_readv(pid.0, &local, 1, &remote, 1, 0) };
    transferred(result as isize)
}

pub(crate) fn process_vm_writev(pid: RemotePid<'_>, addr: u64, buf: &[u8]) -> io::Result<usize> {
    let local = iovec(buf.as_ptr() as *mut c_void, buf.len());
    let remote = iovec(addr as usize as *mut c_void, buf.len());
    // SAFETY: `local` covers `buf`, which the kernel only reads; the kernel
    // validates `remote`.
    let result = unsafe { libc::process_vm_writev(pid.0, &local, 1, &remote, 1, 0) };
    transferred(result as isize)
}

/// Wait for `pid` until `deadline`, sleeping between polls.
pub(crate) fn wait_until(pid: i32, deadline: Instant) -> io::Result<WaitStatus> {
    let mut pause = Duration::from_micros(20);
    loop {
        if Instant::now() >= deadline {
            return Err(timed_out());
        }
        let mut status = 0;
        // SAFETY: `status` is a valid out pointer.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::__WALL | libc::WNOHANG) };
        if result == pid {
            return Ok(WaitStatus::decode(status));
        }
        if result < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(timed_out());
        }
        std::thread::sleep(pause.min(deadline - now));
        pause = (pause * 2).min(Duration::from_millis(5));
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "timeout")
}

/// How long cleanup waits for a killed child to exit.
const REAP_LIMIT: Duration = Duration::from_secs(2);

/// Send `SIGKILL` to `pid` and to its process group.
pub(crate) fn kill_tree(pid: i32) {
    // SAFETY: SIGKILL of a child this tracer owns, and of that child's group.
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(other) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            if other == pid {
                continue;
            }
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{other}/stat")) {
                if stat_ppid(&stat) == Some(pid) {
                    // SAFETY: SIGKILL of a child of the traced guest.
                    unsafe {
                        libc::kill(other, libc::SIGKILL);
                    }
                }
            }
        }
    }
}

fn stat_ppid(stat: &str) -> Option<i32> {
    let rest = stat.rsplit_once(')')?.1;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Count threads of `pid` plus other processes whose parent is `pid`.
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) fn descendant_count(pid: i32) -> usize {
    let tasks = std::fs::read_dir(format!("/proc/{pid}/task"))
        .map(|entries| entries.count())
        .unwrap_or(1);
    let mut children = 0usize;
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(other) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            if other == pid {
                continue;
            }
            if let Ok(stat) = std::fs::read_to_string(format!("/proc/{other}/stat")) {
                if stat_ppid(&stat) == Some(pid) {
                    children += 1;
                }
            }
        }
    }
    tasks + children
}

/// Send `SIGKILL` to `pid` and reap it, waiting at most [`REAP_LIMIT`].
pub(crate) fn kill_and_reap(pid: i32) -> io::Result<()> {
    // SAFETY: plain signal delivery to a child this process owns.
    if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let deadline = Instant::now() + REAP_LIMIT;
    while let WaitStatus::Stopped(_) = wait_until(pid, deadline)? {}
    Ok(())
}

pub(crate) fn kernel_release() -> io::Result<String> {
    // SAFETY: an all-zero utsname is valid and is filled by uname.
    let mut name: libc::utsname = unsafe { mem::zeroed() };
    // SAFETY: `name` is a valid out pointer.
    if unsafe { libc::uname(&mut name) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: uname NUL-terminates each field.
    let release = unsafe { CStr::from_ptr(name.release.as_ptr()) };
    Ok(release.to_string_lossy().into_owned())
}

pub(crate) fn page_size() -> io::Result<usize> {
    // SAFETY: sysconf has no pointer arguments.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size <= 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(size as usize)
    }
}

/// The soft `RLIMIT_NOFILE`, capped at `i32::MAX`.
pub(super) fn fd_limit() -> io::Result<i32> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid out pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(i32::try_from(limit.rlim_cur).unwrap_or(i32::MAX))
}

/// Whether `fd` is currently closed in this process.
pub(super) fn fd_unused(fd: i32) -> io::Result<bool> {
    // SAFETY: F_GETFD takes no pointer argument.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0 {
        return Ok(false);
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EBADF) {
        Ok(true)
    } else {
        Err(err)
    }
}

#[cfg(test)]
pub(crate) fn child_is_gone(pid: i32) -> bool {
    let mut status = 0;
    // SAFETY: `status` is a valid out pointer.
    let result = unsafe { libc::waitpid(pid, &mut status, libc::__WALL | libc::WNOHANG) };
    result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD)
}
