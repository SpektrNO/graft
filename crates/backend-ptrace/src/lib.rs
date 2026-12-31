//! Native aarch64 ptrace backend.
//!
//! [`probe`] measures what a device supports. [`PtraceBackend::exec`] runs a
//! static or dynamic aarch64 guest, or a shebang whose interpreter resolves to
//! one of those. It rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`,
//! emulates hard links, presents virtual uid 0 when `fake_root` is set, patches
//! `stat` from the sidecar, repairs Android seccomp `SIGSYS`, answers
//! `/proc/self/exe` with the guest ELF path, follows every new TID, and
//! delivers ordinary signals, rewrites pathname `AF_UNIX` addresses, and
//! rewrites `accept` to `accept4`.
//! Unsafe code is confined to [`sys`].

#![deny(unsafe_code)]

pub mod creds;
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

/// Phase 2 backend that will rewrite guest syscalls with ptrace.
#[derive(Debug, Default)]
pub struct PtraceBackend;

impl RuntimeBackend for PtraceBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String> {
        tracer::exec(spec)
    }
}
