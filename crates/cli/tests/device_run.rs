//! Manual device check of the Phase 1 exit through `graft run`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!("graft-device-run-{}-{nanos}", std::process::id()));
        fs::create_dir(&base).unwrap();
        Self(base)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unlock_tree(&self.0);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Restore owner access on directories without following symlinks.
fn unlock_tree(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mode = meta.permissions().mode() | 0o700;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            unlock_tree(&entry.path());
        }
    }
}

const SCRIPT: &str = "set -e
cat /data/input.txt > /data/readback.txt
apk add --no-cache curl
nslookup dl-cdn.alpinelinux.org > /data/dns.txt
curl -fsS -o /dev/null -w '%{http_code}' https://dl-cdn.alpinelinux.org/alpine/ > /data/tls.txt
echo done > /data/done.txt
";

/// Run `graft` against `store` and return its status and captured stderr.
fn graft(store: &Path, args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_graft"))
        .env("GRAFT_STORE", store)
        .env_remove("GRAFT_REGISTRY_USER")
        .env_remove("GRAFT_REGISTRY_PASSWORD")
        .env_remove("GRAFT_REGISTRY_HOST")
        .args(args)
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
#[ignore = "needs an aarch64 Termux device with proot and network access"]
fn phase1_exit() {
    if !cfg!(target_arch = "aarch64") {
        panic!(
            "this device test needs an aarch64 host because pull only fetches linux/arm64 images"
        );
    }

    let fixture = Fixture::new();
    let data = fixture.0.join("data");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("input.txt"), "graft-bind-ok\n").unwrap();
    let store = fixture.0.join("store");
    let bind = format!("{}:/data", data.display());

    let (status, stderr) = graft(
        &store,
        &[
            "run",
            "--rm",
            "-v",
            &bind,
            "alpine:latest",
            "sh",
            "-c",
            SCRIPT,
        ],
    );
    assert_eq!(status, Some(0), "graft run failed:\n{stderr}");

    let read = |name: &str| fs::read_to_string(data.join(name)).unwrap();
    assert_eq!(read("readback.txt"), "graft-bind-ok\n");
    let dns = read("dns.txt");
    assert!(dns.contains("Name:"), "{dns}");
    assert_eq!(read("tls.txt"), "200");
    assert!(data.join("done.txt").exists());

    assert_eq!(fs::read_dir(store.join("containers")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(store.join("refs/sha256")).unwrap().count(), 1);

    let (status, stderr) = graft(&store, &["run", "alpine:latest", "sh", "-c", "exit 7"]);
    assert_eq!(status, Some(7), "{stderr}");
    assert!(!stderr.contains("graft: pulling"), "{stderr}");
}
