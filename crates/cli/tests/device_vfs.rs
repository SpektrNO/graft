//! Manual device check of dirfd opens, guest `getcwd`, `dup3`, hard links, and `close_range`.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{BindMount, RuntimeBackend, RuntimeSpec};

/// Freestanding static aarch64 guest for the VFS slice.
const GUEST: &[u8] = include_bytes!("fixtures/vfs_guest");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!("graft-device-vfs-{}-{nanos}", std::process::id()));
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
        binds: vec![BindMount {
            host: PathBuf::from("/proc"),
            guest: "/proc".into(),
        }],
        fake_root: false,
        meta_db: None,
    }
}

fn run(rootfs: &Path, arg: Option<&str>) -> i32 {
    let _ = fs::remove_file(rootfs.join("result"));
    match PtraceBackend.exec(&spec(rootfs, arg)) {
        Ok(status) => {
            println!("vfs exec status={status}");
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
fn device_vfs() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }
    let pages = page_size();
    println!("device.page_size={pages}");

    let fixture = Fixture::new();
    let rootfs = fixture.0.join("root");
    fs::create_dir(&rootfs).unwrap();
    fs::create_dir(rootfs.join("etc")).unwrap();
    fs::write(rootfs.join("etc/hostname"), b"graft-device\n").unwrap();
    fs::create_dir(rootfs.join("proc")).unwrap();
    install_guest(&rootfs);

    let status = run(&rootfs, None);
    assert_eq!(status, 0);
    let dirfd = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("dirfd output:\n{dirfd}");
    assert!(dirfd.contains("graft-device\n"), "{dirfd}");
    assert!(dirfd.contains("cwd=/etc\n"), "{dirfd}");
    assert!(dirfd.contains("ok\n"), "{dirfd}");

    let links = run(&rootfs, Some("hardlink"));
    assert_eq!(links, 0);
    let linked = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("hardlink output:\n{linked}");
    assert!(linked.contains("nlink=2\n"), "{linked}");
    assert!(linked.contains("link-bytes\n"), "{linked}");
    assert_eq!(
        fs::read(rootfs.join("etc/hostname.link")).unwrap(),
        b"link-bytes\n"
    );
    assert!(!rootfs.join("etc/hostname").exists());

    let escape = run(&rootfs, Some("escape"));
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
    let contained = fs::read_to_string(rootfs.join("result")).unwrap();
    assert!(contained.contains("contained\n"), "{contained}");

    let closed = run(&rootfs, Some("closerange"));
    assert_eq!(closed, 0);
    let range = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("close_range output:\n{range}");
    assert!(range.contains("ebadf\n"), "{range}");
}
