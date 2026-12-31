//! Syscall entry and exit handlers for the path, cwd, hard-link, and identity slice.

#![cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]

use oci_core::{Follow, RuntimePath};

pub(crate) const NR_GETCWD: u64 = 17;
pub(crate) const NR_MKNODAT: u64 = 33;
pub(crate) const NR_STATFS: u64 = 43;
pub(crate) const NR_FSTATFS: u64 = 44;
pub(crate) const NR_FCHOWNAT: u64 = 54;
pub(crate) const NR_FCHOWN: u64 = 55;
pub(crate) const NR_CAPGET: u64 = 90;
pub(crate) const NR_CAPSET: u64 = 91;
pub(crate) const NR_DUP: u64 = 23;
pub(crate) const NR_DUP3: u64 = 24;
pub(crate) const NR_FCNTL: u64 = 25;
pub(crate) const NR_MKDIRAT: u64 = 34;
pub(crate) const NR_UNLINKAT: u64 = 35;
pub(crate) const NR_SYMLINKAT: u64 = 36;
pub(crate) const NR_LINKAT: u64 = 37;
pub(crate) const NR_RENAMEAT: u64 = 38;
pub(crate) const NR_TRUNCATE: u64 = 45;
pub(crate) const NR_FACCESSAT: u64 = 48;
pub(crate) const NR_CHDIR: u64 = 49;
pub(crate) const NR_FCHDIR: u64 = 50;
pub(crate) const NR_FCHMODAT: u64 = 53;
pub(crate) const NR_OPENAT: u64 = 56;
pub(crate) const NR_CLOSE: u64 = 57;
pub(crate) const NR_GETDENTS64: u64 = 61;
pub(crate) const NR_READLINKAT: u64 = 78;
pub(crate) const NR_NEWFSTATAT: u64 = 79;
pub(crate) const NR_FSTAT: u64 = 80;
pub(crate) const NR_UTIMENSAT: u64 = 88;
pub(crate) const NR_CLONE: u64 = 220;
pub(crate) const NR_EXECVE: u64 = 221;
pub(crate) const NR_RENAMEAT2: u64 = 276;
pub(crate) const NR_EXECVEAT: u64 = 281;
pub(crate) const NR_STATX: u64 = 291;
pub(crate) const NR_CLOSE_RANGE: u64 = 436;
pub(crate) const NR_CLONE3: u64 = 435;
pub(crate) const NR_OPENAT2: u64 = 437;
pub(crate) const NR_BIND: u64 = 200;
pub(crate) const NR_LISTEN: u64 = 201;
pub(crate) const NR_ACCEPT: u64 = 202;
pub(crate) const NR_CONNECT: u64 = 203;
pub(crate) const NR_GETSOCKNAME: u64 = 204;
pub(crate) const NR_GETPEERNAME: u64 = 205;
pub(crate) const NR_SENDTO: u64 = 206;
pub(crate) const NR_RECVFROM: u64 = 207;
pub(crate) const NR_SENDMSG: u64 = 211;
pub(crate) const NR_RECVMSG: u64 = 212;
pub(crate) const NR_ACCEPT4: u64 = 242;
pub(crate) const AT_FDCWD: i64 = -100;

/// aarch64 `int` arguments are defined only in the low 32 bits.
pub(crate) fn dirfd_arg(reg: u64) -> i64 {
    i64::from(reg as i32)
}
pub(crate) const AT_SYMLINK_NOFOLLOW: u64 = 0x100;
pub(crate) const AT_EMPTY_PATH: u64 = 0x1000;
pub(crate) const O_NOFOLLOW: u64 = 0o400000;
pub(crate) const O_CLOEXEC: u64 = 0o2000000;

#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const ENOENT: i64 = 2;
pub(crate) const EBADF: i64 = 9;
#[cfg_attr(
    not(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )),
    allow(dead_code)
)]
pub(crate) const EFAULT: i64 = 14;
pub(crate) const ENOTDIR: i64 = 20;
pub(crate) const EINVAL: i64 = 22;
pub(crate) const ERANGE: i64 = 34;
pub(crate) const ENAMETOOLONG: i64 = 36;
pub(crate) const ENOSYS: i64 = 38;
pub(crate) const EPERM: i64 = 1;
pub(crate) const EACCES: i64 = 13;

/// What the tracer should do at a syscall entry.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EntryAction {
    Pass,
    Cancel(i64),
    Rewrite { path_reg: usize, follow: Follow },
}

/// One path argument of a D1 A syscall.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PathArg {
    pub dirfd_reg: Option<usize>,
    pub path_reg: usize,
    pub follow: Follow,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn classify_entry(
    nr: u64,
    dirfd: i64,
    flags: u64,
    path_is_absolute: bool,
) -> EntryAction {
    let _ = (dirfd, path_is_absolute);
    match nr {
        NR_OPENAT2 => EntryAction::Cancel(-ENOSYS),
        NR_OPENAT => {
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
        NR_NEWFSTATAT | NR_STATX => {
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
        NR_CHDIR | NR_TRUNCATE => EntryAction::Rewrite {
            path_reg: 0,
            follow: Follow::FollowLast,
        },
        NR_FACCESSAT => EntryAction::Rewrite {
            path_reg: 1,
            follow: Follow::FollowLast,
        },
        NR_READLINKAT | NR_MKDIRAT | NR_UNLINKAT | NR_RENAMEAT | NR_RENAMEAT2 | NR_LINKAT
        | NR_FCHMODAT | NR_UTIMENSAT | NR_MKNODAT => EntryAction::Rewrite {
            path_reg: 1,
            follow: Follow::NoFollowLast,
        },
        NR_FCHOWNAT => {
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
        NR_STATFS => EntryAction::Rewrite {
            path_reg: 0,
            follow: Follow::FollowLast,
        },
        NR_SYMLINKAT => EntryAction::Rewrite {
            path_reg: 2,
            follow: Follow::NoFollowLast,
        },
        NR_EXECVEAT => EntryAction::Cancel(-ENOSYS),
        _ => EntryAction::Pass,
    }
}

/// Calls that carry a pathname `AF_UNIX` address on entry.
pub(crate) fn unix_translate_in(nr: u64) -> bool {
    matches!(nr, NR_BIND | NR_CONNECT | NR_SENDTO | NR_SENDMSG)
}

/// Calls that may return a pathname `AF_UNIX` address on exit.
pub(crate) fn unix_detranslate_out(nr: u64) -> bool {
    matches!(
        nr,
        NR_GETSOCKNAME | NR_GETPEERNAME | NR_ACCEPT | NR_ACCEPT4 | NR_RECVFROM | NR_RECVMSG
    )
}

/// `bind` does not follow the last symlink. Connect-style lookups do.
pub(crate) fn unix_follow(nr: u64) -> oci_core::Follow {
    if nr == NR_BIND {
        oci_core::Follow::NoFollowLast
    } else {
        oci_core::Follow::FollowLast
    }
}

pub(crate) fn path_args(nr: u64, flags: u64) -> Vec<PathArg> {
    match nr {
        NR_OPENAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: if flags & O_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            },
        }],
        NR_NEWFSTATAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: if flags & AT_SYMLINK_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            },
        }],
        NR_STATX => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: if flags & AT_SYMLINK_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            },
        }],
        NR_CHDIR | NR_TRUNCATE => vec![PathArg {
            dirfd_reg: None,
            path_reg: 0,
            follow: Follow::FollowLast,
        }],
        NR_FACCESSAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: Follow::FollowLast,
        }],
        NR_READLINKAT | NR_MKDIRAT | NR_UNLINKAT | NR_FCHMODAT | NR_MKNODAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: Follow::NoFollowLast,
        }],
        NR_FCHOWNAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: if flags & AT_SYMLINK_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            },
        }],
        NR_STATFS => vec![PathArg {
            dirfd_reg: None,
            path_reg: 0,
            follow: Follow::FollowLast,
        }],
        NR_UTIMENSAT => vec![PathArg {
            dirfd_reg: Some(0),
            path_reg: 1,
            follow: if flags & AT_SYMLINK_NOFOLLOW != 0 {
                Follow::NoFollowLast
            } else {
                Follow::FollowLast
            },
        }],
        NR_SYMLINKAT => vec![PathArg {
            dirfd_reg: Some(1),
            path_reg: 2,
            follow: Follow::NoFollowLast,
        }],
        NR_RENAMEAT | NR_RENAMEAT2 | NR_LINKAT => vec![
            PathArg {
                dirfd_reg: Some(0),
                path_reg: 1,
                follow: Follow::NoFollowLast,
            },
            PathArg {
                dirfd_reg: Some(2),
                path_reg: 3,
                follow: Follow::NoFollowLast,
            },
        ],
        _ => Vec::new(),
    }
}

pub(crate) fn flags_reg(nr: u64) -> Option<usize> {
    match nr {
        NR_OPENAT | NR_STATX | NR_UNLINKAT => Some(2),
        NR_NEWFSTATAT | NR_UTIMENSAT => Some(3),
        NR_LINKAT | NR_FCHOWNAT | NR_RENAMEAT2 => Some(4),
        _ => None,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn resolve_guest(
    paths: &RuntimePath,
    path: &[u8],
    follow: Follow,
) -> Result<(std::path::PathBuf, String), i64> {
    resolve_guest_at(paths, paths.cwd(), path, follow)
}

pub(crate) fn resolve_guest_at(
    paths: &RuntimePath,
    start: &str,
    path: &[u8],
    follow: Follow,
) -> Result<(std::path::PathBuf, String), i64> {
    paths
        .resolve_at(start, path, follow)
        .map(|resolved| (resolved.host, resolved.guest))
        .map_err(|errno| -(errno as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openat2_is_enosys_and_dirfd_relative_rewrites() {
        assert_eq!(
            classify_entry(NR_OPENAT2, AT_FDCWD, 0, true),
            EntryAction::Cancel(-ENOSYS)
        );
        assert_eq!(
            classify_entry(NR_OPENAT, 3, 0, false),
            EntryAction::Rewrite {
                path_reg: 1,
                follow: Follow::FollowLast
            }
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
        assert_eq!(
            classify_entry(NR_MKDIRAT, AT_FDCWD, 0, true),
            EntryAction::Rewrite {
                path_reg: 1,
                follow: Follow::NoFollowLast
            }
        );
        assert!(unix_translate_in(NR_BIND));
        assert!(unix_translate_in(NR_SENDMSG));
        assert!(unix_detranslate_out(NR_ACCEPT));
        assert!(unix_detranslate_out(NR_ACCEPT4));
        assert!(!unix_translate_in(NR_LISTEN));
        assert_eq!(unix_follow(NR_BIND), Follow::NoFollowLast);
        assert_eq!(unix_follow(NR_CONNECT), Follow::FollowLast);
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
