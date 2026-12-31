//! Host tests that start the built `graft` binary.

mod common;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::net::TcpListener;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;

use common::{script_lock, FakeRegistry, Fixture, Image};
use oci_core::{pull_and_record, PullOptions};

const IMAGE: &str = "example.com/test/app:latest";

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn graft(f: &Fixture) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_graft"));
    command
        .env("GRAFT_STORE", f.store())
        .env("PREFIX", f.prefix())
        .env("PATH", f.prefix().join("bin"))
        .env("TMPDIR", &f.base)
        .env_remove("GRAFT_DNS_FALLBACK")
        .env_remove("GRAFT_PROOT_NO_SECCOMP")
        .env_remove("GRAFT_REGISTRY_USER")
        .env_remove("GRAFT_REGISTRY_PASSWORD")
        .env_remove("GRAFT_REGISTRY_HOST")
        .env_remove("TERM");
    command
}

fn finish(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    Output {
        status: output.status.code().expect("graft exited normally"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn run<S: AsRef<OsStr>>(f: &Fixture, args: &[S]) -> Output {
    finish(graft(f).args(args))
}

fn seed(f: &Fixture) {
    let registry = FakeRegistry::start(Image::new());
    pull_and_record(
        IMAGE,
        &PullOptions {
            store_root: f.store(),
            registry_base_url: Some(registry.base_url.clone()),
            credentials: None,
        },
    )
    .unwrap();
}

fn assert_failure(output: &Output) {
    assert_eq!(output.status, 125, "{}", output.stderr);
    assert!(output.stderr.starts_with("graft: "), "{}", output.stderr);
    assert_eq!(output.stdout, "");
}

fn after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let at = args.iter().position(|arg| arg == flag).unwrap();
    &args[at + 1]
}

#[test]
fn help_goes_to_stdout() {
    let _lock = script_lock();
    let f = Fixture::new();
    for args in [&["--help"][..], &["-h"], &["run", "--help"]] {
        let output = run(&f, args);
        assert_eq!(output.status, 0);
        assert!(output.stdout.contains("Usage:"));
        assert!(output.stdout.contains("proot|native"));
        assert!(output.stdout.contains("GRAFT_STORE"));
        assert_eq!(output.stderr, "");
    }
}

#[test]
fn tui_needs_a_terminal() {
    let _lock = script_lock();
    let f = Fixture::new();
    let output = run(&f, &["tui"]);
    assert_failure(&output);
    assert!(
        output.stderr.contains("needs a terminal"),
        "{}",
        output.stderr
    );
}

#[test]
fn usage_errors_exit_125() {
    let _lock = script_lock();
    let f = Fixture::new();
    let cases: [&[&str]; 10] = [
        &[],
        &["bogus"],
        &["run"],
        &["run", "--bogus", IMAGE],
        &["run", "-it", IMAGE],
        &["run", "-e"],
        &["--backend"],
        &["--backend", "other", "run", IMAGE],
        &["--backend", "ptrace", "run", IMAGE],
        &["--backend", "native", "run", "-d", IMAGE],
    ];
    for case in cases {
        let output = run(&f, case);
        assert_failure(&output);
        assert_eq!(output.stderr.lines().count(), 2, "{}", output.stderr);
    }
    let output = run(&f, &["--backend", "native", "tui"]);
    assert_failure(&output);
    assert!(
        output
            .stderr
            .contains("the native backend does not support this command yet"),
        "{}",
        output.stderr
    );

    let bad = [OsString::from("run"), OsString::from_vec(vec![0xff])];
    assert_failure(&run(&f, &bad));
    assert!(!f.store().exists());
}

#[test]
fn invalid_requests_create_no_store() {
    let _lock = script_lock();
    let f = Fixture::new();
    f.fake_proot(0);
    let missing = format!("{}:/data", f.path("missing").display());
    let root = format!("{}:/", f.base.display());
    let cases: [&[&str]; 6] = [
        &["run", "https://example.com/app"],
        &["run", "-e", "NOEQUALS", IMAGE],
        &["run", "-w", "relative", IMAGE],
        &["run", "-v", "host", IMAGE],
        &["run", "-v", &missing, IMAGE],
        &["run", "-v", &root, IMAGE],
    ];
    for case in cases {
        let output = run(&f, case);
        assert_failure(&output);
        assert_eq!(output.stderr.lines().count(), 1, "{}", output.stderr);
    }
    assert!(!f.store().exists());
}

#[test]
fn missing_proot_is_reported_before_the_store() {
    let _lock = script_lock();
    let f = Fixture::new();
    let output = run(&f, &["run", IMAGE]);
    assert_failure(&output);
    assert!(
        output.stderr.contains("pkg install proot"),
        "{}",
        output.stderr
    );

    f.fake_proot(0);
    let output = finish(
        graft(&f)
            .env("GRAFT_PROOT_NO_SECCOMP", "yes")
            .args(["run", IMAGE]),
    );
    assert_failure(&output);
    assert!(output.stderr.contains("GRAFT_PROOT_NO_SECCOMP"));
    assert!(!f.store().exists());
}

#[test]
fn native_run_checks_the_host_before_the_store() {
    let _lock = script_lock();
    let f = Fixture::new();
    f.fake_proot(0);
    let output = run(&f, &["--backend", "native", "run", IMAGE]);
    if cfg!(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )) {
        // A real native run needs a stored or pulled image on this host.
        return;
    }
    assert_failure(&output);
    assert!(
        output
            .stderr
            .contains("backend-ptrace needs an aarch64 Linux or Android host"),
        "{}",
        output.stderr
    );
    assert!(!f.store().exists());
    assert!(!f.was_run());
}

#[test]
fn native_management_commands_ignore_the_backend_flag() {
    let _lock = script_lock();
    let f = Fixture::new();
    let plain = run(&f, &["ps"]);
    let native = run(&f, &["--backend", "native", "ps"]);
    assert_eq!(plain.status, native.status);
    assert_eq!(plain.stdout, native.stdout);
    assert_eq!(plain.stderr, native.stderr);
}

#[test]
fn stored_image_runs_silently_with_the_guest_status() {
    let _lock = script_lock();
    let f = Fixture::new();
    seed(&f);
    for code in [0, 7, 143] {
        f.fake_proot(code);
        for args in [
            &["run", "--rm", IMAGE][..],
            &["--backend", "proot", "run", IMAGE],
        ] {
            f.forget();
            let output = run(&f, args);
            assert_eq!(output.status, i32::from(code), "{}", output.stderr);
            assert_eq!(output.stdout, "");
            assert_eq!(output.stderr, "");
            assert!(f.was_run());
            assert_eq!(f.containers(), 0);
        }
    }
    assert_eq!(f.images(), 1);
}

#[test]
fn flags_and_term_reach_proot() {
    let _lock = script_lock();
    let f = Fixture::new();
    seed(&f);
    f.fake_proot(0);
    let data = f.path("data");
    fs::create_dir(&data).unwrap();
    let bind = format!("{}:/data", data.display());

    let output = finish(graft(&f).env("TERM", "xterm").args([
        "run", "-w", "/work", "-v", &bind, "-e", "K=V", IMAGE, "ls", "-la",
    ]));
    assert_eq!(output.status, 0, "{}", output.stderr);
    let args = f.recorded();
    assert!(args.contains(&"-0".to_string()));
    assert!(PathBuf::from(after(&args, "-r")).starts_with(f.store().join("containers")));
    assert_eq!(after(&args, "-w"), "/work");
    let binds: Vec<&String> = args
        .windows(2)
        .filter(|pair| pair[0] == "-b")
        .map(|pair| &pair[1])
        .collect();
    assert!(binds.len() > 1);
    assert_eq!(binds.last().unwrap().as_str(), bind);
    assert!(args.contains(&"TERM=xterm".to_string()));
    assert!(args.contains(&"K=V".to_string()));
    assert!(args.ends_with(&["ls".into(), "-la".into()]));

    let output = finish(
        graft(&f)
            .env("TERM", "xterm")
            .args(["run", "-e", "TERM=dumb", IMAGE]),
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    let args = f.recorded();
    assert!(args.contains(&"TERM=dumb".to_string()));
    assert!(!args.contains(&"TERM=xterm".to_string()));

    let output = run(&f, &["run", IMAGE]);
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert!(!f.recorded().iter().any(|arg| arg.starts_with("TERM=")));

    let output = finish(
        graft(&f)
            .env("TERM", OsString::from_vec(vec![0xff]))
            .args(["run", IMAGE]),
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert!(!f.recorded().iter().any(|arg| arg.starts_with("TERM=")));
}

#[test]
fn unknown_image_attempts_a_pull() {
    let _lock = script_lock();
    let f = Fixture::new();
    f.fake_proot(0);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let image = format!("127.0.0.1:{port}/test/app");

    let mut command = graft(&f);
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
    let output = finish(command.args(["run", &image]));
    assert_eq!(output.status, 125, "{}", output.stderr);
    assert_eq!(output.stdout, "");
    let lines: Vec<&str> = output.stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{}", output.stderr);
    assert_eq!(lines[0], format!("graft: pulling {image}"));
    assert!(
        lines[1].starts_with("graft: transport error"),
        "{}",
        output.stderr
    );
    assert!(!f.was_run());
    assert_eq!(f.containers(), 0);
}

#[test]
fn registry_environment_is_read_and_kept_from_proot() {
    let _lock = script_lock();
    let f = Fixture::new();
    f.fake_proot_with_env();
    let output = finish(
        graft(&f)
            .env("GRAFT_REGISTRY_PASSWORD", "s3cret-pass")
            .args(["run", IMAGE]),
    );
    assert_failure(&output);
    assert!(
        output.stderr.contains("GRAFT_REGISTRY_USER"),
        "{}",
        output.stderr
    );
    assert!(!output.stderr.contains("s3cret-pass"));
    assert!(!f.store().exists());

    seed(&f);
    let output = finish(
        graft(&f)
            .env("GRAFT_REGISTRY_USER", "alice")
            .env("GRAFT_REGISTRY_PASSWORD", "s3cret-pass")
            .env("GRAFT_REGISTRY_HOST", "example.com")
            .args(["run", IMAGE]),
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(output.stdout, "");
    assert_eq!(output.stderr, "");
    let seen = f.recorded().join("\n") + &fs::read_to_string(f.path("env")).unwrap();
    assert!(seen.contains("PROOT_TMP_DIR="), "{seen}");
    for secret in ["alice", "s3cret-pass", "GRAFT_REGISTRY"] {
        assert!(!seen.contains(secret), "{secret} reached proot: {seen}");
    }
}

/// A `graft tui` process attached to a pseudo-terminal.
struct Pty {
    master: fs::File,
    child: std::process::Child,
    seen: Vec<u8>,
}

impl Pty {
    fn open(f: &Fixture) -> Self {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize {
            ws_row: 24,
            ws_col: 60,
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
        let (master, slave) =
            unsafe { (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave)) };
        // SAFETY: setting close-on-exec on an owned descriptor.
        unsafe {
            use std::os::fd::AsRawFd;
            libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        }
        let mut command = graft(f);
        command
            .arg("tui")
            .env("TERM", "xterm")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: signal, setsid, and ioctl are async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                // Termux starts every program with SIGHUP ignored.
                libc::signal(libc::SIGHUP, libc::SIG_IGN);
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        Self {
            master,
            child,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        use std::io::Write;
        self.seen.clear();
        self.master.write_all(bytes).unwrap();
    }

    fn read_some(&mut self) {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut poll = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one valid pollfd.
        if unsafe { libc::poll(&mut poll, 1, 50) } > 0 {
            let mut buf = [0u8; 4096];
            if let Ok(n) = self.master.read(&mut buf) {
                self.seen.extend_from_slice(&buf[..n]);
            }
        }
    }

    fn wait_for(&mut self, text: &str) {
        let start = std::time::Instant::now();
        while !String::from_utf8_lossy(&self.seen).contains(text) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "no {text:?} in {:?}",
                String::from_utf8_lossy(&self.seen)
            );
            self.read_some();
        }
    }

    fn signal(&self, signal: i32) {
        // SAFETY: kill has no memory-safety preconditions.
        assert_eq!(unsafe { libc::kill(self.child.id() as i32, signal) }, 0);
    }

    fn exit_code(&mut self) -> i32 {
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().expect("graft exited normally");
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(15));
            self.read_some();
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
fn tui_runs_an_image_in_a_terminal() {
    let _lock = script_lock();
    let f = Fixture::new();
    seed(&f);
    f.fake_proot_body("echo from-guest\nexit 0");
    let mut pty = Pty::open(&f);
    pty.wait_for("Graft");
    pty.send(b"example.com/test/app\r");
    pty.wait_for("from-guest");
    pty.wait_for("exited");
    assert_eq!(f.containers(), 0);
    pty.send(b"\t\t\r");
    assert_eq!(pty.exit_code(), 0);
}

#[test]
fn tui_exits_when_the_terminal_hangs_up() {
    let _lock = script_lock();
    let f = Fixture::new();
    let mut pty = Pty::open(&f);
    pty.wait_for("Graft");
    pty.master = fs::File::open("/dev/null").unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = pty.child.try_wait().unwrap() {
            break status;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(128 + libc::SIGHUP));
}

#[test]
fn tui_cleans_up_on_termination_signals() {
    let _lock = script_lock();
    for signal in [libc::SIGHUP, libc::SIGTERM] {
        let f = Fixture::new();
        seed(&f);
        let fifo = f.path("fifo");
        let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: `path` is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        f.fake_proot_body(&format!("echo serving\nread line < '{}'", fifo.display()));
        let mut pty = Pty::open(&f);
        pty.wait_for("Graft");
        pty.send(b"example.com/test/app\r");
        pty.wait_for("serving");
        assert_eq!(f.containers(), 1);
        pty.signal(signal);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(pty.child.try_wait().unwrap().is_none());
        // Release the fake guest so the test need not wait out the grace period.
        use std::os::unix::fs::OpenOptionsExt;
        let _ = fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo);
        assert_eq!(pty.exit_code(), 128 + signal);
        assert_eq!(f.containers(), 0);
    }
}
