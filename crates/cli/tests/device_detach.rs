//! Manual device check of a detached server through `graft run -d`.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

const IMAGE: &str = "stefanprodan/podinfo:latest";
const DEADLINE: Duration = Duration::from_secs(60);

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
                "graft-device-detach-{}-{nanos}",
                std::process::id()
            ));
        fs::create_dir(&base).unwrap();
        Self(base)
    }

    fn store(&self) -> PathBuf {
        self.0.join("store")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(entries) = fs::read_dir(self.store().join("detached")) {
            for entry in entries.flatten() {
                let Ok(body) = fs::read(entry.path().join("state.json")) else {
                    continue;
                };
                let Ok(state) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                let (pid, start) = process(&state, "supervisor");
                if alive(pid, start) {
                    kill(pid as i32);
                }
                let (pid, start) = process(&state, "backend");
                if alive(pid, start) {
                    kill(-(pid as i32));
                }
            }
        }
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

fn kill(pid: i32) {
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

fn graft(store: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_graft"))
        .env("GRAFT_STORE", store)
        .env_remove("GRAFT_REGISTRY_USER")
        .env_remove("GRAFT_REGISTRY_PASSWORD")
        .env_remove("GRAFT_REGISTRY_HOST")
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "graft {args:?} failed:\n{stderr}"
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn record(store: &Path, id: &str) -> PathBuf {
    store.join("detached").join(id)
}

fn state(store: &Path, id: &str) -> Value {
    serde_json::from_slice(&fs::read(record(store, id).join("state.json")).unwrap()).unwrap()
}

fn process(state: &Value, name: &str) -> (u32, u64) {
    (
        state[format!("{name}_pid")].as_u64().unwrap() as u32,
        state[format!("{name}_start")].as_u64().unwrap(),
    )
}

fn stat(pid: u32) -> Option<Vec<String>> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &text[text.rfind(')')? + 1..];
    Some(rest.split_whitespace().map(str::to_string).collect())
}

fn alive(pid: u32, start: u64) -> bool {
    pid > 1 && stat(pid).is_some_and(|f| f[0] != "Z" && f[0] != "X" && f[19] == start.to_string())
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(200));
    }
}

fn answers() -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], 9898));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_secs(1)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    if stream
        .write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    response.starts_with(b"HTTP/1.")
}

fn containers(store: &Path) -> usize {
    fs::read_dir(store.join("containers")).map_or(0, |entries| entries.count())
}

#[test]
#[ignore = "needs an aarch64 Termux device with proot and network access"]
fn detached_server() {
    if !cfg!(target_arch = "aarch64") {
        panic!(
            "this device test needs an aarch64 host because pull only fetches linux/arm64 images"
        );
    }
    assert!(!answers(), "port 9898 is already in use");

    let fixture = Fixture::new();
    let store = fixture.store();

    let id = graft(&store, &["run", "-d", IMAGE]).trim().to_string();
    assert_eq!(id.len(), 12, "{id:?}");
    assert!(graft(&store, &["ps"]).contains(&id));
    let (supervisor, _) = process(&state(&store, &id), "supervisor");
    assert_eq!(stat(supervisor).unwrap()[3], supervisor.to_string());

    wait_until("podinfo on 127.0.0.1:9898", answers);
    wait_until("log output", || !graft(&store, &["logs", &id]).is_empty());

    graft(&store, &["stop", &id]);
    assert!(!graft(&store, &["ps"]).contains(&id));
    let all = graft(&store, &["ps", "-a"]);
    let row = all.lines().find(|line| line.contains(&id)).unwrap();
    assert!(row.contains("exited("), "{all}");
    assert_eq!(containers(&store), 0);

    graft(&store, &["rm", &id]);
    assert!(!record(&store, &id).exists());

    let id = graft(&store, &["run", "-d", IMAGE]).trim().to_string();
    wait_until("the second podinfo", answers);
    let current = state(&store, &id);
    let (supervisor, _) = process(&current, "supervisor");
    let (proot, proot_start) = process(&current, "backend");
    kill(supervisor as i32);
    wait_until("proot to end", || !alive(proot, proot_start));
    assert!(!graft(&store, &["ps"]).contains(&id));
    assert!(!record(&store, &id).exists());
    assert_eq!(containers(&store), 0);
}
