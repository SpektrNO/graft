//! Manual device check of pathname Unix sockets, SCM_RIGHTS, and accept.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{BindMount, RuntimeBackend, RuntimeSpec};

/// Freestanding static aarch64 guest for the Unix-socket slice.
const GUEST: &[u8] = include_bytes!("fixtures/unix_guest");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!("graft-device-unix-{}-{nanos}", std::process::id()));
        fs::create_dir(&base).unwrap();
        Self(base)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn install(rootfs: &Path, name: &str, bytes: &[u8]) {
    fs::create_dir_all(rootfs.join("bin")).unwrap();
    let out = rootfs.join(name);
    fs::write(&out, bytes).unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
    let meta = fs::metadata(&out).unwrap();
    let mut c_path = out.as_os_str().as_bytes().to_vec();
    c_path.push(0);
    let executable = unsafe { libc::access(c_path.as_ptr().cast(), libc::X_OK) };
    println!(
        "installed {} bytes={} mode={:o} access_x={}",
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
        fake_root: true,
        meta_db: None,
    }
}

fn run(rootfs: &Path, arg: Option<&str>) -> i32 {
    let _ = fs::remove_file(rootfs.join("result"));
    match PtraceBackend.exec(&spec(rootfs, arg)) {
        Ok(status) => {
            println!("unix exec status={status}");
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
fn device_unix_sockets() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }
    let pages = page_size();
    println!("device.page_size={pages}");

    let fixture = Fixture::new();
    let rootfs = fixture.0.join("root");
    fs::create_dir(&rootfs).unwrap();
    fs::create_dir(rootfs.join("etc")).unwrap();
    fs::create_dir(rootfs.join("tmp")).unwrap();
    fs::create_dir(rootfs.join("proc")).unwrap();
    fs::write(rootfs.join("etc/hostname"), b"graft-device\n").unwrap();
    install(&rootfs, "bin/guest", GUEST);

    let status = run(&rootfs, None);
    assert_eq!(status, 0);
    let output = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("unix output:\n{output}");
    assert!(output.contains("bind-connect\n"), "{output}");
    assert!(output.contains("getsockname\n"), "{output}");
    assert!(output.contains("accept-byte\n"), "{output}");
    assert!(output.contains("scm-open\n"), "{output}");
    assert!(output.contains("abstract\n"), "{output}");
    assert!(output.contains("openat2\n"), "{output}");
    let sock = rootfs.join("tmp/graft.sock");
    assert!(
        sock.exists(),
        "socket node must exist under the rootfs /tmp, not as a host path outside the guest tree"
    );
    let root_prefix = rootfs.to_string_lossy();
    assert!(
        !output.contains(root_prefix.as_ref()),
        "getsockname must not show the host rootfs prefix: {output}"
    );

    let escape = run(&rootfs, Some("contain"));
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
    let contained = fs::read_to_string(rootfs.join("result")).unwrap();
    assert!(contained.contains("contained\n"), "{contained}");
    assert!(contained.contains("bind-miss\n"), "{contained}");
    assert!(
        !Path::new("/system/bin/graft.sock").exists(),
        "bind of a missing guest socket path must not create a host node"
    );
}
