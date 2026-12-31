//! `/proc/<pid>/fd` and cwd reads.

use std::fs;
use std::io;
use std::path::PathBuf;

pub(crate) fn cwd(pid: i32) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd"))
}

pub(crate) fn fd_path(pid: i32, fd: i32) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/{pid}/fd/{fd}"))
}

/// Thread-group id of `tid`. Falls back to `tid` when `/proc` is unreadable.
pub(crate) fn tgid(tid: i32) -> i32 {
    let Ok(status) = fs::read_to_string(format!("/proc/{tid}/status")) else {
        return tid;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Tgid:") {
            if let Ok(value) = rest.trim().parse::<i32>() {
                return value;
            }
        }
    }
    tid
}

/// What a `/proc/<tid>/fd/<n>` link names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FdLink {
    HostPath(Vec<u8>),
    Deleted,
    NoPath,
}

/// Classify a procfs fd link. Pipes, sockets, and `anon_inode:` have no path.
pub(crate) fn classify_fd_link(bytes: &[u8]) -> FdLink {
    if bytes.ends_with(b" (deleted)") {
        return FdLink::Deleted;
    }
    if bytes.starts_with(b"pipe:[")
        || bytes.starts_with(b"socket:[")
        || bytes.starts_with(b"anon_inode:")
        || !bytes.starts_with(b"/")
    {
        return FdLink::NoPath;
    }
    FdLink::HostPath(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_paths_pipes_and_deleted_files() {
        assert_eq!(
            classify_fd_link(b"/tmp/root/etc"),
            FdLink::HostPath(b"/tmp/root/etc".to_vec())
        );
        assert_eq!(
            classify_fd_link(b"/tmp/root/etc (deleted)"),
            FdLink::Deleted
        );
        assert_eq!(classify_fd_link(b"pipe:[123]"), FdLink::NoPath);
        assert_eq!(classify_fd_link(b"socket:[9]"), FdLink::NoPath);
        assert_eq!(classify_fd_link(b"anon_inode:[eventfd]"), FdLink::NoPath);
    }
}
