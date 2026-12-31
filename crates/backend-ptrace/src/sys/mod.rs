//! ptrace, wait, and raw syscall wrappers. The only unsafe module in this crate.

pub(crate) mod uapi;

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
pub(crate) mod aarch64;

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
pub(crate) mod child;

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "linux", target_os = "android")
))]
pub(crate) mod load;

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) mod forward;

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
pub(crate) mod neutral;

#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(all(target_arch = "x86_64", not(test)), allow(dead_code))]
#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(unused_imports)
)]
pub(crate) use child::{spawn_guest, GuestChild, GuestImage};
#[cfg(any(
    all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    ),
    all(target_arch = "x86_64", target_os = "linux")
))]
pub(crate) use neutral::*;

/// Create a FIFO when the host allows it. Unsafe stays in this module.
pub(crate) fn mkfifo(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from_raw_os_error(22))?;
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), (mode & 0o777) as libc::mode_t) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
