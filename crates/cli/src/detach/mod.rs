//! Detached containers: `graft run -d`, `ps`, `logs`, `stop`, and `rm`.

pub(crate) mod log;
pub(crate) mod record;
mod supervisor;

use std::io::{self, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use oci_core::{default_store_root, Store};

pub(crate) use log::{LogTail, TailEvent, LOG_CAP};
pub(crate) use record as records;
pub(crate) use supervisor::{start, supervise};

use crate::run::{report, text, to_stderr};
use crate::sys;
use record::{State, Status};

const FOLLOW_POLL: Duration = Duration::from_millis(100);
const STOP_POLL: Duration = Duration::from_millis(20);
const STOP_LIMIT: Duration = Duration::from_secs(15);

/// Open the store if it has detached records and sweep stale ones.
pub(crate) fn open_records(root: &Path) -> Result<Option<Store>, String> {
    if !root.join("detached").is_dir() {
        return Ok(None);
    }
    let store = Store::open(root).map_err(text)?;
    record::sweep(&store, &to_stderr)?;
    Ok(Some(store))
}

fn process_records() -> Result<Option<Store>, String> {
    open_records(&default_store_root().map_err(text)?)
}

fn store_with(id: &str) -> Result<Store, String> {
    process_records()?.ok_or_else(|| record::unknown(id))
}

pub(crate) fn ps(all: bool) -> u8 {
    report((|| {
        let states = match process_records()? {
            Some(store) => record::list(&store)?,
            None => Vec::new(),
        };
        print!("{}", table(&states, all, record::now()));
        Ok(0)
    })())
}

fn table(states: &[State], all: bool, now: u64) -> String {
    let mut rows = vec![["ID", "PID", "STATUS", "UPTIME", "IMAGE"].map(String::from)];
    for state in states {
        let (pid, status, end) = match state.status {
            Status::Running => (state.supervisor_pid.to_string(), "running".to_string(), now),
            Status::Exited if all => (
                "-".to_string(),
                format!("exited({})", state.exit_code.unwrap_or(0)),
                state.finished_at.unwrap_or(state.started_at),
            ),
            Status::Exited => continue,
        };
        rows.push([
            state.id.clone(),
            pid,
            status,
            uptime(end.saturating_sub(state.started_at)),
            state.image.clone(),
        ]);
    }
    let mut widths = [0; 4];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in rows {
        for (width, cell) in widths.iter().zip(&row) {
            out.push_str(&format!("{cell:<width$}  "));
        }
        out.push_str(&row[4]);
        out.push('\n');
    }
    out
}

fn uptime(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

pub(crate) fn logs(id: &str, follow: bool) -> u8 {
    report((|| {
        let store = store_with(id)?;
        record::find(&store, id)?;
        let dir = record::dir(&store, id);
        let mut out = io::stdout().lock();
        let result = if follow {
            follow_log(&dir, &mut out)
        } else {
            log::copy_current(&dir, &mut out)
        };
        match result.and_then(|()| out.flush()) {
            Ok(()) => Ok(0),
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            Err(err) => Err(format!("cannot show the log of container {id}: {err}")),
        }
    })())
}

fn follow_log(dir: &Path, out: &mut impl Write) -> io::Result<()> {
    let mut tail = LogTail::open(dir, LOG_CAP)?;
    loop {
        // Check before reading, so everything written before the end is seen.
        let held = record::is_held(dir).map_err(io::Error::other)?;
        for event in tail.poll(usize::MAX)? {
            match event {
                TailEvent::Bytes(bytes) => out.write_all(&bytes)?,
                TailEvent::Gap => {
                    out.flush()?;
                    to_stderr("graft: warning: some log output was dropped");
                }
            }
        }
        out.flush()?;
        if !held || tail.is_gone() {
            return Ok(());
        }
        thread::sleep(FOLLOW_POLL);
    }
}

/// Send one stop request to the supervisor of `state`.
pub(crate) fn request_stop(dir: &Path, state: &State) -> Result<(), String> {
    let id = &state.id;
    if state.status == Status::Exited || !record::is_held(dir)? {
        return Err(format!("container {id} is not running"));
    }
    if !record::is_alive(state.supervisor_pid, state.supervisor_start) {
        return Err(format!(
            "the supervisor of container {id} is not process {}",
            state.supervisor_pid
        ));
    }
    sys::kill(state.supervisor_pid, sys::SIGTERM)
        .map_err(|err| format!("cannot stop container {id}: {err}"))
}

pub(crate) fn stop(id: &str) -> u8 {
    report((|| {
        let store = store_with(id)?;
        let state = record::find(&store, id)?;
        let dir = record::dir(&store, id);
        request_stop(&dir, &state)?;
        let sent = Instant::now();
        while record::is_held(&dir)? {
            if sent.elapsed() >= STOP_LIMIT {
                if record::is_alive(state.supervisor_pid, state.supervisor_start) {
                    let _ = sys::kill(state.supervisor_pid, sys::SIGKILL);
                }
                record::kill_backend(&state);
                let killed = Instant::now();
                while record::is_held(&dir)? && killed.elapsed() < Duration::from_secs(2) {
                    thread::sleep(STOP_POLL);
                }
                record::sweep(&store, &to_stderr)?;
                return Err(format!(
                    "container {id} did not stop within {} seconds and was killed",
                    STOP_LIMIT.as_secs()
                ));
            }
            thread::sleep(STOP_POLL);
        }
        println!("{id}");
        Ok(0)
    })())
}

pub(crate) fn rm(id: &str) -> u8 {
    report((|| {
        let store = store_with(id)?;
        record::remove(&store, id)?;
        println!("{id}");
        Ok(0)
    })())
}

#[cfg(test)]
mod tests {
    use super::record::tests::{publish, sample, ID};
    use super::*;
    use crate::run::common::{script_lock, Fixture};

    #[test]
    fn table_lists_running_and_finished_records() {
        assert_eq!(table(&[], false, 0), "ID  PID  STATUS  UPTIME  IMAGE\n");
        let mut running = sample(ID);
        running.supervisor_pid = 12345;
        running.started_at = 1000;
        let mut done = sample("000000000001");
        done.started_at = 1000;
        done.status = Status::Exited;
        done.exit_code = Some(7);
        done.finished_at = Some(1030);
        let states = [running, done];
        assert_eq!(
            table(&states, false, 1120),
            "ID            PID    STATUS   UPTIME  IMAGE\n\
             3f9a1c0b7d2e  12345  running  2m      alpine\n"
        );
        let all = table(&states, true, 1120);
        assert!(
            all.contains("000000000001  -      exited(7)  30s     alpine"),
            "{all}"
        );
    }

    #[test]
    fn uptime_uses_the_largest_whole_unit() {
        assert_eq!(uptime(0), "0s");
        assert_eq!(uptime(59), "59s");
        assert_eq!(uptime(60), "1m");
        assert_eq!(uptime(3599), "59m");
        assert_eq!(uptime(3600), "1h");
        assert_eq!(uptime(86400 * 3), "3d");
    }

    #[test]
    fn stop_refuses_a_reused_process_id() {
        let _lock = script_lock();
        let f = Fixture::new();
        let store = Store::open(f.store()).unwrap();
        let mut state = sample(ID);
        // This test process would die if the signal were sent.
        state.supervisor_start += 1;
        let (dir, lock) = publish(&store, &state);
        let err = request_stop(&dir, &state).unwrap_err();
        assert!(err.contains("is not process"), "{err}");
        drop(lock);
        let err = request_stop(&dir, &state).unwrap_err();
        assert!(err.contains("is not running"), "{err}");
    }
}
