//! Per-TID scratch slots for rewritten path strings.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

/// One slot holds two `PATH_MAX` strings plus room for a small argv rewrite.
/// The tracer grows the mapping when a rewritten `execve` does not fit, and
/// when a new TID needs a slot the current mapping does not hold.
pub(crate) const SLOT_SIZE: u64 = 8192;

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

/// Bytes needed for `slots` private 8 KiB slots, at least one slot.
pub(crate) fn map_len_for_slots(slots: u64) -> u64 {
    SLOT_SIZE * slots.max(1)
}

/// Initial mapping for one live TID.
pub(crate) const MAP_LEN: u64 = SLOT_SIZE;

/// Address of slot `index` in the mapping that starts at `base`.
pub(crate) fn slot_addr(base: u64, index: u32) -> u64 {
    base + u64::from(index) * SLOT_SIZE
}

/// How many 8 KiB slots fit in a mapping of `map_len` bytes.
pub(crate) fn slot_count(map_len: u64) -> u64 {
    (map_len / SLOT_SIZE).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_fits_a_path_max_string() {
        const { assert!(SLOT_SIZE >= 4096 + 1) };
        assert_eq!(slot_addr(0x1000, 0), 0x1000);
        assert_eq!(slot_addr(0x1000, 1), 0x1000 + SLOT_SIZE);
        assert_eq!(MAP_LEN, 8192);
        assert_eq!(map_len_for_slots(2), 16384);
        assert_eq!(slot_count(8192), 1);
        assert_eq!(slot_count(16384), 2);
    }
}
