mod common;

use std::fs;

use common::{quote, script_lock, tool, Fixture};
use runtime_api::{BindMount, RuntimeBackend};

fn recorder(f: &Fixture) -> String {
    format!(
        "for arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > {args}\n\
         {cat} /proc/$$/environ > {env}\n\
         exit 0",
        args = quote(&f.path("args")),
        cat = quote(&tool("cat")),
        env = quote(&f.path("env")),
    )
}

#[test]
fn fake_proot_receives_arguments_and_minimal_environment() {
    let _lock = script_lock();
    let mut f = Fixture::new();
    let bind = f.path("bind");
    fs::create_dir(&bind).unwrap();
    f.spec.binds.push(BindMount {
        host: bind.clone(),
        guest: "/mnt".into(),
    });
    let backend = f.fake_proot(&recorder(&f));

    assert_eq!(backend.exec(&f.spec), Ok(0));

    let recorded = fs::read_to_string(f.path("args")).unwrap();
    let rootfs = f.spec.rootfs.to_str().unwrap();
    let bind_arg = format!("{}:/mnt", bind.display());
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        [
            "--kill-on-exit",
            "--link2symlink",
            "-0",
            "-r",
            rootfs,
            "-w",
            "/root",
            "-b",
            &bind_arg,
            "/usr/bin/env",
            "-i",
            "--",
            "PATH=/usr/bin:/bin",
            "GUEST_ONLY=1",
            "sh",
            "-c",
            "echo hi",
        ]
    );

    let env = fs::read_to_string(f.path("env")).unwrap();
    assert_eq!(env, format!("PROOT_TMP_DIR={}\0", f.base.display()));
}

#[test]
fn invalid_spec_starts_nothing() {
    let _lock = script_lock();
    let mut f = Fixture::new();
    let backend = f.fake_proot(&recorder(&f));
    f.spec.entrypoint_argv.clear();

    assert!(backend.exec(&f.spec).is_err());
    assert!(!f.path("args").exists());
}

#[test]
fn returns_exit_codes() {
    let _lock = script_lock();
    for code in [0, 7, 143] {
        let f = Fixture::new();
        let backend = f.fake_proot(&format!("exit {code}"));
        assert_eq!(backend.exec(&f.spec), Ok(code));
    }
}

#[test]
fn signal_death_of_proot_is_128_plus_signal() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = f.fake_proot("kill -KILL $$");
    assert_eq!(backend.exec(&f.spec), Ok(137));
}

#[test]
fn spawn_failure_is_an_error() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = f.fake_proot("exit 0");
    fs::write(f.path("proot"), "#!/nonexistent/interpreter\n").unwrap();
    let err = backend.exec(&f.spec).unwrap_err();
    assert!(err.contains("cannot spawn proot"), "{err}");
}
