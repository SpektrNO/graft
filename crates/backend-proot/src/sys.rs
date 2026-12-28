//! The only unsafe code in `backend-proot`: signal handler installation and `kill`.

use std::io;
use std::mem;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::time::Duration;

use crate::signals::{should_forward, FORWARDED};

static PENDING: AtomicU32 = AtomicU32::new(0);
static SHUTDOWN: AtomicI32 = AtomicI32::new(0);
static STOP_REQUESTS: AtomicU32 = AtomicU32::new(0);

extern "C" fn record(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    // SAFETY: with SA_SIGINFO the kernel passes a valid siginfo_t.
    let si_code = unsafe { (*info).si_code };
    if should_forward(si_code) {
        PENDING.fetch_or(1 << signal, Ordering::SeqCst);
    }
}

extern "C" fn record_shutdown(signal: libc::c_int, _: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let _ = SHUTDOWN.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
}

extern "C" fn count_stop(_: libc::c_int, _: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let _ = STOP_REQUESTS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
        Some(n.saturating_add(1))
    });
}

extern "C" fn discard(_: libc::c_int, _: *mut libc::siginfo_t, _: *mut libc::c_void) {}

/// Installed handlers. Dropping the guard restores the previous dispositions.
pub(crate) struct SignalGuard {
    saved: Vec<(libc::c_int, libc::sigaction)>,
}

impl SignalGuard {
    pub(crate) fn install() -> io::Result<Self> {
        PENDING.store(0, Ordering::SeqCst);
        Self::install_for(&FORWARDED, record as *const () as libc::sighandler_t)
    }

    /// Record `signals`. An inherited `SIG_IGN` for `SIGHUP` is replaced,
    /// because Android's zygote ignores `SIGHUP` and Termux passes that on.
    pub(crate) fn install_shutdown(signals: &[i32]) -> io::Result<Self> {
        SHUTDOWN.store(0, Ordering::SeqCst);
        let mut guard = Self {
            saved: Vec::with_capacity(signals.len()),
        };
        for &signal in signals {
            guard.add(
                &[signal],
                record_shutdown as *const () as libc::sighandler_t,
                signal == libc::SIGHUP,
            )?;
        }
        Ok(guard)
    }

    /// Count `stop` signals and discard `ignored` ones, replacing even `SIG_IGN`.
    pub(crate) fn install_supervisor(stop: &[i32], ignored: &[i32]) -> io::Result<Self> {
        STOP_REQUESTS.store(0, Ordering::SeqCst);
        let mut guard = Self {
            saved: Vec::with_capacity(stop.len() + ignored.len()),
        };
        guard.add(stop, count_stop as *const () as libc::sighandler_t, true)?;
        guard.add(ignored, discard as *const () as libc::sighandler_t, true)?;
        Ok(guard)
    }

    fn install_for(signals: &[i32], handler: libc::sighandler_t) -> io::Result<Self> {
        let mut guard = Self {
            saved: Vec::with_capacity(signals.len()),
        };
        guard.add(signals, handler, false)?;
        Ok(guard)
    }

    fn add(
        &mut self,
        signals: &[i32],
        handler: libc::sighandler_t,
        replace_ignored: bool,
    ) -> io::Result<()> {
        for &signal in signals {
            // SAFETY: an all-zero sigaction is a valid value to be filled in.
            let mut previous: libc::sigaction = unsafe { mem::zeroed() };
            // SAFETY: a null new action only reads the current one into `previous`.
            if unsafe { libc::sigaction(signal, ptr::null(), &mut previous) } != 0 {
                return Err(io::Error::last_os_error());
            }
            if previous.sa_sigaction == libc::SIG_IGN && !replace_ignored {
                continue;
            }

            // SAFETY: an all-zero sigaction is a valid value to be filled in.
            let mut action: libc::sigaction = unsafe { mem::zeroed() };
            action.sa_sigaction = handler;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            // SAFETY: `sa_mask` is a valid sigset_t and `handler` has the SA_SIGINFO signature.
            let result = unsafe {
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, ptr::null_mut())
            };
            if result != 0 {
                return Err(io::Error::last_os_error());
            }
            self.saved.push((signal, previous));
        }
        Ok(())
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

pub(crate) fn shutdown_signal() -> Option<i32> {
    match SHUTDOWN.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

pub(crate) fn stop_requests() -> u32 {
    STOP_REQUESTS.load(Ordering::SeqCst)
}

/// Have the child of `command` receive `SIGKILL` when the thread that spawns
/// it dies. The child fails to start if this process died before that was set.
pub(crate) fn kill_with_parent(command: &mut Command) {
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the closure runs between fork and exec and calls only prctl and
    // getppid, which are async-signal-safe. `from_raw_os_error` does not allocate.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// Wait up to `timeout` until `fd` is readable or closed.
pub(crate) fn readable(fd: BorrowedFd<'_>, timeout: Duration) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = libc::c_int::try_from(timeout.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: `poll` is one valid pollfd for the duration of the call.
    match unsafe { libc::poll(&mut poll, 1, millis) } {
        0 => Ok(false),
        n if n > 0 => Ok(true),
        _ => {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(err)
            }
        }
    }
}

/// Kill every process in the group led by `leader`.
pub(crate) fn kill_group(leader: u32) {
    let Ok(leader) = libc::pid_t::try_from(leader) else {
        return;
    };
    if leader > 0 {
        // SAFETY: kill has no memory-safety preconditions.
        unsafe { libc::kill(-leader, libc::SIGKILL) };
    }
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
