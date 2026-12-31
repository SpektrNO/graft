//! Manual device check of virtual uid 0, sidecar stat, chown, and mknod.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use oci_core::{SidecarIndex, SidecarRecord};
use runtime_api::{BindMount, RuntimeBackend, RuntimeSpec};

/// Freestanding static aarch64 guest for the fake-root slice.
const GUEST: &[u8] = include_bytes!("fixtures/fake_root_guest");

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
                "graft-device-fake-root-{}-{nanos}",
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

fn spec(rootfs: &Path, meta_db: &Path, arg: Option<&str>) -> RuntimeSpec {
    let mut argv = vec!["/bin/guest".into()];
    if let Some(arg) = arg {
        argv.push(arg.into());
    }
    RuntimeSpec {
        rootfs: rootfs.to_path_buf(),
        entrypoint_argv: argv,
        env: vec![("PATH".into(), "/bin".into())],
        cwd: "/".into(),
        binds: vec![BindMount {
            host: PathBuf::from("/proc"),
            guest: "/proc".into(),
        }],
        fake_root: true,
        meta_db: Some(meta_db.to_path_buf()),
    }
}

fn run(rootfs: &Path, meta_db: &Path, arg: Option<&str>) -> i32 {
    let _ = fs::remove_file(rootfs.join("result"));
    match PtraceBackend.exec(&spec(rootfs, meta_db, arg)) {
        Ok(status) => {
            println!("fake-root exec status={status}");
            match fs::read_to_string(rootfs.join("result")) {
                Ok(text) => println!("guest result:\n{text}"),
                Err(_) => println!("guest result: missing"),
            }
            status
        }
        Err(err) => panic!("native exec failed: {err}"),
    }
}

fn page_size() -> String {
    Command::new("getconf")
        .arg("PAGE_SIZE")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

#[test]
#[ignore = "needs an aarch64 Termux device"]
fn device_fake_root() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }
    let pages = page_size();
    println!("device.page_size={pages}");

    let fixture = Fixture::new();
    let rootfs = fixture.0.join("root");
    fs::create_dir(&rootfs).unwrap();
    fs::create_dir(rootfs.join("etc")).unwrap();
    fs::create_dir(rootfs.join("dev")).unwrap();
    fs::create_dir(rootfs.join("proc")).unwrap();
    fs::write(rootfs.join("etc/hostname"), b"graft-device\n").unwrap();
    install_guest(&rootfs);

    let meta_db = fixture.0.join("meta");
    let sidecar = SidecarIndex::from_records(vec![SidecarRecord::Inode {
        path: "etc/hostname".into(),
        uid: 0,
        gid: 0,
        mode: 0o644,
    }]);
    sidecar.write_atomic(&meta_db).unwrap();

    let status = run(&rootfs, &meta_db, None);
    assert_eq!(status, 0);
    let output = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("fake-root output:\n{output}");
    assert!(output.contains("uid=0\n"), "{output}");
    assert!(output.contains("owner=0:0\n"), "{output}");
    assert!(output.contains("chown=0:0\n"), "{output}");
    assert!(output.contains("chr\n"), "{output}");

    let escape = run(&rootfs, &meta_db, Some("contain"));
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
    let contained = fs::read_to_string(rootfs.join("result")).unwrap();
    assert!(contained.contains("contained\n"), "{contained}");
}
