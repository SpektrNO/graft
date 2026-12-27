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
        assert!(output.stdout.contains("GRAFT_STORE"));
        assert_eq!(output.stderr, "");
    }
}

#[test]
fn usage_errors_exit_125() {
    let _lock = script_lock();
    let f = Fixture::new();
    let cases: [&[&str]; 9] = [
        &[],
        &["bogus"],
        &["run"],
        &["run", "--bogus", IMAGE],
        &["run", "-it", IMAGE],
        &["run", "-e"],
        &["--backend"],
        &["--backend", "native", "run", IMAGE],
        &["--backend", "other", "run", IMAGE],
    ];
    for case in cases {
        let output = run(&f, case);
        assert_failure(&output);
        assert_eq!(output.stderr.lines().count(), 2, "{}", output.stderr);
    }
    let output = run(&f, &["--backend", "native", "run", IMAGE]);
    assert!(output.stderr.contains("not available yet"));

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
