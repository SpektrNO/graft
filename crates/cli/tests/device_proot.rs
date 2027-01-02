//! Manual device check of the `proot` backend with a real Alpine image.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use backend_proot::ProotBackend;
use oci_core::{
    extract, prepare_container, pull, remove_container, Bind, HostContext, PullOptions, RunOptions,
    Store,
};
use runtime_api::{BindMount, RuntimeBackend, RuntimeSpec};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!("graft-device-{}-{nanos}", std::process::id()));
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

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

#[test]
#[ignore = "needs an aarch64 Termux device with proot and network access"]
fn alpine_sh_and_echo() {
    if !cfg!(target_arch = "aarch64") {
        panic!(
            "this device test needs an aarch64 host because pull only fetches linux/arm64 images"
        );
    }

    if let Err(err) = ProotBackend::default().check_host() {
        panic!("{err}");
    }

    let fixture = Fixture::new();
    let store_root = fixture.0.join("store");
    let pulled = pull(
        "alpine:latest",
        &PullOptions {
            store_root: store_root.clone(),
            registry_base_url: None,
            credentials: None,
        },
    )
    .unwrap();
    let store = Store::open(&store_root).unwrap();
    let image = extract(&store, &pulled.manifest_digest, &pulled.layers).unwrap();

    let out = fixture.0.join("out");
    fs::create_dir(&out).unwrap();
    let options = RunOptions {
        command: Some(strings(&[
            "sh",
            "-c",
            "echo graft-device-ok > /graft-out/echo.txt && id -u > /graft-out/uid.txt && exit 0",
        ])),
        env: strings(&["GRAFT_DEVICE_TEST=1"]),
        binds: vec![Bind {
            host: out.clone(),
            guest: "/graft-out".into(),
        }],
        fake_root: true,
        ..RunOptions::default()
    };
    let container =
        prepare_container(&store, &image, &options, &HostContext::from_process()).unwrap();

    let mut spec = RuntimeSpec {
        rootfs: container.rootfs.clone(),
        entrypoint_argv: container.entrypoint_argv.clone(),
        env: container.env.clone(),
        cwd: container.cwd.clone(),
        binds: container
            .binds
            .iter()
            .map(|bind| BindMount {
                host: bind.host.clone(),
                guest: bind.guest.clone(),
            })
            .collect(),
        fake_root: container.fake_root,
        meta_db: Some(container.meta_db.clone()),
    };

    let backend = ProotBackend::default();
    assert_eq!(backend.exec(&spec), Ok(0));

    assert_eq!(
        fs::read_to_string(out.join("echo.txt")).unwrap(),
        "graft-device-ok\n"
    );
    assert_eq!(fs::read_to_string(out.join("uid.txt")).unwrap(), "0\n");
    // `awk` reports exactly the environment it was started with.
    spec.entrypoint_argv = strings(&[
        "awk",
        r#"BEGIN { for (k in ENVIRON) print k "=" ENVIRON[k] > "/graft-out/env.txt" }"#,
    ]);
    assert_eq!(backend.exec(&spec), Ok(0));
    let env = fs::read_to_string(out.join("env.txt")).unwrap();
    let mut seen: Vec<&str> = env.lines().collect();
    seen.sort_unstable();
    let mut expected: Vec<String> = spec
        .env
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    expected.sort_unstable();
    assert_eq!(seen, expected);

    spec.entrypoint_argv = strings(&["sh", "-c", "exit 7"]);
    assert_eq!(backend.exec(&spec), Ok(7));

    remove_container(&store, &container).unwrap();
}
