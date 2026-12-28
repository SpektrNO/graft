//! Host tests of detached containers through the built `graft` binary.

mod common;

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::{fifo, launch, own_sleep, quote, script_lock, tool, FakeRegistry, Fixture, Image};
use oci_core::{pull_and_record, PullOptions};
use serde_json::Value;

const IMAGE: &str = "example.com/test/app:latest";
const DEADLINE: Duration = Duration::from_secs(20);

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Fields of `/proc/<pid>/stat` after the command name.
fn stat(pid: u32) -> Option<Vec<String>> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &text[text.rfind(')')? + 1..];
    Some(rest.split_whitespace().map(str::to_string).collect())
}

fn alive(pid: u32, start: u64) -> bool {
    stat(pid).is_some_and(|f| f[0] != "Z" && f[0] != "X" && f[19] == start.to_string())
}

fn signal(pid: i32, signal: i32) {
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(pid, signal) };
}

/// A fixture whose detached processes are killed when it is dropped.
struct Setup {
    f: Fixture,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let Ok(entries) = fs::read_dir(self.f.store().join("detached")) else {
            return;
        };
        for entry in entries.flatten() {
            let Some(state) = read_state(&entry.path()) else {
                continue;
            };
            for (pid, start, group) in [
                ("supervisor_pid", "supervisor_start", false),
                ("backend_pid", "backend_start", true),
            ] {
                let (Some(pid), Some(start)) = (state[pid].as_u64(), state[start].as_u64()) else {
                    continue;
                };
                let pid = pid as u32;
                if pid > 1 && alive(pid, start) {
                    let target = if group { -(pid as i32) } else { pid as i32 };
                    signal(target, libc::SIGKILL);
                }
            }
        }
    }
}

fn read_state(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(dir.join("state.json")).ok()?).ok()
}

impl Setup {
    fn empty() -> Self {
        Self { f: Fixture::new() }
    }

    fn new() -> Self {
        Self::with(Image::new())
    }

    fn with(image: Image) -> Self {
        let s = Self::empty();
        let registry = FakeRegistry::start(image);
        pull_and_record(
            IMAGE,
            &PullOptions {
                store_root: s.f.store(),
                registry_base_url: Some(registry.base_url.clone()),
                credentials: None,
            },
        )
        .unwrap();
        s
    }

    fn graft(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_graft"));
        command
            .env("GRAFT_STORE", self.f.store())
            .env("PREFIX", self.f.prefix())
            .env("PATH", self.f.prefix().join("bin"))
            .env("TMPDIR", &self.f.base)
            .env_remove("GRAFT_DNS_FALLBACK")
            .env_remove("GRAFT_PROOT_NO_SECCOMP")
            .env_remove("GRAFT_REGISTRY_USER")
            .env_remove("GRAFT_REGISTRY_PASSWORD")
            .env_remove("GRAFT_REGISTRY_HOST")
            .env_remove("TERM");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = self.graft();
        command.args(args);
        finish(command)
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert_eq!(output.status, 0, "{args:?}: {}", output.stderr);
        output.stdout
    }

    fn start(&self) -> String {
        started(self.run(&["run", "-d", IMAGE]))
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.f.store().join("detached").join(id)
    }

    fn state(&self, id: &str) -> Value {
        read_state(&self.dir(id)).unwrap()
    }

    fn supervisor(&self, id: &str) -> (u32, u64) {
        let state = self.state(id);
        (
            state["supervisor_pid"].as_u64().unwrap() as u32,
            state["supervisor_start"].as_u64().unwrap(),
        )
    }

    fn backend(&self, id: &str) -> (u32, u64) {
        let state = self.state(id);
        (
            state["backend_pid"].as_u64().unwrap() as u32,
            state["backend_start"].as_u64().unwrap(),
        )
    }

    fn records(&self) -> usize {
        fs::read_dir(self.f.store().join("detached")).map_or(0, |entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().unwrap().is_dir())
                .count()
        })
    }

    fn log(&self, id: &str) -> String {
        String::from_utf8_lossy(&fs::read(self.dir(id).join("log")).unwrap_or_default())
            .into_owned()
    }

    fn wait_log(&self, id: &str, text: &str) {
        wait_until(text, || self.log(id).contains(text).then_some(()));
    }

    fn wait_exit(&self, id: &str) -> Value {
        let (pid, start) = self.supervisor(id);
        wait_until("the supervisor to exit", || {
            (!alive(pid, start)).then_some(())
        });
        self.state(id)
    }

    /// A fake `proot` that prints a line and blocks on a FIFO.
    fn serving(&self) -> PathBuf {
        let path = self.f.path("fifo");
        fifo(&path);
        self.f.fake_proot_body(&format!(
            "echo serving\nread line < {}\nexit 0",
            quote(&path)
        ));
        path
    }

    /// A fake `proot` that runs a separate `sleep` as its guest.
    fn guest(&self, trap: &str) -> PathBuf {
        let sleep = own_sleep(&self.f);
        self.f.fake_proot_body(&format!(
            "{trap}\necho serving\n{} 30\nexit $?",
            launch(&sleep)
        ));
        sleep
    }

    fn wait_guest(&self, id: &str, sleep: &Path) -> u32 {
        let (proot, _) = self.backend(id);
        let sleep = fs::canonicalize(sleep).unwrap();
        wait_until("the fake guest", || {
            fs::read_dir("/proc").unwrap().flatten().find_map(|entry| {
                let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
                let fields = stat(pid)?;
                if fields[1] != proot.to_string() {
                    return None;
                }
                let exe = fs::read_link(entry.path().join("exe")).ok()?;
                (exe == sleep || fs::canonicalize(&exe).ok()? == sleep).then_some(pid)
            })
        })
    }

    fn assert_clean(&self) {
        assert_eq!(self.records(), 0);
        assert_eq!(self.f.containers(), 0);
        let staged = fs::read_dir(self.f.store().join("tmp")).map_or(0, |e| e.count());
        assert_eq!(staged, 0);
    }
}

/// Run `command` to completion, failing instead of hanging.
fn finish(mut command: Command) -> Output {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(command.output());
    });
    let output = receiver
        .recv_timeout(DEADLINE)
        .expect("graft returned in time")
        .unwrap();
    Output {
        status: output.status.code().expect("graft exited normally"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn started(output: Output) -> String {
    assert_eq!(output.status, 0, "{}", output.stderr);
    let id = output.stdout.strip_suffix('\n').unwrap().to_string();
    assert_eq!(id.len(), 12, "{id:?}");
    assert!(id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    id
}

fn assert_failure(output: &Output) {
    assert_eq!(output.status, 125, "{}", output.stderr);
    assert!(output.stderr.starts_with("graft: "), "{}", output.stderr);
    assert_eq!(output.stdout, "");
}

fn release(fifo: &Path) {
    wait_until("the FIFO reader", || {
        OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .ok()
    });
}

#[test]
fn usage_errors_and_help() {
    let _lock = script_lock();
    let s = Setup::empty();
    let id = "3f9a1c0b7d2e";
    for command in ["ps", "logs", "stop", "rm"] {
        let output = s.run(&[command, "--help"]);
        assert_eq!(output.status, 0);
        assert!(output.stdout.contains(&format!("graft {command}")));
        assert!(!output.stdout.contains("__supervise"));
    }
    for command in ["logs", "stop", "rm"] {
        assert_failure(&s.run(&[command]));
        assert_failure(&s.run(&[command, "bad"]));
        assert_failure(&s.run(&[command, id, id]));
        let output = s.run(&[command, id]);
        assert_failure(&output);
        assert!(
            output.stderr.contains("no such container"),
            "{}",
            output.stderr
        );
    }
    assert_failure(&s.run(&["ps", "extra"]));
    assert_failure(&s.run(&["tui", "--attach", "../x"]));
    assert!(!s.f.store().exists());
}

#[test]
fn ps_on_a_missing_store_creates_nothing() {
    let _lock = script_lock();
    let s = Setup::empty();
    let out = s.ok(&["ps"]);
    assert_eq!(out.lines().count(), 1);
    assert!(out.starts_with("ID"));
    assert!(!s.f.store().exists());
}

#[test]
fn start_returns_an_id_and_leaves_a_session_leader() {
    let _lock = script_lock();
    let s = Setup::new();
    let path = s.serving();
    let id = s.start();
    s.wait_log(&id, "serving");

    let (pid, start) = s.supervisor(&id);
    assert!(alive(pid, start));
    assert_eq!(stat(pid).unwrap()[3], pid.to_string());
    let state = s.state(&id);
    assert_eq!(state["version"], 1);
    assert_eq!(state["id"], id.as_str());
    assert_eq!(state["image"], IMAGE);
    assert_eq!(state["status"], "running");
    assert_eq!(state["command"], serde_json::json!(["sh", "-c", "true"]));
    assert!(state["exit_code"].is_null());
    assert_eq!(s.f.containers(), 1);

    // The supervisor keeps no descriptor of the launcher.
    for fd in 0..3 {
        let target = fs::read_link(format!("/proc/{pid}/fd/{fd}")).unwrap();
        assert_eq!(target, Path::new("/dev/null"));
    }
    let (proot, _) = s.backend(&id);
    let lock = s.dir(&id).join("lock");
    for entry in fs::read_dir(format!("/proc/{proot}/fd")).unwrap().flatten() {
        assert_ne!(fs::read_link(entry.path()).ok().as_ref(), Some(&lock));
    }

    let ps = s.ok(&["ps"]);
    assert!(ps.contains(&id) && ps.contains(&pid.to_string()), "{ps}");
    let refused = s.run(&["rm", &id]);
    assert_failure(&refused);
    assert!(refused.stderr.contains("is running; stop it first"));

    release(&path);
    assert_eq!(s.wait_exit(&id)["status"], "exited");
    assert_eq!(s.ok(&["rm", &id]), format!("{id}\n"));
    s.assert_clean();
}

#[test]
fn startup_errors_leave_nothing() {
    let _lock = script_lock();
    let s = Setup::empty();
    let output = s.run(&["run", "-d", IMAGE]);
    assert_failure(&output);
    assert!(output.stderr.contains("pkg install proot"));
    assert!(!s.f.store().exists());

    s.f.fake_proot(0);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut command = s.graft();
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env_remove(name);
    }
    command.args(["run", "-d", &format!("127.0.0.1:{port}/test/app")]);
    let output = finish(command);
    assert_failure(&output);
    assert!(
        output.stderr.contains("graft: transport error"),
        "{}",
        output.stderr
    );
    s.assert_clean();

    for image in [
        Image::build("usr/bin/env", "{}"),
        Image::build("usr/bin/other", r#"{"Cmd":["sh"]}"#),
    ] {
        let s = Setup::with(image);
        s.f.fake_proot(0);
        assert_failure(&s.run(&["run", "-d", IMAGE]));
        assert!(!s.f.was_run());
        s.assert_clean();
    }
}

#[test]
fn container_outlives_the_launchers_process_group() {
    let _lock = script_lock();
    let s = Setup::new();
    s.serving();
    let mut leader = Command::new(tool("sleep"));
    leader.arg("30").process_group(0);
    // SAFETY: signal is async-signal-safe.
    unsafe {
        leader.pre_exec(|| {
            // Termux starts every program with SIGHUP ignored.
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            Ok(())
        });
    }
    let mut leader = leader.spawn().unwrap();
    let group = leader.id() as i32;
    let mut command = s.graft();
    command.args(["run", "-d", IMAGE]).process_group(group);
    let id = started(finish(command));
    s.wait_log(&id, "serving");

    signal(-group, libc::SIGHUP);
    leader.wait().unwrap();
    let (pid, start) = s.supervisor(&id);
    assert!(alive(pid, start));
    assert_eq!(s.state(&id)["status"], "running");
    assert!(s.ok(&["ps"]).contains(&id));
}

#[test]
fn abandoned_start_leaves_nothing() {
    let _lock = script_lock();
    let image = Image::new();
    let s = Setup::with(image.clone());
    s.f.fake_proot(0);
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.shutdown(std::net::Shutdown::Both).unwrap();
    drop(ours);
    let status = s
        .graft()
        .args([
            "__supervise",
            "3f9a1c0b7d2e",
            &image.digest().as_str(),
            IMAGE,
        ])
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(125));
    assert!(!s.f.was_run());
    assert!(s.f.store().join("containers").is_dir());
    s.assert_clean();
}

#[test]
fn registry_credentials_stay_with_the_launcher() {
    let _lock = script_lock();
    let s = Setup::new();
    let path = s.f.path("fifo");
    fifo(&path);
    s.f.fake_proot_body(&format!(
        "export -p > {}\necho serving\nread line < {}",
        quote(&s.f.path("env")),
        quote(&path)
    ));
    let mut command = s.graft();
    command
        .env("GRAFT_REGISTRY_USER", "alice")
        .env("GRAFT_REGISTRY_PASSWORD", "s3cret-pass")
        .env("GRAFT_REGISTRY_HOST", "example.com")
        .args(["run", "-d", IMAGE]);
    let id = started(finish(command));
    s.wait_log(&id, "serving");

    let (pid, _) = s.supervisor(&id);
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
    let environ = String::from_utf8_lossy(&environ).into_owned();
    assert!(environ.contains("GRAFT_STORE="), "{environ}");
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
    let seen = [
        environ,
        String::from_utf8_lossy(&cmdline).into_owned(),
        fs::read_to_string(s.dir(&id).join("state.json")).unwrap(),
        s.log(&id),
        fs::read_to_string(s.f.path("env")).unwrap(),
        s.f.recorded().join("\n"),
    ];
    for text in seen {
        for secret in ["alice", "s3cret-pass", "GRAFT_REGISTRY"] {
            assert!(!text.contains(secret), "{secret} leaked: {text}");
        }
    }
}

#[test]
fn guest_gets_the_flags_without_the_host_terminal() {
    let _lock = script_lock();
    let s = Setup::new();
    s.f.fake_proot_body("if read line; then echo stdin-open; else echo stdin-empty; fi");
    let data = s.f.path("data");
    fs::create_dir(&data).unwrap();
    let mut command = s.graft();
    command
        .current_dir(&s.f.base)
        .env("GRAFT_STORE", "store")
        .env("TERM", "xterm")
        .args([
            "run",
            "-d",
            "-w",
            "/work",
            "-v",
            "data:/data",
            "-e",
            "K=V",
            IMAGE,
            "ls",
            "-la",
        ]);
    let id = started(finish(command));
    assert_eq!(s.wait_exit(&id)["exit_code"], 0);

    let args = s.f.recorded();
    let at = args.iter().position(|a| a == "-w").unwrap();
    assert_eq!(args[at + 1], "/work");
    let base = fs::canonicalize(&s.f.base).unwrap();
    let bind = args
        .windows(2)
        .filter(|p| p[0] == "-b")
        .map(|p| p[1].clone())
        .last()
        .unwrap();
    let (host, guest) = bind.split_once(':').unwrap();
    assert_eq!(guest, "/data");
    assert!(Path::new(host).is_absolute());
    assert_eq!(fs::canonicalize(host).unwrap(), base.join("data"));
    assert!(args.contains(&"K=V".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("TERM=")));
    assert!(args.ends_with(&["ls".into(), "-la".into()]));
    assert_eq!(s.log(&id), "stdin-empty\n");
}

#[test]
fn logs_keep_stdout_and_stderr_in_order() {
    let _lock = script_lock();
    let s = Setup::new();
    let path = s.f.path("fifo");
    fifo(&path);
    s.f.fake_proot_body(&format!(
        "echo one\necho two >&2\necho three\necho four >&2\nread line < {}\necho later\nexit 7",
        quote(&path)
    ));
    let id = s.start();
    s.wait_log(&id, "four\n");
    assert_eq!(s.ok(&["logs", &id]), "one\ntwo\nthree\nfour\n");

    let mut follow = s
        .graft()
        .args(["logs", "-f", &id])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(follow.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "one\n");
    release(&path);
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "two\nthree\nfour\nlater\n");
    assert_eq!(follow.wait().unwrap().code(), Some(0));

    let state = s.wait_exit(&id);
    assert_eq!(state["status"], "exited");
    assert_eq!(state["exit_code"], 7);
    assert!(state["finished_at"].is_u64());
    assert_eq!(s.f.containers(), 0);
    assert_eq!(s.ok(&["logs", "-f", &id]), "one\ntwo\nthree\nfour\nlater\n");

    assert!(!s.ok(&["ps"]).contains(&id));
    let all = s.ok(&["ps", "-a"]);
    let row: Vec<&str> = all.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(&row[..3], [id.as_str(), "-", "exited(7)"]);

    let output = s.run(&["stop", &id]);
    assert_failure(&output);
    assert!(output.stderr.contains("is not running"));
}

#[test]
fn logs_end_quietly_when_stdout_closes() {
    let _lock = script_lock();
    let s = Setup::new();
    let path = s.f.path("fifo");
    fifo(&path);
    s.f.fake_proot_body(&format!(
        "echo one\nread line < {}\necho two\nread line < {}",
        quote(&path),
        quote(&path)
    ));
    let id = s.start();
    s.wait_log(&id, "one");
    let mut follow = s
        .graft()
        .args(["logs", "-f", &id])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(follow.stdout.take().unwrap());
    reader.read_line(&mut String::new()).unwrap();
    drop(reader);
    release(&path);
    let status = wait_until("logs to end", || follow.try_wait().unwrap());
    assert_eq!(status.code(), Some(0));
}

#[test]
fn stop_terminates_the_guest() {
    let _lock = script_lock();
    let s = Setup::new();
    let sleep = s.guest("trap ':' TERM");
    let id = s.start();
    s.wait_guest(&id, &sleep);
    assert_eq!(s.ok(&["stop", &id]), format!("{id}\n"));
    let state = s.state(&id);
    assert_eq!(state["status"], "exited");
    assert_eq!(state["exit_code"], 128 + libc::SIGTERM);
    assert_eq!(s.f.containers(), 0);
}

#[test]
fn second_stop_kills_a_guest_that_ignores_sigterm() {
    let _lock = script_lock();
    let s = Setup::new();
    let sleep = s.guest("trap '' TERM");
    let id = s.start();
    s.wait_guest(&id, &sleep);
    let (pid, _) = s.supervisor(&id);
    signal(pid as i32, libc::SIGUSR1);
    signal(pid as i32, libc::SIGTERM);
    // Give the supervisor time to count the first request.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(s.state(&id)["status"], "running");
    assert_eq!(s.ok(&["stop", &id]), format!("{id}\n"));
    assert_eq!(s.state(&id)["exit_code"], 128 + libc::SIGKILL);
}

#[test]
fn ignored_sigterm_still_stops_the_supervisor() {
    let _lock = script_lock();
    let s = Setup::new();
    let sleep = s.guest("trap ':' TERM");
    let mut command = s.graft();
    command.args(["run", "-d", IMAGE]);
    // SAFETY: signal is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let id = started(finish(command));
    s.wait_guest(&id, &sleep);
    s.ok(&["stop", &id]);
    assert_eq!(s.state(&id)["exit_code"], 128 + libc::SIGTERM);
}

#[test]
fn stale_records_are_cleaned_up() {
    let _lock = script_lock();
    let s = Setup::new();
    s.serving();
    let id = s.start();
    s.wait_log(&id, "serving");
    let other = s.f.store().join("containers/other");
    fs::create_dir(&other).unwrap();
    let (pid, _) = s.supervisor(&id);
    let (proot, proot_start) = s.backend(&id);
    signal(pid as i32, libc::SIGKILL);
    wait_until("proot to end", || {
        (!alive(proot, proot_start)).then_some(())
    });

    let bad = s.dir("000000000000");
    fs::create_dir(&bad).unwrap();
    fs::write(bad.join("state.json"), "garbage").unwrap();

    let output = s.run(&["ps"]);
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(output.stdout.lines().count(), 1);
    assert!(output
        .stderr
        .contains(&format!("graft: warning: removed stale container {id}")));
    assert!(output
        .stderr
        .contains("removed stale container 000000000000"));
    assert_eq!(s.records(), 0);
    assert_eq!(s.f.containers(), 1);
    assert!(other.is_dir());
}

#[test]
fn stop_never_signals_a_reused_process_id() {
    let _lock = script_lock();
    let s = Setup::new();
    s.serving();
    let id = s.start();
    s.wait_log(&id, "serving");
    let mut bystander = Command::new(tool("sleep")).arg("30").spawn().unwrap();
    let original = s.state(&id);
    let mut forged = original.clone();
    forged["supervisor_pid"] = bystander.id().into();
    forged["supervisor_start"] = 1.into();
    let path = s.dir(&id).join("state.json");
    fs::write(&path, forged.to_string()).unwrap();

    assert_failure(&s.run(&["stop", &id]));
    assert!(bystander.try_wait().unwrap().is_none());
    fs::write(&path, original.to_string()).unwrap();
    bystander.kill().unwrap();
    bystander.wait().unwrap();
}

#[test]
fn containers_stop_independently() {
    let _lock = script_lock();
    let s = Setup::new();
    let sleep = s.guest("trap ':' TERM");
    let first = s.start();
    let second = s.start();
    assert_ne!(first, second);
    s.wait_guest(&first, &sleep);
    s.wait_guest(&second, &sleep);
    assert_eq!(s.ok(&["ps"]).lines().count(), 3);
    s.ok(&["stop", &first]);
    let ps = s.ok(&["ps"]);
    assert!(!ps.contains(&first) && ps.contains(&second), "{ps}");
    s.ok(&["stop", &second]);
    assert_eq!(s.f.containers(), 0);
}

#[test]
fn foreground_runs_create_no_records() {
    let _lock = script_lock();
    let s = Setup::new();
    s.f.fake_proot(0);
    s.ok(&["run", IMAGE]);
    assert!(!s.f.store().join("detached").exists());
}

/// A `graft tui --attach` process on a pseudo-terminal.
struct Pty {
    master: File,
    child: Child,
    seen: Vec<u8>,
}

impl Pty {
    fn open(s: &Setup, id: &str) -> Self {
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the pointers refer to live locals of the expected types.
        let result = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        };
        assert_eq!(result, 0);
        // SAFETY: openpty returned two owned descriptors.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        // SAFETY: setting close-on-exec on an owned descriptor.
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        let mut command = s.graft();
        command
            .args(["tui", "--attach", id])
            .env("TERM", "xterm")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: setsid and ioctl are async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        Self {
            master,
            child: command.spawn().unwrap(),
            seen: Vec::new(),
        }
    }

    fn pump(&mut self) {
        let mut poll = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one valid pollfd.
        if unsafe { libc::poll(&mut poll, 1, 20) } > 0 {
            let mut buf = [0u8; 4096];
            if let Ok(n) = self.master.read(&mut buf) {
                self.seen.extend_from_slice(&buf[..n]);
            }
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.seen).into_owned()
    }

    fn wait_for(&mut self, text: &str) {
        let start = Instant::now();
        while !self.text().contains(text) {
            assert!(
                start.elapsed() < DEADLINE,
                "no {text:?} in {:?}",
                self.text()
            );
            self.pump();
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        use std::io::Write;
        self.master.write_all(bytes).unwrap();
    }

    fn exit_code(&mut self) -> i32 {
        let start = Instant::now();
        loop {
            self.pump();
            if let Some(status) = self.child.try_wait().unwrap() {
                self.pump();
                return status.code().expect("graft exited normally");
            }
            assert!(start.elapsed() < DEADLINE, "{:?}", self.text());
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn attach_views_and_stops_a_detached_container() {
    let _lock = script_lock();
    let s = Setup::new();
    let mut pty = Pty::open(&s, "000000000000");
    assert_eq!(pty.exit_code(), 125);
    let text = pty.text();
    assert!(
        text.contains("graft: no such container 000000000000"),
        "{text:?}"
    );
    assert!(!text.contains("\u{1b}[?1049h"), "{text:?}");

    let sleep = s.guest("trap ':' TERM");
    let id = s.start();
    s.wait_guest(&id, &sleep);
    s.wait_log(&id, "serving");

    let mut pty = Pty::open(&s, &id);
    pty.wait_for("serving");
    pty.send(b"\t\r");
    assert_eq!(pty.exit_code(), 0);
    assert_eq!(s.state(&id)["status"], "running");

    let mut pty = Pty::open(&s, &id);
    pty.wait_for("serving");
    signal(pty.child.id() as i32, libc::SIGTERM);
    assert_eq!(pty.exit_code(), 128 + libc::SIGTERM);
    assert_eq!(s.state(&id)["status"], "running");

    let mut pty = Pty::open(&s, &id);
    pty.wait_for("serving");
    pty.send(b"\r");
    pty.wait_for("exited");
    assert_eq!(s.state(&id)["exit_code"], 128 + libc::SIGTERM);
    pty.send(b"\t\r");
    assert_eq!(pty.exit_code(), 0);
}
