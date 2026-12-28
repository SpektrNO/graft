//! Termux `proot` backend.
//!
//! [`ProotBackend`] runs a prepared [`RuntimeSpec`] under `proot` with exactly
//! the spec's environment and forwards signals to the guest.

mod capture;
mod command;
mod guest;
mod signals;
mod sys;

use std::ffi::OsString;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;

use runtime_api::{RuntimeBackend, RuntimeSpec};

pub use capture::{DetachedRun, OutputStream, ShutdownSignals, StopHandle, SupervisorSignals};

/// Signal dispositions are process-wide, so only one `exec` runs at a time.
static EXEC_LOCK: Mutex<()> = Mutex::new(());

/// Host facts used to find and configure `proot`.
#[derive(Debug, Default, Clone)]
pub struct ProotHost {
    /// Absolute path of the `proot` binary to use instead of searching.
    pub proot_override: Option<PathBuf>,
    /// Termux `PREFIX`.
    pub prefix: Option<PathBuf>,
    /// `PATH` searched for `proot`.
    pub path: Option<OsString>,
    /// `TMPDIR` offered to `proot` as `PROOT_TMP_DIR`.
    pub tmpdir: Option<PathBuf>,
    /// Raw `GRAFT_PROOT_NO_SECCOMP` value.
    pub no_seccomp: Option<OsString>,
}

impl ProotHost {
    /// Read the host facts from the current process environment.
    pub fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            proot_override: None,
            prefix: var("PREFIX").map(PathBuf::from),
            path: var("PATH"),
            tmpdir: var("TMPDIR").map(PathBuf::from),
            no_seccomp: var("GRAFT_PROOT_NO_SECCOMP"),
        }
    }
}

/// Phase 1 backend that runs guests with Termux `proot`.
///
/// [`ProotBackend::default`] reads the process environment on each `exec`.
#[derive(Debug, Default)]
pub struct ProotBackend {
    host: Option<ProotHost>,
}

impl ProotBackend {
    /// Use the given host facts instead of the process environment.
    pub fn with_host(host: ProotHost) -> Self {
        Self { host: Some(host) }
    }

    /// Check that `proot` can be found and its host settings are valid.
    /// Starts no process.
    pub fn check_host(&self) -> Result<(), String> {
        match &self.host {
            Some(host) => command::check_host(host),
            None => command::check_host(&ProotHost::from_process()),
        }
    }

    fn command(&self, spec: &RuntimeSpec) -> Result<(PathBuf, Command), String> {
        let built = match &self.host {
            Some(host) => command::build_command(spec, host)?,
            None => command::build_command(spec, &ProotHost::from_process())?,
        };
        let mut process = Command::new(&built.program);
        process.args(&built.args).env_clear().envs(built.env);
        Ok((built.program, process))
    }

    /// Run `spec` with empty stdin and pass its stdout and stderr to `output`.
    ///
    /// `proot` starts in its own process group, and this process's signal
    /// dispositions are left alone. Only `stop` ends the guest early. When
    /// `stop` was requested before the start, nothing is spawned and the
    /// result is `128 + SIGTERM`.
    pub fn exec_captured(
        &self,
        spec: &RuntimeSpec,
        stop: &StopHandle,
        output: impl Fn(OutputStream, &[u8]) + Sync,
    ) -> Result<i32, String> {
        let (program, mut process) = self.command(spec)?;
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);

        let status = {
            let _lock = EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if stop.is_requested() {
                return Ok(128 + libc::SIGTERM);
            }
            let mut child = process
                .spawn()
                .map_err(|e| format!("cannot spawn proot {}: {e}", program.display()))?;
            let stdout = child.stdout.take().expect("stdout is piped");
            let stderr = child.stderr.take().expect("stderr is piped");
            capture::drain_while(stdout, stderr, &output, || {
                signals::wait_captured(&mut child, stop)
            })
            .map_err(|e| format!("cannot wait for proot: {e}"))?
        };
        exit_code(status)
    }

    /// Run `spec` for a detached supervisor.
    ///
    /// `proot` gets empty stdin, one pipe shared by stdout and stderr, and its
    /// own process group. It is killed if the calling thread dies, so callers
    /// must spawn and wait on the same long-lived thread. Each signal counted
    /// by `run.signals` is a stop request. A signal received before the start
    /// prevents the spawn and returns `128 + SIGTERM`.
    pub fn exec_detached(&self, spec: &RuntimeSpec, run: &DetachedRun<'_>) -> Result<i32, String> {
        let (program, mut process) = self.command(spec)?;
        let pipe_error = |e: std::io::Error| format!("cannot create output pipe: {e}");
        let (reader, writer) = std::io::pipe().map_err(pipe_error)?;
        let error_writer = writer.try_clone().map_err(pipe_error)?;
        process
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(error_writer)
            .process_group(0);
        sys::kill_with_parent(&mut process);

        let status = {
            let _lock = EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if run.signals.requests() > 0 {
                return Ok(128 + libc::SIGTERM);
            }
            let mut child = process
                .spawn()
                .map_err(|e| format!("cannot spawn proot {}: {e}", program.display()))?;
            // The command still holds the write ends, which would keep the pipe open.
            drop(process);
            if let Err(err) = (run.spawned)(child.id()) {
                sys::kill_group(child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
            capture::drain_one_while(reader, run.output, || {
                signals::wait_detached(&mut child, run.signals, run.grace)
            })
            .map_err(|e| format!("cannot wait for proot: {e}"))?
        };
        exit_code(status)
    }
}

impl RuntimeBackend for ProotBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String> {
        let (program, mut process) = self.command(spec)?;

        let status = {
            let _lock = EXEC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _handlers = sys::SignalGuard::install()
                .map_err(|e| format!("cannot install signal handlers: {e}"))?;
            let mut child = process
                .spawn()
                .map_err(|e| format!("cannot spawn proot {}: {e}", program.display()))?;
            signals::wait_forwarding(&mut child)
                .map_err(|e| format!("cannot wait for proot: {e}"))?
        };
        exit_code(status)
    }
}

fn exit_code(status: ExitStatus) -> Result<i32, String> {
    if let Some(code) = status.code() {
        Ok(code)
    } else if let Some(signal) = status.signal() {
        Ok(128 + signal)
    } else {
        Err(format!("proot ended with an unknown status: {status}"))
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use runtime_api::RuntimeSpec;

    use crate::ProotHost;

    static IDS: AtomicU32 = AtomicU32::new(0);

    pub(crate) struct Fixture {
        pub(crate) base: PathBuf,
        pub(crate) rootfs: PathBuf,
        pub(crate) spec: RuntimeSpec,
        pub(crate) host: ProotHost,
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let base = std::path::absolute(std::env::temp_dir())
                .unwrap()
                .join(format!(
                    "graft-proot-unit-{}-{}",
                    std::process::id(),
                    IDS.fetch_add(1, Ordering::Relaxed)
                ));
            let rootfs = base.join("rootfs");
            executable(&rootfs.join("usr/bin/env"));
            let proot = base.join("proot");
            executable(&proot);
            let spec = RuntimeSpec {
                rootfs: rootfs.clone(),
                entrypoint_argv: vec!["sh".into(), "-c".into(), "echo hi".into()],
                env: vec![("PATH".into(), "/usr/bin:/bin".into())],
                cwd: "/root".into(),
                binds: Vec::new(),
                fake_root: true,
                meta_db: None,
            };
            let host = ProotHost {
                proot_override: Some(proot),
                tmpdir: Some(base.clone()),
                ..ProotHost::default()
            };
            Self {
                base,
                rootfs,
                spec,
                host,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    pub(crate) fn executable(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}
