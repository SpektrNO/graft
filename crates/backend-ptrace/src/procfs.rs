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
