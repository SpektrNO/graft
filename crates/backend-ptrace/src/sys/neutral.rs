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

pub(crate) fn set_options(pid: i32, options: u32) -> io::Result<()> {
    // SAFETY: PTRACE_SETOPTIONS takes an integer option mask.
    unsafe { ptrace(PTRACE_SETOPTIONS, pid, 0, options as usize) }.map(drop)
}

/// Resume a stopped tracee until its next syscall stop.
pub(crate) fn resume_syscall(pid: i32, signal: i32) -> io::Result<()> {
    // SAFETY: PTRACE_SYSCALL takes an integer signal number.
    unsafe { ptrace(PTRACE_SYSCALL, pid, 0, signal as usize) }.map(drop)
}

pub(crate) fn siginfo(pid: i32) -> io::Result<SigInfo> {
    let mut raw = RawSiginfo([0; 128]);
    // SAFETY: `raw` is a writable, aligned 128-byte siginfo_t buffer.
    unsafe { ptrace(PTRACE_GETSIGINFO, pid, 0, ptr::addr_of_mut!(raw) as usize)? };
    Ok(raw.decode())
}

/// Read one word of tracee memory with the raw ptrace syscall, so a word of
/// all ones is not mistaken for an error.
pub(crate) fn peek_word(pid: i32, addr: u64) -> io::Result<u64> {
    let mut word = 0u64;
    // SAFETY: the raw PTRACE_PEEKDATA stores one word through `data`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_ptrace,
            PTRACE_PEEKDATA as libc::c_long,
            pid as libc::c_long,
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

pub(crate) fn poke_word(pid: i32, addr: u64, word: u64) -> io::Result<()> {
    // SAFETY: PTRACE_POKEDATA takes the word itself as `data`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_ptrace,
            PTRACE_POKEDATA as libc::c_long,
            pid as libc::c_long,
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

pub(crate) fn process_vm_readv(pid: i32, addr: u64, buf: &mut [u8]) -> io::Result<usize> {
    let local = iovec(buf.as_mut_ptr().cast(), buf.len());
    let remote = iovec(addr as usize as *mut c_void, buf.len());
    // SAFETY: `local` covers `buf`; the kernel validates `remote`.
    let result = unsafe { libc::process_vm_readv(pid, &local, 1, &remote, 1, 0) };
    transferred(result as isize)
}

pub(crate) fn process_vm_writev(pid: i32, addr: u64, buf: &[u8]) -> io::Result<usize> {
    let local = iovec(buf.as_ptr() as *mut c_void, buf.len());
    let remote = iovec(addr as usize as *mut c_void, buf.len());
    // SAFETY: `local` covers `buf`, which the kernel only reads; the kernel
    // validates `remote`.
    let result = unsafe { libc::process_vm_writev(pid, &local, 1, &remote, 1, 0) };
    transferred(result as isize)
}

/// Wait for `pid` until `deadline`, sleeping between polls.
pub(crate) fn wait_until(pid: i32, deadline: Instant) -> io::Result<WaitStatus> {
    let mut pause = Duration::from_micros(20);
    loop {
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
            return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
        }
        std::thread::sleep(pause.min(deadline - now));
        pause = (pause * 2).min(Duration::from_millis(5));
    }
}

/// Send `SIGKILL` to `pid` and reap it.
pub(crate) fn kill_and_reap(pid: i32) -> io::Result<()> {
    // SAFETY: plain signal delivery to a child this process owns.
    if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
        return Err(io::Error::last_os_error());
    }
    loop {
        let mut status = 0;
        // SAFETY: `status` is a valid out pointer.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::__WALL) };
        if result == pid {
            match WaitStatus::decode(status) {
                WaitStatus::Stopped(_) => continue,
                _ => return Ok(()),
            }
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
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
