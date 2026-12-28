mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use backend_proot::{
    DetachedRun, OutputStream, ProotBackend, ShutdownSignals, StopHandle, SupervisorSignals,
};
use common::{quote, script_lock, tool, Fixture};
use runtime_api::RuntimeBackend;

const CHILD: &str = "GRAFT_TEST_SIGNAL_CHILD";
const DEADLINE: Duration = Duration::from_secs(10);
const FORWARDED: [i32; 6] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGUSR1,
    libc::SIGUSR2,
    libc::SIGTERM,
];

/// Run `body` inside a re-executed copy of this test with default dispositions.
fn isolated(name: &str, body: impl FnOnce()) {
    if std::env::var(CHILD).as_deref() == Ok("1") {
        for signal in FORWARDED {
            set_disposition(signal, libc::SIG_DFL);
        }
        body();
        return;
    }

    let _lock = script_lock();
    let f = Fixture::new();
    let out = f.path("stdout");
    let err = f.path("stderr");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .process_group(0)
        .stdout(Stdio::from(fs::File::create(&out).unwrap()))
        .stderr(Stdio::from(fs::File::create(&err).unwrap()))
        .spawn()
        .unwrap();
    let group = -(child.id() as i32);
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() > DEADLINE {
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    if !status.is_some_and(|s| s.success()) {
        // SAFETY: kill has no memory-safety preconditions.
        unsafe { libc::kill(group, libc::SIGKILL) };
        let _ = child.wait();
    }

    let stdout = fs::read_to_string(&out).unwrap_or_default();
    let stderr = fs::read_to_string(&err).unwrap_or_default();
    let report = format!("child {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(status.is_some_and(|s| s.success()), "{report}");
    assert!(stdout.contains("1 passed"), "{report}");
}

fn set_disposition(signal: i32, disposition: libc::sighandler_t) {
    // SAFETY: only SIG_DFL and SIG_IGN are passed by these tests.
    unsafe { libc::signal(signal, disposition) };
}

fn signal_self(signal: i32) {
    // SAFETY: kill has no memory-safety preconditions.
    assert_eq!(unsafe { libc::kill(std::process::id() as i32, signal) }, 0);
}

fn wait_until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(start.elapsed() < DEADLINE, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A fake `proot` that ignores the forwarded signals and runs `sleep` as its guest.
struct Run {
    fixture: Fixture,
    sleep: PathBuf,
    handle: JoinHandle<Result<i32, String>>,
}

impl Run {
    fn start() -> Self {
        let fixture = Fixture::new();
        let sleep = own_sleep(&fixture);
        let backend = fixture.fake_proot(&format!(
            "trap ':' HUP INT QUIT USR1 USR2 TERM\n\
             echo $$ > {ready}\n\
             {sleep} 10\n\
             exit $?",
            ready = quote(&fixture.path("ready")),
            sleep = launch(&sleep),
        ));
        let spec = fixture.spec.clone();
        let handle = thread::spawn(move || backend.exec(&spec));
        Self {
            fixture,
            sleep,
            handle,
        }
    }

    fn guest(&self) -> u32 {
        let ready = self.fixture.path("ready");
        wait_until("the fake guest", || {
            let text = fs::read_to_string(&ready).ok()?;
            let proot: u32 = text.strip_suffix('\n')?.parse().ok()?;
            children_of(proot)
                .into_iter()
                .find(|&pid| is_sleep(pid, &self.sleep))
        })
    }

    fn finish(self) -> Result<i32, String> {
        wait_until("exec to return", || self.handle.is_finished().then_some(()));
        self.handle.join().unwrap()
    }
}

/// A private copy of `sleep`, so the fake guest's executable differs from the
/// fake `proot`'s even when `sh` and `sleep` are one multi-call binary.
fn own_sleep(fixture: &Fixture) -> PathBuf {
    own_copy(fixture, &tool("sleep"), "sleep")
}

fn own_copy(fixture: &Fixture, source: &Path, name: &str) -> PathBuf {
    let copy = fixture.path(name);
    fs::copy(source, &copy).unwrap();
    copy
}

/// Set by `termux-exec` when it starts programs through Android's system linker.
const LINKER_EXE: &str = "TERMUX_EXEC__PROC_SELF_EXE";
const SYSTEM_LINKER: &str = if cfg!(target_pointer_width = "64") {
    "/system/bin/linker64"
} else {
    "/system/bin/linker"
};

fn linker_mode() -> bool {
    std::env::var_os(LINKER_EXE).is_some()
}

/// Shell command that starts `program` from a fake `proot`, which has no
/// `LD_PRELOAD`. In system-linker mode the child goes through the system
/// linker and names itself in `LINKER_EXE`, so `/proc/<pid>/exe` tells it apart.
fn launch(program: &Path) -> String {
    let path = quote(program);
    if linker_mode() {
        format!("{LINKER_EXE}={path} {SYSTEM_LINKER} {path}")
    } else {
        path
    }
}

fn children_of(parent: u32) -> Vec<u32> {
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let stat = fs::read(entry.path().join("stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            let rest = &stat[stat.rfind(')')? + 1..];
            let ppid: u32 = rest.split_whitespace().nth(1)?.parse().ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

/// Whether `pid` has exec'd `sleep`. Multi-call binaries may report another `comm`.
fn is_sleep(pid: u32, sleep: &Path) -> bool {
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if comm.trim_end() == "sleep" {
        return true;
    }
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = cmdline
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .collect();
    let Some(argv0) = args.first() else {
        return false;
    };
    let argv0 = Path::new(OsStr::from_bytes(argv0));
    if argv0.file_name() == Some(OsStr::new("sleep")) {
        return true;
    }
    // A multi-call binary invoked under its own name, or a wrapper script.
    args.last() == Some(&&b"10"[..])
        && (args
            .iter()
            .any(|a| Path::new(OsStr::from_bytes(a)) == sleep)
            || fs::read_link(format!("/proc/{pid}/exe")).ok() == fs::canonicalize(sleep).ok())
}

fn signal_mask(pid: &str, field: &str) -> u64 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
        .unwrap();
    u64::from_str_radix(line.trim(), 16).unwrap()
}

fn bit(signal: i32) -> u64 {
    1 << (signal - 1)
}

fn dispositions() -> (u64, u64) {
    (signal_mask("self", "SigCgt"), signal_mask("self", "SigIgn"))
}

#[test]
fn forwards_each_signal_to_the_guest() {
    isolated("forwards_each_signal_to_the_guest", || {
        for signal in FORWARDED {
            let run = Run::start();
            run.guest();
            signal_self(signal);
            assert_eq!(run.finish(), Ok(128 + signal), "signal {signal}");
        }
    });
}

#[test]
fn holds_signals_past_startup_probes() {
    isolated("holds_signals_past_startup_probes", || {
        let fixture = Fixture::new();
        let fifo = fixture.path("fifo");
        let c_fifo = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_fifo` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);

        // The subshell stands in for proot's startup probe: it shares the
        // executable of the fake proot and has default dispositions.
        let backend = fixture.fake_proot(&format!(
            "trap ':' HUP INT QUIT USR1 USR2 TERM\n\
             (\n\
             trap - HUP INT QUIT USR1 USR2 TERM\n\
             echo ready > {probe}\n\
             read line < {fifo}\n\
             exit 0\n\
             )\n\
             [ $? -eq 0 ] || exit 99\n\
             {sleep} 10\n\
             exit $?",
            probe = quote(&fixture.path("probe")),
            fifo = quote(&fifo),
            sleep = launch(&own_sleep(&fixture)),
        ));
        let spec = fixture.spec.clone();
        let handle = thread::spawn(move || backend.exec(&spec));

        wait_until("the probe", || fixture.path("probe").exists().then_some(()));
        signal_self(libc::SIGTERM);
        thread::sleep(Duration::from_millis(200));
        assert!(!handle.is_finished(), "the signal ended the startup probe");
        fs::write(&fifo, b"go\n").unwrap();

        wait_until("exec to return", || handle.is_finished().then_some(()));
        assert_eq!(handle.join().unwrap(), Ok(128 + libc::SIGTERM));
    });
}

#[test]
fn forwards_when_proot_and_guest_share_a_binary() {
    const ROLE: &str = "GRAFT_TEST_ROLE";
    const GUEST: &str = "GRAFT_TEST_GUEST";
    const NAME: &str = "forwards_when_proot_and_guest_share_a_binary";
    match std::env::var(ROLE).as_deref() {
        Ok("guest") => {
            thread::sleep(DEADLINE);
            std::process::exit(0);
        }
        Ok("proot") => {
            let guest = std::env::var_os(GUEST).unwrap();
            let mut command = if linker_mode() {
                let mut command = Command::new(SYSTEM_LINKER);
                command.arg(&guest).env(LINKER_EXE, &guest);
                command
            } else {
                Command::new(&guest)
            };
            let status = command
                .args(["--exact", NAME])
                .env(ROLE, "guest")
                .stdout(Stdio::null())
                .status()
                .unwrap();
            let code = status
                .code()
                .or_else(|| std::os::unix::process::ExitStatusExt::signal(&status).map(|s| 128 + s))
                .unwrap();
            std::process::exit(code);
        }
        _ => {}
    }

    isolated(NAME, || {
        let fixture = Fixture::new();
        let exe = std::env::current_exe().unwrap();
        let guest = own_copy(&fixture, &exe, "guest");
        let backend = fixture.fake_proot(&format!(
            "echo $$ > {ready}\n\
             {ROLE}=proot {GUEST}={guest} {linker_env}exec {exe} --exact {NAME} > /dev/null",
            ready = quote(&fixture.path("ready")),
            guest = quote(&guest),
            linker_env = if linker_mode() {
                format!("{LINKER_EXE}={} ", quote(&exe))
            } else {
                String::new()
            },
            exe = if linker_mode() {
                format!("{SYSTEM_LINKER} {}", quote(&exe))
            } else {
                quote(&exe)
            },
        ));
        let spec = fixture.spec.clone();
        let handle = thread::spawn(move || backend.exec(&spec));

        let guest_exe = fs::canonicalize(&guest).unwrap();
        wait_until("the fake guest", || {
            let text = fs::read_to_string(fixture.path("ready")).ok()?;
            let proot: u32 = text.strip_suffix('\n')?.parse().ok()?;
            children_of(proot).into_iter().find(|pid| {
                fs::read_link(format!("/proc/{pid}/exe")).ok().as_ref() == Some(&guest_exe)
            })
        });
        signal_self(libc::SIGTERM);
        wait_until("exec to return", || handle.is_finished().then_some(()));
        assert_eq!(handle.join().unwrap(), Ok(128 + libc::SIGTERM));
    });
}

#[test]
fn restores_previous_dispositions() {
    isolated("restores_previous_dispositions", || {
        let before = dispositions();
        let run = Run::start();
        run.guest();
        let caught = signal_mask("self", "SigCgt");
        for signal in FORWARDED {
            assert_ne!(caught & bit(signal), 0, "signal {signal} is not caught");
        }
        signal_self(libc::SIGTERM);
        assert_eq!(run.finish(), Ok(128 + libc::SIGTERM));
        assert_eq!(dispositions(), before);
    });
}

#[test]
fn ignored_signals_stay_ignored() {
    isolated("ignored_signals_stay_ignored", || {
        set_disposition(libc::SIGHUP, libc::SIG_IGN);
        let run = Run::start();
        let guest = run.guest();
        let hup = bit(libc::SIGHUP);
        assert_ne!(signal_mask(&guest.to_string(), "SigIgn") & hup, 0);
        assert_eq!(signal_mask("self", "SigCgt") & hup, 0);
        signal_self(libc::SIGTERM);
        assert_eq!(run.finish(), Ok(128 + libc::SIGTERM));
        assert_ne!(signal_mask("self", "SigIgn") & hup, 0);
    });
}

/// Output collected from a captured run.
#[derive(Default)]
struct Captured {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn spawn_captured(
    backend: ProotBackend,
    spec: runtime_api::RuntimeSpec,
    stop: &StopHandle,
) -> (JoinHandle<Result<i32, String>>, Arc<Mutex<Captured>>) {
    let captured = Arc::new(Mutex::new(Captured::default()));
    let sink = captured.clone();
    let stop = stop.clone();
    let handle = thread::spawn(move || {
        backend.exec_captured(&spec, &stop, |stream, bytes| {
            let mut captured = sink.lock().unwrap();
            match stream {
                OutputStream::Stdout => captured.stdout.extend_from_slice(bytes),
                OutputStream::Stderr => captured.stderr.extend_from_slice(bytes),
            }
        })
    });
    (handle, captured)
}

fn joined(handle: JoinHandle<Result<i32, String>>) -> Result<i32, String> {
    wait_until("exec_captured to return", || {
        handle.is_finished().then_some(())
    });
    handle.join().unwrap()
}

fn process_group(pid: u32) -> u32 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let rest = &stat[stat.rfind(')').unwrap() + 1..];
    rest.split_whitespace().nth(2).unwrap().parse().unwrap()
}

fn captured_guest(fixture: &Fixture, sleep: &Path) -> (u32, u32) {
    let ready = fixture.path("ready");
    wait_until("the fake guest", || {
        let text = fs::read_to_string(&ready).ok()?;
        let proot: u32 = text.strip_suffix('\n')?.parse().ok()?;
        children_of(proot)
            .into_iter()
            .find(|&pid| is_sleep(pid, sleep))
            .map(|guest| (proot, guest))
    })
}

fn sleeping_proot(fixture: &Fixture, sleep: &Path, trap: &str) -> ProotBackend {
    fixture.fake_proot(&format!(
        "{trap}\n\
         echo $$ > {ready}\n\
         {sleep} 10\n\
         exit $?",
        ready = quote(&fixture.path("ready")),
        sleep = launch(sleep),
    ))
}

#[test]
fn captured_run_pipes_output_with_empty_stdin() {
    let _lock = script_lock();
    let fixture = Fixture::new();
    let backend = fixture.fake_proot(
        "if read line; then echo stdin-open; else echo stdin-empty; fi\n\
         echo warning >&2\n\
         i=0\n\
         while [ $i -lt 4000 ]; do echo 0123456789012345678901234567890123456789; i=$((i+1)); done\n\
         exit 7",
    );
    let (handle, captured) = spawn_captured(backend, fixture.spec.clone(), &StopHandle::new());
    assert_eq!(joined(handle), Ok(7));
    let captured = captured.lock().unwrap();
    let stdout = String::from_utf8_lossy(&captured.stdout);
    assert!(stdout.starts_with("stdin-empty\n"));
    assert_eq!(stdout.lines().count(), 4001);
    assert_eq!(captured.stderr, b"warning\n");
}

#[test]
fn stop_handle_terminates_the_captured_guest() {
    isolated("stop_handle_terminates_the_captured_guest", || {
        let fixture = Fixture::new();
        let sleep = own_sleep(&fixture);
        let backend = sleeping_proot(&fixture, &sleep, "trap ':' TERM");
        let stop = StopHandle::new();
        let before = dispositions();
        let (handle, _) = spawn_captured(backend, fixture.spec.clone(), &stop);
        let (proot, guest) = captured_guest(&fixture, &sleep);
        assert_eq!(process_group(proot), proot);
        assert_eq!(process_group(guest), proot);
        assert_eq!(dispositions(), before);
        stop.stop();
        assert_eq!(joined(handle), Ok(128 + libc::SIGTERM));
    });
}

#[test]
fn captured_guest_is_killed_after_the_grace_period() {
    isolated("captured_guest_is_killed_after_the_grace_period", || {
        let fixture = Fixture::new();
        let sleep = own_sleep(&fixture);
        let backend = sleeping_proot(&fixture, &sleep, "trap '' TERM");
        let stop = StopHandle::with_grace(Duration::from_millis(200));
        let (handle, _) = spawn_captured(backend, fixture.spec.clone(), &stop);
        captured_guest(&fixture, &sleep);
        stop.stop();
        assert_eq!(joined(handle), Ok(128 + libc::SIGKILL));
    });
}

#[test]
fn second_stop_kills_the_captured_guest() {
    isolated("second_stop_kills_the_captured_guest", || {
        let fixture = Fixture::new();
        let sleep = own_sleep(&fixture);
        let backend = sleeping_proot(&fixture, &sleep, "trap '' TERM");
        let stop = StopHandle::with_grace(Duration::from_secs(60));
        let (handle, _) = spawn_captured(backend, fixture.spec.clone(), &stop);
        captured_guest(&fixture, &sleep);
        stop.stop();
        thread::sleep(Duration::from_millis(100));
        assert!(!handle.is_finished());
        stop.stop();
        assert_eq!(joined(handle), Ok(128 + libc::SIGKILL));
    });
}

#[test]
fn stop_before_start_spawns_nothing() {
    let _lock = script_lock();
    let fixture = Fixture::new();
    let ran = fixture.path("ran");
    let backend = fixture.fake_proot(&format!("echo ran > {}", quote(&ran)));
    let stop = StopHandle::new();
    stop.stop();
    let (handle, _) = spawn_captured(backend, fixture.spec.clone(), &stop);
    assert_eq!(joined(handle), Ok(128 + libc::SIGTERM));
    assert!(!ran.exists());
}

#[test]
fn shutdown_signals_survive_a_captured_run() {
    isolated("shutdown_signals_survive_a_captured_run", || {
        let before = dispositions();
        for signal in [libc::SIGHUP, libc::SIGTERM] {
            let shutdown = ShutdownSignals::install().unwrap();
            let fixture = Fixture::new();
            let sleep = own_sleep(&fixture);
            let backend = sleeping_proot(&fixture, &sleep, "trap ':' TERM");
            let stop = StopHandle::new();
            let (handle, _) = spawn_captured(backend, fixture.spec.clone(), &stop);
            captured_guest(&fixture, &sleep);
            assert_eq!(shutdown.received(), None);
            signal_self(signal);
            wait_until("the shutdown signal", || shutdown.received());
            assert_eq!(shutdown.received(), Some(signal));
            stop.stop();
            assert_eq!(joined(handle), Ok(128 + libc::SIGTERM));
            drop(shutdown);
            assert_eq!(dispositions(), before);
        }
    });
}

#[test]
fn shutdown_signals_record_an_ignored_hangup() {
    isolated("shutdown_signals_record_an_ignored_hangup", || {
        set_disposition(libc::SIGHUP, libc::SIG_IGN);
        set_disposition(libc::SIGINT, libc::SIG_IGN);
        let before = dispositions();
        let shutdown = ShutdownSignals::install().unwrap();
        let (caught, ignored) = dispositions();
        assert_ne!(caught & bit(libc::SIGHUP), 0);
        assert_ne!(ignored & bit(libc::SIGINT), 0);
        signal_self(libc::SIGHUP);
        wait_until("the hangup", || shutdown.received());
        assert_eq!(shutdown.received(), Some(libc::SIGHUP));
        drop(shutdown);
        assert_eq!(dispositions(), before);
    });
}

fn spawn_detached(
    backend: ProotBackend,
    spec: runtime_api::RuntimeSpec,
    signals: &Arc<SupervisorSignals>,
    grace: Duration,
) -> JoinHandle<Result<i32, String>> {
    let signals = signals.clone();
    thread::spawn(move || {
        backend.exec_detached(
            &spec,
            &DetachedRun {
                output: &|_| {},
                signals: &signals,
                spawned: &|_| Ok(()),
                grace,
            },
        )
    })
}

#[test]
fn supervisor_signals_count_stops_even_when_ignored() {
    isolated("supervisor_signals_count_stops_even_when_ignored", || {
        for signal in FORWARDED {
            set_disposition(signal, libc::SIG_IGN);
        }
        let before = dispositions();
        let signals = SupervisorSignals::install().unwrap();
        let (caught, ignored) = dispositions();
        for signal in FORWARDED {
            assert_ne!(caught & bit(signal), 0, "signal {signal} is not caught");
            assert_eq!(ignored & bit(signal), 0, "signal {signal} is ignored");
        }
        signal_self(libc::SIGUSR1);
        signal_self(libc::SIGUSR2);
        assert_eq!(signals.requests(), 0);
        for (i, signal) in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT]
            .into_iter()
            .enumerate()
        {
            signal_self(signal);
            let expected = i as u32 + 1;
            wait_until("the stop request", || {
                (signals.requests() == expected).then_some(())
            });
        }
        drop(signals);
        assert_eq!(dispositions(), before);
    });
}

#[test]
fn detached_guest_starts_with_default_dispositions_and_stops() {
    isolated(
        "detached_guest_starts_with_default_dispositions_and_stops",
        || {
            set_disposition(libc::SIGTERM, libc::SIG_IGN);
            set_disposition(libc::SIGUSR1, libc::SIG_IGN);
            let signals = Arc::new(SupervisorSignals::install().unwrap());
            let fixture = Fixture::new();
            let sleep = own_sleep(&fixture);
            let backend = sleeping_proot(&fixture, &sleep, "");
            let handle = spawn_detached(backend, fixture.spec.clone(), &signals, DEADLINE);
            let (proot, guest) = captured_guest(&fixture, &sleep);
            assert_eq!(process_group(proot), proot);
            for pid in [proot, guest] {
                let ignored = signal_mask(&pid.to_string(), "SigIgn");
                // Shells such as bash ignore SIGQUIT on their own.
                for signal in [libc::SIGTERM, libc::SIGUSR1] {
                    assert_eq!(ignored & bit(signal), 0, "{pid} ignores signal {signal}");
                }
            }
            signal_self(libc::SIGTERM);
            assert_eq!(joined(handle), Ok(128 + libc::SIGTERM));
        },
    );
}

#[test]
fn detached_guest_is_killed_after_the_grace_period() {
    isolated("detached_guest_is_killed_after_the_grace_period", || {
        let signals = Arc::new(SupervisorSignals::install().unwrap());
        let fixture = Fixture::new();
        let sleep = own_sleep(&fixture);
        let backend = sleeping_proot(&fixture, &sleep, "trap '' TERM");
        let grace = Duration::from_millis(200);
        let handle = spawn_detached(backend, fixture.spec.clone(), &signals, grace);
        captured_guest(&fixture, &sleep);
        signal_self(libc::SIGHUP);
        assert_eq!(joined(handle), Ok(128 + libc::SIGKILL));
    });
}

#[test]
fn detached_signal_before_start_spawns_nothing() {
    isolated("detached_signal_before_start_spawns_nothing", || {
        let signals = Arc::new(SupervisorSignals::install().unwrap());
        let fixture = Fixture::new();
        let ran = fixture.path("ran");
        let backend = fixture.fake_proot(&format!("echo ran > {}", quote(&ran)));
        signal_self(libc::SIGTERM);
        wait_until("the stop request", || {
            (signals.requests() > 0).then_some(())
        });
        let handle = spawn_detached(backend, fixture.spec.clone(), &signals, DEADLINE);
        assert_eq!(joined(handle), Ok(128 + libc::SIGTERM));
        assert!(!ran.exists());
    });
}
