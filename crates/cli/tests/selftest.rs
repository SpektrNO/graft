//! Host tests of `graft selftest --probe` through the built binary.

use std::path::PathBuf;
use std::process::Command;

use backend_ptrace::probe::CHECKS;

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn store() -> PathBuf {
    std::env::temp_dir().join(format!("graft-selftest-store-{}", std::process::id()))
}

fn graft(args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_graft"))
        .env("GRAFT_STORE", store())
        .env("PREFIX", store().join("no-prefix"))
        .env("PATH", store().join("no-path"))
        .args(args)
        .output()
        .unwrap();
    Output {
        status: output.status.code().expect("graft exited normally"),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[test]
fn selftest_probe() {
    let out = graft(&["selftest", "--probe"]);
    assert!(!store().exists());
    if cfg!(all(
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "android")
    )) {
        let lines: Vec<&str> = out.stdout.lines().collect();
        assert_eq!(lines.first(), Some(&"probe.version=1"), "{}", out.stderr);
        for name in CHECKS {
            let prefix = format!("check.{name}=");
            assert!(lines.iter().any(|l| l.starts_with(&prefix)), "{name}");
        }
        let expected = match out.status {
            0 => "probe.result=pass",
            1 => "probe.result=fail",
            other => panic!("unexpected status {other}: {}", out.stderr),
        };
        assert_eq!(lines.last(), Some(&expected));
    } else {
        assert_eq!(out.status, 125);
        assert!(out.stdout.is_empty());
        assert_eq!(
            out.stderr,
            "graft: selftest --probe needs an aarch64 Linux or Android host\n"
        );
    }

    let native = graft(&["--backend", "native", "selftest", "--probe"]);
    assert_eq!(native.status, out.status);
    assert_eq!(native.stdout, out.stdout);
    assert_eq!(native.stderr, out.stderr);
}

#[test]
fn selftest_usage() {
    for args in [
        &["selftest"][..],
        &["selftest", "--bogus"],
        &["selftest", "--probe", "extra"],
    ] {
        let out = graft(args);
        assert_eq!(out.status, 125, "{args:?}");
        assert!(out.stderr.starts_with("graft: "), "{}", out.stderr);
    }
    for args in [
        &["selftest", "--help"][..],
        &["selftest", "--probe", "--help"],
    ] {
        let out = graft(args);
        assert_eq!(out.status, 0);
        assert!(out.stdout.contains("graft selftest --probe"));
    }
}
