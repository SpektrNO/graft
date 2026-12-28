//! Detached container records under `<store>/detached/`.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oci_core::{remove_container_id, Store};
use serde::{Deserialize, Serialize};

use crate::args::is_id;
use crate::run::{text, Messages};
use crate::sys::{self, Lock};

pub(crate) const VERSION: u32 = 1;
const STATE: &str = "state.json";
const LOCK: &str = "lock";
const CLEANUP: &str = ".cleanup";
const BACKEND_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Running,
    Exited,
}

/// The contents of `state.json`. Holds no environment and no credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct State {
    pub(crate) version: u32,
    pub(crate) id: String,
    pub(crate) container_id: String,
    pub(crate) image: String,
    pub(crate) command: Vec<String>,
    pub(crate) supervisor_pid: u32,
    pub(crate) supervisor_start: u64,
    pub(crate) backend_pid: u32,
    pub(crate) backend_start: u64,
    pub(crate) started_at: u64,
    pub(crate) status: Status,
    pub(crate) exit_code: Option<u8>,
    pub(crate) finished_at: Option<u64>,
    pub(crate) error: Option<String>,
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Create `<store>/detached/` unless it exists.
pub(crate) fn create_root(store: &Store) -> Result<(), String> {
    let root = store.detached_dir();
    match private_dir(&root) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists && root.is_dir() => Ok(()),
        Err(err) => Err(format!("cannot create {}: {err}", root.display())),
    }
}

pub(crate) fn dir(store: &Store, id: &str) -> PathBuf {
    store.detached_dir().join(id)
}

/// Create the lock file of a new record and hold it exclusively.
pub(crate) fn hold_lock(dir: &Path) -> io::Result<File> {
    let file = private_file(&dir.join(LOCK))?;
    sys::flock(&file, Lock::Exclusive, true)?;
    Ok(file)
}

/// Whether a supervisor holds the record's lock. A missing lock is free.
pub(crate) fn is_held(dir: &Path) -> Result<bool, String> {
    let path = dir.join(LOCK);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot open {}: {err}", path.display())),
    };
    let free = sys::flock(&file, Lock::Shared, false)
        .map_err(|err| format!("cannot lock {}: {err}", path.display()))?;
    Ok(!free)
}

/// Take the record's lock exclusively, waiting out brief probes by readers.
fn claim(dir: &Path) -> Result<Option<Option<File>>, String> {
    let path = dir.join(LOCK);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Some(None)),
        Err(err) => return Err(format!("cannot open {}: {err}", path.display())),
    };
    for _ in 0..50 {
        if sys::flock(&file, Lock::Exclusive, false)
            .map_err(|err| format!("cannot lock {}: {err}", path.display()))?
        {
            return Ok(Some(Some(file)));
        }
        if is_held(dir)? {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(2));
    }
    Err(format!("cannot lock {}", path.display()))
}

fn cleanup_lock(store: &Store) -> Result<File, String> {
    let path = store.detached_dir().join(CLEANUP);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(|err| format!("cannot open {}: {err}", path.display()))?;
    sys::flock(&file, Lock::Exclusive, true)
        .map_err(|err| format!("cannot lock {}: {err}", path.display()))?;
    Ok(file)
}

/// Replace `state.json` atomically.
pub(crate) fn write(dir: &Path, state: &State) -> Result<(), String> {
    let tmp = dir.join(".state.json.tmp");
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut file = private_file(&tmp)?;
        let mut body = serde_json::to_vec_pretty(state)?;
        body.push(b'\n');
        file.write_all(&body)?;
        drop(file);
        fs::rename(&tmp, dir.join(STATE))
    })();
    result.map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write the record of container {}: {err}", state.id)
    })
}

pub(crate) fn read(dir: &Path, id: &str) -> Result<State, String> {
    let body = fs::read(dir.join(STATE)).map_err(text)?;
    let state: State = serde_json::from_slice(&body).map_err(text)?;
    if state.version != VERSION {
        return Err(format!("unknown record version {}", state.version));
    }
    if state.id != id {
        return Err(format!("record names container {}", state.id));
    }
    let mut parts = Path::new(&state.container_id).components();
    let single = matches!(parts.next(), Some(Component::Normal(name)) if name == state.container_id.as_str())
        && parts.next().is_none();
    if !single {
        return Err("invalid container_id".into());
    }
    Ok(state)
}

fn exists(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())
}

/// Read the record of `id`, failing when there is none.
pub(crate) fn find(store: &Store, id: &str) -> Result<State, String> {
    let dir = dir(store, id);
    if !is_id(id) || !exists(&dir) {
        return Err(unknown(id));
    }
    read(&dir, id).map_err(|err| format!("cannot read the record of container {id}: {err}"))
}

pub(crate) fn unknown(id: &str) -> String {
    format!("no such container {id}")
}

fn ids(store: &Store) -> Result<Vec<String>, String> {
    let root = store.detached_dir();
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("cannot list {}: {err}", root.display())),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(text)?;
        if let Some(name) = entry.file_name().to_str() {
            if is_id(name) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                ids.push(name.to_string());
            }
        }
    }
    Ok(ids)
}

/// Every readable record, oldest first.
pub(crate) fn list(store: &Store) -> Result<Vec<State>, String> {
    let mut states: Vec<State> = ids(store)?
        .iter()
        .filter_map(|id| read(&dir(store, id), id).ok())
        .collect();
    states.sort_by(|a, b| (a.started_at, &a.id).cmp(&(b.started_at, &b.id)));
    Ok(states)
}

/// Remove records whose supervisor died without recording an exit.
pub(crate) fn sweep(store: &Store, messages: Messages<'_>) -> Result<(), String> {
    if !store.detached_dir().is_dir() {
        return Ok(());
    }
    let _cleanup = cleanup_lock(store)?;
    for id in ids(store)? {
        let dir = dir(store, &id);
        if is_held(&dir)? {
            continue;
        }
        let Some(_claim) = claim(&dir)? else {
            continue;
        };
        let state = read(&dir, &id);
        if let Ok(state) = &state {
            if state.status == Status::Exited {
                continue;
            }
            kill_backend(state);
            let container = store.container_dir(&state.container_id);
            if fs::symlink_metadata(&container).is_ok() {
                if let Err(err) = remove_container_id(store, &state.container_id) {
                    messages(&format!(
                        "graft: warning: cannot clean up stale container {id}: {err}"
                    ));
                    continue;
                }
            }
        }
        fs::remove_dir_all(&dir)
            .map_err(|err| format!("cannot remove stale container {id}: {err}"))?;
        messages(&format!("graft: warning: removed stale container {id}"));
    }
    Ok(())
}

/// Kill the recorded backend's process group if that backend is still alive.
pub(crate) fn kill_backend(state: &State) {
    if !is_alive(state.backend_pid, state.backend_start) {
        return;
    }
    let _ = sys::kill_group(state.backend_pid, sys::SIGKILL);
    let start = Instant::now();
    while is_alive(state.backend_pid, state.backend_start) && start.elapsed() < BACKEND_WAIT {
        thread::sleep(Duration::from_millis(10));
    }
}

/// Delete a finished record.
pub(crate) fn remove(store: &Store, id: &str) -> Result<(), String> {
    let dir = dir(store, id);
    if !exists(&dir) {
        return Err(unknown(id));
    }
    let _cleanup = cleanup_lock(store)?;
    let state = find(store, id)?;
    let running = || format!("container {id} is running; stop it first");
    if is_held(&dir)? || state.status == Status::Running {
        return Err(running());
    }
    let Some(_claim) = claim(&dir)? else {
        return Err(running());
    };
    fs::remove_dir_all(&dir).map_err(|err| format!("cannot remove container {id}: {err}"))
}

/// The start time of `pid` in clock ticks since boot, or `None` when the
/// process is gone or a zombie.
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_start(&stat, false)
}

/// The start time of a child that has not been reaped, even if it has exited.
pub(crate) fn child_start_time(pid: u32) -> Option<u64> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    parse_start(&stat, true)
}

/// Read field 22 of `/proc/<pid>/stat`.
fn parse_start(stat: &[u8], allow_zombie: bool) -> Option<u64> {
    let close = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[close + 1..]).ok()?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if !allow_zombie && matches!(*fields.first()?, "Z" | "X") {
        return None;
    }
    fields.get(19)?.parse().ok()
}

pub(crate) fn is_alive(pid: u32, start: u64) -> bool {
    pid > 1 && start_time(pid) == Some(start)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::run::common::Fixture;

    pub(crate) const ID: &str = "3f9a1c0b7d2e";

    pub(crate) fn sample(id: &str) -> State {
        let pid = std::process::id();
        State {
            version: VERSION,
            id: id.into(),
            container_id: "1-2-3".into(),
            image: "alpine".into(),
            command: vec!["sh".into()],
            supervisor_pid: pid,
            supervisor_start: start_time(pid).unwrap(),
            backend_pid: pid,
            backend_start: 0,
            started_at: now(),
            status: Status::Running,
            exit_code: None,
            finished_at: None,
            error: None,
        }
    }

    /// Publish a record and return its directory and held lock.
    pub(crate) fn publish(store: &Store, state: &State) -> (PathBuf, File) {
        create_root(store).unwrap();
        let dir = dir(store, &state.id);
        private_dir(&dir).unwrap();
        let lock = hold_lock(&dir).unwrap();
        write(&dir, state).unwrap();
        (dir, lock)
    }

    fn sweep_messages(store: &Store) -> Vec<String> {
        let seen = std::sync::Mutex::new(Vec::new());
        sweep(store, &|m| seen.lock().unwrap().push(m.to_string())).unwrap();
        seen.into_inner().unwrap()
    }

    #[test]
    fn records_round_trip_with_private_modes() {
        let f = Fixture::new();
        let store = Store::open(f.store()).unwrap();
        let state = sample(ID);
        let (dir, _lock) = publish(&store, &state);
        assert_eq!(find(&store, ID).unwrap(), state);
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.detached_dir()), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(STATE)), 0o600);
        assert_eq!(mode(&dir.join(LOCK)), 0o600);
        let body = fs::read_to_string(dir.join(STATE)).unwrap();
        assert!(body.contains("\"status\": \"running\""), "{body}");
        assert!(body.contains("\"exit_code\": null"), "{body}");
        assert!(find(&store, "000000000000")
            .unwrap_err()
            .contains("no such"));
    }

    #[test]
    fn liveness_follows_the_lock() {
        let _serial = crate::run::common::script_lock();
        let f = Fixture::new();
        let store = Store::open(f.store()).unwrap();
        let (dir, lock) = publish(&store, &sample(ID));
        assert!(is_held(&dir).unwrap());
        assert!(sweep_messages(&store).is_empty());
        assert!(remove(&store, ID).unwrap_err().contains("is running"));
        drop(lock);
        // Another reader's shared probe does not look like a supervisor.
        let probe = File::open(dir.join(LOCK)).unwrap();
        assert!(sys::flock(&probe, Lock::Shared, false).unwrap());
        assert!(!is_held(&dir).unwrap());
    }

    #[test]
    fn sweep_removes_only_stale_records() {
        let _serial = crate::run::common::script_lock();
        let f = Fixture::new();
        let store = Store::open(f.store()).unwrap();
        assert!(sweep_messages(&store).is_empty());
        assert!(!store.detached_dir().exists());

        fs::create_dir_all(store.container_dir("1-2-3")).unwrap();
        fs::create_dir_all(store.container_dir("other")).unwrap();
        let (stale, _) = publish(&store, &sample(ID));

        let mut done = sample("000000000001");
        done.status = Status::Exited;
        done.exit_code = Some(0);
        let (finished, _) = publish(&store, &done);

        let mut escape = sample("000000000002");
        escape.container_id = "../containers/other".into();
        let (bad, _) = publish(&store, &escape);
        fs::create_dir(store.detached_dir().join("notes")).unwrap();

        let mut messages = sweep_messages(&store);
        messages.sort();
        assert_eq!(
            messages,
            [
                "graft: warning: removed stale container 000000000002",
                "graft: warning: removed stale container 3f9a1c0b7d2e",
            ]
        );
        assert!(!stale.exists() && !bad.exists() && finished.exists());
        assert!(!store.container_dir("1-2-3").exists());
        assert!(store.container_dir("other").exists());
        assert!(store.detached_dir().join("notes").exists());

        remove(&store, &done.id).unwrap();
        assert!(!finished.exists());
    }

    #[test]
    fn failed_container_removal_keeps_the_record() {
        let _serial = crate::run::common::script_lock();
        let f = Fixture::new();
        let store = Store::open(f.store()).unwrap();
        fs::create_dir_all(store.containers_dir()).unwrap();
        fs::write(store.container_dir("1-2-3"), b"").unwrap();
        let (dir, _) = publish(&store, &sample(ID));
        let messages = sweep_messages(&store);
        assert_eq!(messages.len(), 1);
        assert!(messages[0].contains("cannot clean up"), "{messages:?}");
        assert!(dir.exists());
        fs::remove_file(store.container_dir("1-2-3")).unwrap();
        assert_eq!(sweep_messages(&store).len(), 1);
        assert!(!dir.exists());
    }

    #[test]
    fn start_times_are_parsed_after_the_name() {
        let stat = b"42 (a) b) S 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9876 0 0";
        assert_eq!(parse_start(stat, false), Some(9876));
        let zombie = b"42 (a) Z 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 9876 0 0";
        assert_eq!(parse_start(zombie, false), None);
        assert_eq!(parse_start(zombie, true), Some(9876));
        assert_eq!(parse_start(b"garbage", false), None);
        let pid = std::process::id();
        let start = start_time(pid).unwrap();
        assert!(is_alive(pid, start));
        assert!(!is_alive(pid, start + 1));
    }
}
