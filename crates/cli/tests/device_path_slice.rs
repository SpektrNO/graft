//! Manual device check of the native static path slice.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{RuntimeBackend, RuntimeSpec};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "graft-device-path-slice-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&base).unwrap();
        Self(base)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GUEST_C: &str = r#"
#define _GNU_SOURCE
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
static void wr(const char *s, unsigned n) { (void)!write(1, s, n); }
int main(void) {
    char buf[64];
    int fd = openat(AT_FDCWD, "/etc/hostname", O_RDONLY);
    if (fd < 0) { wr("open-fail\n", 10); return 2; }
    int n = (int)read(fd, buf, sizeof buf);
    if (n > 0) wr(buf, (unsigned)n);
    close(fd);
    if (chdir("/etc") != 0) { wr("chdir-fail\n", 11); return 3; }
    fd = openat(AT_FDCWD, "hostname", O_RDONLY);
    if (fd < 0) { wr("rel-fail\n", 9); return 4; }
    close(fd);
    struct stat st;
    if (fstatat(AT_FDCWD, "/etc/hostname", &st, 0) != 0) { wr("stat-fail\n", 10); return 5; }
    fd = openat(AT_FDCWD, "/system/bin/sh", O_RDONLY);
    if (fd >= 0) { wr("escaped\n", 8); return 6; }
    wr("ok\n", 3);
    return 0;
}
"#;

fn build_guest(rootfs: &Path) -> PathBuf {
    let src = rootfs.join("guest.c");
    let out = rootfs.join("bin/guest");
    fs::create_dir_all(rootfs.join("bin")).unwrap();
    fs::write(&src, GUEST_C).unwrap();
    let status = Command::new("cc")
        .args(["-static", "-O2", "-o"])
        .arg(&out)
        .arg(&src)
        .status()
        .expect("cc is required to build the static guest");
    assert!(status.success(), "static guest compile failed");
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
    out
}

fn spec(rootfs: &Path) -> RuntimeSpec {
    RuntimeSpec {
        rootfs: rootfs.to_path_buf(),
        entrypoint_argv: vec!["/bin/guest".into()],
        env: vec![("PATH".into(), "/bin".into())],
        cwd: "/".into(),
        binds: Vec::new(),
        fake_root: false,
        meta_db: None,
    }
}

#[test]
#[ignore = "needs an aarch64 Termux device"]
fn device_path_slice() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }
    let fixture = Fixture::new();
    let rootfs = fixture.0.join("root");
    fs::create_dir(&rootfs).unwrap();
    fs::create_dir(rootfs.join("etc")).unwrap();
    fs::write(rootfs.join("etc/hostname"), b"graft-device\n").unwrap();
    build_guest(&rootfs);

    let status = PtraceBackend
        .exec(&spec(&rootfs))
        .unwrap_or_else(|err| panic!("native exec failed: {err}"));
    assert_eq!(status, 0);
}
