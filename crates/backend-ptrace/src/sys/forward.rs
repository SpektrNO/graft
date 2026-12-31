//! Catch ordinary signals in the tracer so they can be injected into the guest.

use std::io;
use std::sync::atomic::{AtomicU32, Ordering};

/// Signals forwarded to the guest, matching `backend-proot`.
pub(crate) const FORWARDED: [i32; 6] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGUSR1,
    libc::SIGUSR2,
    libc::SIGTERM,
];

static PENDING: AtomicU32 = AtomicU32::new(0);

extern "C" fn record(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    // SAFETY: with SA_SIGINFO the kernel passes a valid siginfo_t.
    let si_code = unsafe { (*info).si_code };
    if si_code != libc::SI_KERNEL {
        PENDING.fetch_or(1 << signal, Ordering::SeqCst);
    }
}

/// Installed handlers. Dropping the guard restores the previous dispositions.
pub(crate) struct SignalGuard {
    saved: Vec<(libc::c_int, libc::sigaction)>,
}

impl SignalGuard {
    pub(crate) fn install() -> io::Result<Self> {
        PENDING.store(0, Ordering::SeqCst);
        let mut guard = Self {
            saved: Vec::with_capacity(FORWARDED.len()),
        };
        for &signal in &FORWARDED {
            guard.add(signal)?;
        }
        Ok(guard)
    }

    fn add(&mut self, signal: i32) -> io::Result<()> {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = record as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_SIGINFO;
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::sigaction(signal, &action, &mut previous) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        self.saved.push((signal, previous));
        Ok(())
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        for (signal, previous) in self.saved.drain(..) {
            unsafe {
                libc::sigaction(signal, &previous, std::ptr::null_mut());
            }
        }
    }
}

/// Take the set of caught forwarded signals.
pub(crate) fn take_pending() -> u32 {
    PENDING.swap(0, Ordering::SeqCst)
}

/// Inject `signal` into `tid`.
pub(crate) fn inject(tid: i32, signal: i32) -> io::Result<()> {
    let rc = unsafe { libc::kill(tid, signal) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
