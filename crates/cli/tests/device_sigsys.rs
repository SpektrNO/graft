//! Manual device check of Android seccomp `SIGSYS` repair.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{RuntimeBackend, RuntimeSpec};

/// Freestanding static aarch64 ET_DYN guest that issues `set_robust_list` and `rseq`.
const SIGSYS_GUEST: &[u8] = include_bytes!("fixtures/sigsys_guest");
/// Path-slice guest used for the containment regression.
const PATH_GUEST: &[u8] = include_bytes!("fixtures/path_slice_guest");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "graft-device-sigsys-{}-{nanos}",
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

fn install_guest(rootfs: &Path, guest: &[u8]) {
    fs::create_dir_all(rootfs.join("bin")).unwrap();
    let out = rootfs.join("bin/guest");
    fs::write(&out, guest).unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
    let meta = fs::metadata(&out).unwrap();
    let mut c_path = out.as_os_str().as_bytes().to_vec();
    c_path.push(0);
    let executable = unsafe { libc::access(c_path.as_ptr().cast(), libc::X_OK) };
    println!(
        "installed guest {} bytes={} mode={:o} access_x={}",
        out.display(),
        meta.len(),
        meta.permissions().mode() & 0o777,
        if executable == 0 { "ok" } else { "denied" }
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
            println!("sigsys exec status={status}");
            status
        }
        Err(err) => {
            panic!("native exec failed: {err}");
        }
    }
}

#[test]
#[ignore = "needs an aarch64 Termux device"]
fn device_sigsys() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }
    let fixture = Fixture::new();
    let rootfs = fixture.0.join("root");
    fs::create_dir(&rootfs).unwrap();
    fs::create_dir(rootfs.join("etc")).unwrap();
    fs::write(rootfs.join("etc/hostname"), b"graft-device\n").unwrap();

    install_guest(&rootfs, SIGSYS_GUEST);
    let status = run(&rootfs, None);
    println!("trapped-call exec status={status}");
    assert_ne!(status, 128 + 31, "guest was killed by SIGSYS");
    assert_eq!(status, 0);

    install_guest(&rootfs, PATH_GUEST);
    let escape = run(&rootfs, Some("escape"));
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
}
