//! Native aarch64 ptrace backend.
//!
//! [`probe`] measures what a device supports. [`PtraceBackend::check_host`]
//! confirms this binary can run that probe before a caller opens a store.
//! [`PtraceBackend::exec`] runs a static or dynamic aarch64 guest, or a
//! shebang whose interpreter resolves to one of those. It rewrites dirfd and
//! `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, presents
//! virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar,
//! repairs Android seccomp `SIGSYS`, answers `/proc/self/exe` with the guest
//! ELF path, follows every new TID, and delivers ordinary signals, rewrites
//! pathname `AF_UNIX` addresses, and rewrites `accept` to `accept4`.
//! Unsafe code is confined to [`sys`].

#![deny(unsafe_code)]

pub mod creds;
pub mod debug;
pub mod elf;
pub mod exec;
pub mod hardlink;
pub mod idstat;
#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
pub mod mem;
pub mod probe;
#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
pub mod procfs;
pub mod scratch;
pub mod seccomp;
#[allow(unsafe_code)]
pub mod sys;
pub mod syscalls;
pub mod tasks;
pub mod tracer;
pub mod unixsock;

use runtime_api::{RuntimeBackend, RuntimeSpec};

/// Enable native-tracer diagnostics for this process.
///
/// The CLI calls this for `--debug`. The default is off.
pub fn set_debug(on: bool) {
    debug::set_enabled(on);
}

/// Phase 2 backend that rewrites guest syscalls with ptrace.
#[derive(Debug, Default)]
pub struct PtraceBackend;

impl PtraceBackend {
    /// Check that this host can run the native tracer.
    ///
    /// Starts no guest and creates no store. On a host that is not aarch64
    /// Linux or Android, returns the same architecture error as [`RuntimeBackend::exec`].
    /// On aarch64, runs [`probe::run`] and fails if the probe cannot start or a
    /// required check fails.
    pub fn check_host(&self) -> Result<(), String> {
        if !native_host() {
            return Err("backend-ptrace needs an aarch64 Linux or Android host".into());
        }
        let report = probe::run().map_err(|err| err.to_string())?;
        probe_passed(&report)
    }
}

impl RuntimeBackend for PtraceBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String> {
        tracer::exec(spec)
    }
}

fn native_host() -> bool {
    cfg!(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ))
}

fn probe_passed(report: &probe::ProbeReport) -> Result<(), String> {
    if report.passed() {
        return Ok(());
    }
    let failed: Vec<&str> = report
        .checks
        .iter()
        .filter(|check| check.status == probe::Status::Fail)
        .map(|check| check.name)
        .collect();
    Err(format!(
        "native backend probe failed: {}",
        failed.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe::{Check, DeviceInfo, ProbeReport, Status};

    fn report(checks: Vec<Check>) -> ProbeReport {
        ProbeReport {
            device: DeviceInfo {
                arch: "aarch64".into(),
                os: "android".into(),
                android: "14".into(),
                android_sdk: "34".into(),
                kernel: "5.15".into(),
                page_size: "4096".into(),
                seccomp: "2".into(),
            },
            checks,
            sigsys: Vec::new(),
        }
    }

    #[test]
    fn check_host_refuses_a_non_aarch64_host() {
        if native_host() {
            return;
        }
        let err = PtraceBackend.check_host().unwrap_err();
        assert_eq!(err, "backend-ptrace needs an aarch64 Linux or Android host");
    }

    #[test]
    fn failed_probe_names_each_failed_check() {
        let err = probe_passed(&report(vec![
            Check {
                name: "traceme",
                status: Status::Pass,
                detail: None,
            },
            Check {
                name: "cancel",
                status: Status::Fail,
                detail: Some("timeout".into()),
            },
            Check {
                name: "proc_fd",
                status: Status::Fail,
                detail: None,
            },
        ]))
        .unwrap_err();
        assert_eq!(err, "native backend probe failed: cancel, proc_fd");
    }

    #[test]
    fn passing_probe_is_accepted() {
        assert_eq!(
            probe_passed(&report(vec![Check {
                name: "traceme",
                status: Status::Pass,
                detail: None,
            }])),
            Ok(())
        );
    }
}
