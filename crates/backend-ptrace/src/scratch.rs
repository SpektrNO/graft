//! Per-TID scratch slots for rewritten path strings.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

/// One slot holds two `PATH_MAX` strings plus room for a small argv rewrite.
/// The tracer grows the mapping when a rewritten `execve` does not fit.
pub(crate) const SLOT_SIZE: u64 = 8192;
/// This slice traces one TID, so the mapping is one slot.
pub(crate) const SLOT_COUNT: u64 = 1;
pub(crate) const MAP_LEN: u64 = SLOT_SIZE * SLOT_COUNT;

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const PROT_READ_WRITE: u64 = 3;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const MAP_PRIVATE_ANON: u64 = 0x22;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const NR_MMAP: i32 = 222;

/// Address of the single slot in the mapping.
pub(crate) fn slot_addr(base: u64) -> u64 {
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_fits_a_path_max_string() {
        const { assert!(SLOT_SIZE >= 4096 + 1) };
        assert_eq!(slot_addr(0x1000), 0x1000);
        assert_eq!(MAP_LEN, 8192);
    }
}
