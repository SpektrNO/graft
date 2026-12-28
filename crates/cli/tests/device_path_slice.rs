//! Manual device check of the native static path slice.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{RuntimeBackend, RuntimeSpec};

/// Freestanding static aarch64 ET_DYN guest with no PT_INTERP and no TLS.
/// Android rejects a Linux glibc/musl static image; this guest uses raw syscalls.
const GUEST: &[u8] = include_bytes!("fixtures/path_slice_guest");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let base = home.join(format!(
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

fn install_guest(rootfs: &Path) {
    fs::create_dir_all(rootfs.join("bin")).unwrap();
    let out = rootfs.join("bin/guest");
    fs::write(&out, GUEST).unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
    let meta = fs::metadata(&out).unwrap();
    println!(
        "installed guest {} bytes={} mode={:o}",
        out.display(),
        meta.len(),
        meta.permissions().mode() & 0o777
    );
}

fn spec(rootfs: &Path, arg: Option<&str>) -> RuntimeSpec {
    let mut argv = vec!["/bin/guest".into()];
    if let Some(arg) = arg {
        argv.push(arg.into());
    }
    RuntimeSpec {
        rootfs: rootfs.to_path_buf(),
        entrypoint_argv: argv,
        env: vec![("PATH".into(), "/bin".into())],
        cwd: "/".into(),
        binds: Vec::new(),
        fake_root: false,
        meta_db: None,
    }
}

fn run(rootfs: &Path, arg: Option<&str>) -> i32 {
    match PtraceBackend.exec(&spec(rootfs, arg)) {
        Ok(status) => {
            println!("path exec status={status}");
            status
        }
        Err(err) => {
            panic!("native exec failed: {err}");
        }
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
    install_guest(&rootfs);

    let status = run(&rootfs, None);
    assert_eq!(status, 0);

    let escape = run(&rootfs, Some("escape"));
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
}
