//! Syscall entry and exit handlers for the static path slice.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

use oci_core::{Follow, RuntimePath};

pub(crate) const NR_CHDIR: u64 = 49;
pub(crate) const NR_OPENAT: u64 = 56;
pub(crate) const NR_READLINKAT: u64 = 78;
pub(crate) const NR_NEWFSTATAT: u64 = 79;
pub(crate) const NR_EXECVE: u64 = 221;
pub(crate) const NR_EXECVEAT: u64 = 281;
pub(crate) const NR_OPENAT2: u64 = 437;
pub(crate) const AT_FDCWD: i64 = -100;

/// aarch64 `int` arguments are defined only in the low 32 bits.
pub(crate) fn dirfd_arg(reg: u64) -> i64 {
    i64::from(reg as i32)
}
pub(crate) const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
pub(crate) const O_NOFOLLOW: u64 = 0o400000;

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const ENOENT: i64 = 2;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const EFAULT: i64 = 14;
pub(crate) const ENOSYS: i64 = 38;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const EINVAL: i64 = 22;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const ENAMETOOLONG: i64 = 36;

/// What the tracer should do at a syscall entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EntryAction {
    Pass,
    Cancel(i64),
    Rewrite { path_reg: usize, follow: Follow },
}

pub(crate) fn classify_entry(
    nr: u64,
    dirfd: i64,
    flags: u64,
    path_is_absolute: bool,
) -> EntryAction {
    match nr {
        NR_OPENAT2 => EntryAction::Cancel(-ENOSYS),
        NR_OPENAT => {
            if !path_is_absolute && dirfd != AT_FDCWD {
                return EntryAction::Cancel(-ENOSYS);
            }
            let follow = if flags & O_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            };
            EntryAction::Rewrite {
                path_reg: 1,
                follow,
            }
        }
        NR_NEWFSTATAT => {
            if !path_is_absolute && dirfd != AT_FDCWD {
                return EntryAction::Cancel(-ENOSYS);
            }
            let follow = if flags & AT_SYMLINK_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            };
            EntryAction::Rewrite {
                path_reg: 1,
                follow,
            }
        }
        NR_CHDIR => EntryAction::Rewrite {
            path_reg: 0,
            follow: Follow::FollowLast,
        },
        NR_EXECVEAT => EntryAction::Cancel(-ENOSYS),
        _ => EntryAction::Pass,
    }
}

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) fn resolve_guest(
    paths: &RuntimePath,
    path: &[u8],
    follow: Follow,
) -> Result<(std::path::PathBuf, String), i64> {
    paths
        .resolve(path, follow)
        .map(|resolved| (resolved.host, resolved.guest))
        .map_err(|errno| -(errno as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openat2_and_dirfd_relative_are_enosys() {
        assert_eq!(
            classify_entry(NR_OPENAT2, AT_FDCWD, 0, true),
            EntryAction::Cancel(-ENOSYS)
        );
        assert_eq!(
            classify_entry(NR_OPENAT, 3, 0, false),
            EntryAction::Cancel(-ENOSYS)
        );
    }

    #[test]
    fn openat_and_chdir_rewrite() {
        assert_eq!(
            classify_entry(NR_OPENAT, AT_FDCWD, 0, true),
            EntryAction::Rewrite {
                path_reg: 1,
                follow: Follow::FollowLast
            }
        );
        assert_eq!(
            classify_entry(NR_OPENAT, AT_FDCWD, O_NOFOLLOW, false),
            EntryAction::Rewrite {
                path_reg: 1,
                follow: Follow::NoFollowLast
            }
        );
        assert_eq!(
            classify_entry(NR_CHDIR, 0, 0, true),
            EntryAction::Rewrite {
                path_reg: 0,
                follow: Follow::FollowLast
            }
        );
        assert_eq!(classify_entry(64, 0, 0, false), EntryAction::Pass);
        assert_eq!(
            classify_entry(NR_EXECVEAT, AT_FDCWD, 0, true),
            EntryAction::Cancel(-ENOSYS)
        );
    }

    #[test]
    fn thirty_two_bit_at_fdcwd_is_sign_extended() {
        assert_eq!(dirfd_arg(0xffff_ff9c), AT_FDCWD);
        assert_eq!(
            classify_entry(NR_OPENAT, dirfd_arg(0xffff_ff9c), 0, false),
            EntryAction::Rewrite {
                path_reg: 1,
                follow: Follow::FollowLast
            }
        );
    }
}
