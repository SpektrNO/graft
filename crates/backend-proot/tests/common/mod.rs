//! Fixtures shared by the fake-`proot` integration tests.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use backend_proot::{ProotBackend, ProotHost};
use runtime_api::RuntimeSpec;

static IDS: AtomicU32 = AtomicU32::new(0);

/// Serializes writing and running fake scripts so no fork inherits a write handle.
static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

pub fn script_lock() -> MutexGuard<'static, ()> {
    SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Fixture {
    pub base: PathBuf,
    pub spec: RuntimeSpec,
}

impl Fixture {
    pub fn new() -> Self {
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "graft-proot-test-{}-{}",
                std::process::id(),
                IDS.fetch_add(1, Ordering::Relaxed)
            ));
        let rootfs = base.join("rootfs");
        fs::create_dir_all(rootfs.join("usr/bin")).unwrap();
        write_executable(&rootfs.join("usr/bin/env"), "");
        let spec = RuntimeSpec {
            rootfs,
            entrypoint_argv: vec!["sh".into(), "-c".into(), "echo hi".into()],
            env: vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("GUEST_ONLY".into(), "1".into()),
            ],
            cwd: "/root".into(),
            binds: Vec::new(),
            fake_root: true,
            meta_db: None,
        };
        Self { base, spec }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    /// Write a fake `proot` script and return a backend that runs it.
    pub fn fake_proot(&self, body: &str) -> ProotBackend {
        let script = self.path("proot");
        let sh = tool("sh");
        write_executable(&script, &format!("#!{}\n{body}\n", sh.display()));
        self.backend(script, None)
    }

    pub fn backend(&self, proot: PathBuf, no_seccomp: Option<&str>) -> ProotBackend {
        ProotBackend::with_host(ProotHost {
            proot_override: Some(proot),
            tmpdir: Some(self.base.clone()),
            no_seccomp: no_seccomp.map(Into::into),
            ..ProotHost::default()
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn write_executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Find a tool on the test process `PATH`, keeping its original name.
pub fn tool(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| panic!("{}", missing_tool(name)))
}

fn missing_tool(name: &str) -> String {
    match name {
        "sh" => format!("{name} not found on PATH; run `pkg install dash`"),
        "sleep" => format!("{name} not found on PATH; run `pkg install coreutils`"),
        _ => format!("{name} not found on PATH"),
    }
}

/// Quote a path for use inside a shell script.
#[allow(dead_code)]
pub fn quote(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', r"'\''"))
}
