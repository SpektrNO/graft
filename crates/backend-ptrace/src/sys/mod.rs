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
