//! The only unsafe code in `backend-proot`: signal handler installation and `kill`.

use std::io;
use std::mem;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::signals::{should_forward, FORWARDED};

static PENDING: AtomicU32 = AtomicU32::new(0);

extern "C" fn record(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    // SAFETY: with SA_SIGINFO the kernel passes a valid siginfo_t.
    let si_code = unsafe { (*info).si_code };
    if should_forward(si_code) {
        PENDING.fetch_or(1 << signal, Ordering::SeqCst);
    }
}

/// Installed forwarding handlers. Dropping the guard restores the previous dispositions.
pub(crate) struct SignalGuard {
    saved: Vec<(libc::c_int, libc::sigaction)>,
}

impl SignalGuard {
    pub(crate) fn install() -> io::Result<Self> {
        PENDING.store(0, Ordering::SeqCst);
        let mut guard = Self {
            saved: Vec::with_capacity(FORWARDED.len()),
        };
        for signal in FORWARDED {
            // SAFETY: an all-zero sigaction is a valid value to be filled in.
            let mut previous: libc::sigaction = unsafe { mem::zeroed() };
            // SAFETY: a null new action only reads the current one into `previous`.
            if unsafe { libc::sigaction(signal, ptr::null(), &mut previous) } != 0 {
                return Err(io::Error::last_os_error());
            }
            if previous.sa_sigaction == libc::SIG_IGN {
                continue;
            }

            // SAFETY: an all-zero sigaction is a valid value to be filled in.
            let mut action: libc::sigaction = unsafe { mem::zeroed() };
            action.sa_sigaction = record as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            // SAFETY: `sa_mask` is a valid sigset_t and `record` has the SA_SIGINFO signature.
            let result = unsafe {
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, ptr::null_mut())
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
            guard.saved.push((signal, previous));
        }
        Ok(guard)
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for (signal, previous) in &self.saved {
            // SAFETY: `previous` came from sigaction for this same signal.
            unsafe { libc::sigaction(*signal, previous, ptr::null_mut()) };
        }
        PENDING.store(0, Ordering::SeqCst);
    }
}

pub(crate) fn take_pending() -> u32 {
    PENDING.swap(0, Ordering::SeqCst)
}

pub(crate) fn requeue_pending(bits: u32) {
    PENDING.fetch_or(bits, Ordering::SeqCst);
}

/// Send `signal` to one process. Failures such as an exited process are ignored.
pub(crate) fn send_signal(pid: u32, signal: i32) {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pid > 0 {
        // SAFETY: kill has no memory-safety preconditions.
        unsafe { libc::kill(pid, signal) };
    }
}
