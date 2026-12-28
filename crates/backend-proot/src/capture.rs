//! Captured execution: piped output, a stop handle, and shutdown signals.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::sys;

/// How long a guest may take to exit after `SIGTERM` before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long readers keep draining after `proot` has exited.
const DRAIN_GRACE: Duration = Duration::from_secs(1);
const READ_POLL: Duration = Duration::from_millis(50);

/// Which guest output stream a chunk of bytes came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// Asks a captured run to stop. Clones share the same request.
///
/// The first call sends `SIGTERM` to the guest. A second call, or the grace
/// period running out, kills `proot`.
#[derive(Debug, Clone)]
pub struct StopHandle {
    requests: Arc<AtomicU8>,
    grace: Duration,
}

impl Default for StopHandle {
    fn default() -> Self {
        Self::with_grace(STOP_GRACE)
    }
}

impl StopHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// A handle that kills the guest `grace` after the first stop request.
    pub fn with_grace(grace: Duration) -> Self {
        Self {
            requests: Arc::new(AtomicU8::new(0)),
            grace,
        }
    }

    pub fn stop(&self) {
        let _ = self
            .requests
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < 2).then_some(n + 1)
            });
    }

    pub fn is_requested(&self) -> bool {
        self.requests() > 0
    }

    pub(crate) fn requests(&self) -> u8 {
        self.requests.load(Ordering::SeqCst)
    }

    pub(crate) fn grace(&self) -> Duration {
        self.grace
    }
}

/// Records `SIGHUP`, `SIGINT`, and `SIGTERM` sent to this process instead of
/// letting them end it. `SIGHUP` is recorded even when it was ignored, as it
/// is in Termux. An ignored `SIGINT` or `SIGTERM` stays ignored. Dropping it
/// restores the previous dispositions.
pub struct ShutdownSignals {
    _guard: sys::SignalGuard,
}

impl ShutdownSignals {
    pub fn install() -> io::Result<Self> {
        let signals = [libc::SIGHUP, libc::SIGINT, libc::SIGTERM];
        Ok(Self {
            _guard: sys::SignalGuard::install_shutdown(&signals)?,
        })
    }

    /// The first shutdown signal received so far.
    pub fn received(&self) -> Option<i32> {
        sys::shutdown_signal()
    }
}

/// Counts stop signals sent to a detached supervisor. Handlers replace even
/// ignored dispositions, so a child starts with the defaults. Dropping it
/// restores the previous dispositions.
pub struct SupervisorSignals {
    _guard: sys::SignalGuard,
}

impl SupervisorSignals {
    pub fn install() -> io::Result<Self> {
        let stop = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT];
        let ignored = [libc::SIGUSR1, libc::SIGUSR2];
        Ok(Self {
            _guard: sys::SignalGuard::install_supervisor(&stop, &ignored)?,
        })
    }

    /// Number of stop signals received so far.
    pub fn requests(&self) -> u32 {
        sys::stop_requests()
    }
}

/// Hooks for [`crate::ProotBackend::exec_detached`].
pub struct DetachedRun<'a> {
    /// Receives the combined stdout and stderr bytes in order.
    pub output: &'a (dyn Fn(&[u8]) + Sync),
    pub signals: &'a SupervisorSignals,
    /// Called once with `proot`'s process id. An error kills `proot`.
    pub spawned: &'a dyn Fn(u32) -> Result<(), String>,
    /// How long the guest may take to exit after the first stop request.
    pub grace: Duration,
}

/// Drain one pipe on its own thread while `wait` runs.
pub(crate) fn drain_one_while<T>(
    pipe: impl Read + AsFd + Send,
    output: &(dyn Fn(&[u8]) + Sync),
    wait: impl FnOnce() -> T,
) -> T {
    let release = AtomicBool::new(false);
    let forward = |_: OutputStream, bytes: &[u8]| output(bytes);
    thread::scope(|scope| {
        let reader = scope.spawn(|| drain(pipe, OutputStream::Stdout, &forward, &release));
        let result = wait();
        let start = Instant::now();
        while !reader.is_finished() && start.elapsed() < DRAIN_GRACE {
            thread::sleep(Duration::from_millis(5));
        }
        release.store(true, Ordering::SeqCst);
        result
    })
}

/// Drain both pipes on their own threads while `wait` runs.
pub(crate) fn drain_while<T>(
    stdout: impl Read + AsFd + Send,
    stderr: impl Read + AsFd + Send,
    output: &(dyn Fn(OutputStream, &[u8]) + Sync),
    wait: impl FnOnce() -> T,
) -> T {
    let release = AtomicBool::new(false);
    thread::scope(|scope| {
        let readers = [
            scope.spawn(|| drain(stdout, OutputStream::Stdout, output, &release)),
            scope.spawn(|| drain(stderr, OutputStream::Stderr, output, &release)),
        ];
        let result = wait();
        let start = Instant::now();
        while readers.iter().any(|reader| !reader.is_finished()) && start.elapsed() < DRAIN_GRACE {
            thread::sleep(Duration::from_millis(5));
        }
        release.store(true, Ordering::SeqCst);
        result
    })
}

fn drain(
    mut pipe: impl Read + AsFd,
    stream: OutputStream,
    output: &(dyn Fn(OutputStream, &[u8]) + Sync),
    release: &AtomicBool,
) {
    let mut buf = [0u8; 8192];
    while !release.load(Ordering::SeqCst) {
        match sys::readable(pipe.as_fd(), READ_POLL) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        match pipe.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => output(stream, &buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}
