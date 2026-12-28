//! Manual device check of `graft selftest --probe`.

use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use backend_ptrace::probe::{candidate_names, CHECKS};

#[test]
#[ignore = "needs an aarch64 Termux device"]
fn device_probe() {
    if !cfg!(target_arch = "aarch64") {
        panic!("this device test needs an aarch64 host");
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let store =
        std::env::temp_dir().join(format!("graft-device-probe-{}-{nanos}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_graft"))
        .env("GRAFT_STORE", &store)
        .args(["selftest", "--probe"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    print!("{stdout}");
    eprint!("{stderr}");

    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.first(), Some(&"probe.version=1"));
    let value = |key: &str| {
        let prefix = format!("{key}=");
        lines.iter().find_map(|l| l.strip_prefix(prefix.as_str()))
    };
    for name in CHECKS {
        assert!(value(&format!("check.{name}")).is_some(), "missing {name}");
    }
    if value("check.traceme") == Some("pass") && value("check.regsets") == Some("pass") {
        for name in candidate_names() {
            assert!(value(&format!("sigsys.{name}")).is_some(), "missing {name}");
        }
    }
    assert!(!store.exists(), "selftest created {}", store.display());
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(lines.last(), Some(&"probe.result=pass"));
}
