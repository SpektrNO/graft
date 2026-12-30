//! Manual device check of shebang, guest-loader exec, and `/proc/self/exe`.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::PtraceBackend;
use runtime_api::{BindMount, RuntimeBackend, RuntimeSpec};

/// Freestanding dynamic aarch64 guest whose `PT_INTERP` is the musl loader.
const GUEST: &[u8] = include_bytes!("../../backend-ptrace/fixtures/loader_exec_guest");
/// Vendored musl loader named by that guest. MIT; see `MUSL-COPYRIGHT`.
const LOADER: &[u8] = include_bytes!("../../backend-ptrace/fixtures/ld-musl-aarch64.so.1");
/// Path-slice static guest used for the containment regression.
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
                "graft-device-loader-exec-{}-{nanos}",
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

fn install(rootfs: &Path, guest_path: &str, bytes: &[u8]) {
    let out = rootfs.join(guest_path.trim_start_matches('/'));
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).unwrap();
    }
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

fn spec(rootfs: &Path, argv: Vec<String>) -> RuntimeSpec {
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

fn run(rootfs: &Path, argv: Vec<String>) -> i32 {
    let _ = fs::remove_file(rootfs.join("graft-start.log"));
    let _ = fs::remove_file(rootfs.join("graft-guest.log"));
    match PtraceBackend.exec(&spec(rootfs, argv)) {
        Ok(status) => {
            println!("loader-exec status={status}");
            dump_guest_files(rootfs);
            status
        }
        Err(err) => {
            println!("loader-exec error={err}");
            dump_guest_files(rootfs);
            if err.contains("ENOEXEC") || err.contains("errno 8") {
                panic!("loader execve returned ENOEXEC: {err}");
            }
            panic!("native exec failed: {err}");
        }
    }
}

fn dump_guest_files(rootfs: &Path) {
    match fs::read_to_string(rootfs.join("graft-start.log")) {
        Ok(text) => println!("start log:\n{text}"),
        Err(_) => println!("start log: missing (kernel exec or fallback did not run)"),
    }
    match fs::read_to_string(rootfs.join("result")) {
        Ok(text) => println!("guest result:\n{text}"),
        Err(_) => println!("guest result: missing"),
    }
    match fs::read_to_string(rootfs.join("graft-guest.log")) {
        Ok(text) => println!("guest log:\n{text}"),
        Err(_) => println!("guest log: missing (loader did not reach the guest)"),
    }
}

fn page_size() -> String {
    if let Ok(text) = fs::read_to_string("/proc/self/auxv") {
        let _ = text;
    }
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
fn device_loader_exec() {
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

    install(&rootfs, "/lib/ld-musl-aarch64.so.1", LOADER);

    // Static start first: if this also dies with 139, the userspace mapper
    // itself is faulting. If it exits 0, the crash is in the musl loader path.
    install(&rootfs, "/bin/guest", PATH_GUEST);
    let static_status = run(&rootfs, vec!["/bin/guest".into()]);
    println!("static start status={static_status}");
    assert_eq!(static_status, 0, "static userspace/kernel start failed");

    install(&rootfs, "/bin/guest", GUEST);
    let _ = fs::remove_file(rootfs.join("result"));
    let status = run(&rootfs, vec!["/bin/guest".into()]);
    assert_eq!(status, 0);
    let dynamic = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("dynamic output:\n{dynamic}");
    assert!(dynamic.contains("argv0=/bin/guest\n"), "{dynamic}");
    assert!(
        !dynamic.contains("ld-musl-aarch64"),
        "argv0 became the loader path: {dynamic}"
    );
    assert!(dynamic.contains("exe=/bin/guest\n"), "{dynamic}");
    assert!(dynamic.contains("graft-device\n"), "{dynamic}");

    install(&rootfs, "/bin/script", b"#!/bin/guest\n");
    let _ = fs::remove_file(rootfs.join("result"));
    let shebang = run(&rootfs, vec!["/bin/script".into()]);
    println!("shebang exec status={shebang}");
    assert_eq!(shebang, 0);
    let scripted = fs::read_to_string(rootfs.join("result")).unwrap();
    println!("shebang output:\n{scripted}");
    assert!(scripted.contains("exe=/bin/guest\n"), "{scripted}");
    assert!(
        !scripted.contains("argv0=/lib/ld-musl-aarch64.so.1\n"),
        "{scripted}"
    );

    install(&rootfs, "/bin/guest", PATH_GUEST);
    let escape = run(&rootfs, vec!["/bin/guest".into(), "escape".into()]);
    println!("containment exec status={escape}");
    assert_eq!(escape, 0);
}
