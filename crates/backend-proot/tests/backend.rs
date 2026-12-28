mod common;

use std::ffi::{CStr, OsStr};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use backend_proot::ProotBackend;
use common::{script_lock, Fixture};
use runtime_api::{BindMount, RuntimeBackend};

const RECORDER: &str = "recorder";
const HIDDEN_RECORDER: &str = "hidden-recorder";

/// Runs before libtest, which would reject `proot`'s arguments.
#[used]
#[link_section = ".init_array"]
static RECORD: extern "C" fn(libc::c_int, *const *const libc::c_char, *const *const libc::c_char) =
    record;

/// When this binary is started as a recorder, write the arguments and the
/// environment it received from `execve` and exit.
extern "C" fn record(
    argc: libc::c_int,
    argv: *const *const libc::c_char,
    envp: *const *const libc::c_char,
) {
    if argc < 1 {
        return;
    }
    // SAFETY: the C runtime passes `argc` valid NUL-terminated strings.
    let arg = |i: usize| unsafe { CStr::from_ptr(*argv.add(i)) }.to_bytes();
    let exe = Path::new(OsStr::from_bytes(arg(0)));
    let hidden = match exe.file_name().and_then(OsStr::to_str) {
        Some(RECORDER) => false,
        Some(HIDDEN_RECORDER) => true,
        _ => return,
    };

    let mut args = Vec::new();
    for i in 1..argc as usize {
        args.extend_from_slice(arg(i));
        args.push(b'\n');
    }
    if hidden {
        // Make `/proc/self/environ` unreadable to show the recorder does not use it.
        // SAFETY: PR_SET_DUMPABLE has no memory-safety preconditions.
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0 as libc::c_ulong) };
        // SAFETY: geteuid has no preconditions.
        let privileged = unsafe { libc::geteuid() } == 0;
        if !privileged && fs::read("/proc/self/environ").is_ok_and(|e| !e.is_empty()) {
            // SAFETY: _exit ends the process immediately.
            unsafe { libc::_exit(98) };
        }
    }

    let mut env = Vec::new();
    let mut i = 0;
    loop {
        // SAFETY: `envp` is a NULL-terminated array of NUL-terminated strings.
        let entry = unsafe { *envp.add(i) };
        if entry.is_null() {
            break;
        }
        // SAFETY: as above.
        env.extend_from_slice(unsafe { CStr::from_ptr(entry) }.to_bytes_with_nul());
        i += 1;
    }

    let written = fs::write(exe.with_file_name("args"), args)
        .and_then(|()| fs::write(exe.with_file_name("env"), env));
    // SAFETY: _exit ends the process immediately.
    unsafe { libc::_exit(if written.is_ok() { 0 } else { 99 }) };
}

/// A fake `proot` that is this test binary and records what it was given.
fn recorder(f: &Fixture, name: &str, no_seccomp: Option<&str>) -> ProotBackend {
    let exe = std::env::current_exe().unwrap();
    let path = f.path(name);
    if fs::hard_link(&exe, &path).is_err() {
        fs::copy(&exe, &path).unwrap();
    }
    f.backend(path, no_seccomp)
}

/// Added by `termux-exec` inside the `execve` call when it starts a program
/// through Android's system linker.
const TERMUX_EXEC_VAR: &str = "TERMUX_EXEC__PROC_SELF_EXE=";

/// Check that the NUL-separated `recorded` environment is exactly `expected`,
/// apart from the variable `termux-exec` may inject.
fn check_proot_env(recorded: &str, expected: &[&str]) -> Result<(), String> {
    let mut seen: Vec<&str> = recorded
        .split_terminator('\0')
        .filter(|entry| !entry.starts_with(TERMUX_EXEC_VAR))
        .collect();
    seen.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    if seen == expected {
        Ok(())
    } else {
        Err(format!("proot environment {seen:?}, expected {expected:?}"))
    }
}

fn recorded_env(f: &Fixture) -> String {
    fs::read_to_string(f.path("env")).unwrap()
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
    let backend = recorder(&f, RECORDER, None);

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

    let tmp = format!("PROOT_TMP_DIR={}", f.base.display());
    check_proot_env(&recorded_env(&f), &[&tmp]).unwrap();
}

#[test]
fn fake_proot_receives_no_seccomp_when_requested() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, RECORDER, Some("1"));

    assert_eq!(backend.exec(&f.spec), Ok(0));

    let tmp = format!("PROOT_TMP_DIR={}", f.base.display());
    check_proot_env(&recorded_env(&f), &[&tmp, "PROOT_NO_SECCOMP=1"]).unwrap();
}

#[test]
fn ignores_only_the_termux_exec_variable() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, RECORDER, None);
    assert_eq!(backend.exec(&f.spec), Ok(0));

    let tmp = format!("PROOT_TMP_DIR={}", f.base.display());
    let injected = format!(
        "{}{TERMUX_EXEC_VAR}{}\0",
        recorded_env(&f),
        f.path(RECORDER).display()
    );
    check_proot_env(&injected, &[&tmp]).unwrap();

    for extra in [
        "GUEST_ONLY=1",
        "LD_PRELOAD=libtermux-exec.so",
        "TERMUX_EXEC__OTHER=1",
        "TERMUX_EXEC__PROC_SELF_EXE_X=1",
    ] {
        let leaked = format!("{injected}{extra}\0");
        assert!(
            check_proot_env(&leaked, &[&tmp]).is_err(),
            "{extra} was accepted"
        );
    }
}

#[test]
fn records_environment_when_proc_environ_is_unavailable() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, HIDDEN_RECORDER, None);

    assert_eq!(backend.exec(&f.spec), Ok(0));

    let tmp = format!("PROOT_TMP_DIR={}", f.base.display());
    check_proot_env(&recorded_env(&f), &[&tmp]).unwrap();
}

#[test]
fn invalid_spec_starts_nothing() {
    let _lock = script_lock();
    let mut f = Fixture::new();
    let backend = recorder(&f, RECORDER, None);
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

#[test]
fn check_host_starts_nothing() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, RECORDER, None);
    assert_eq!(backend.check_host(), Ok(()));
    assert!(!f.path("args").exists());

    let backend = f.backend(f.path(RECORDER), Some("1"));
    assert_eq!(backend.check_host(), Ok(()));
}

#[test]
fn check_host_reports_missing_proot_and_bad_settings() {
    let f = Fixture::new();
    let backend = ProotBackend::with_host(backend_proot::ProotHost {
        prefix: Some(f.base.clone()),
        path: Some(f.base.clone().into_os_string()),
        tmpdir: Some(f.base.clone()),
        ..Default::default()
    });
    let err = backend.check_host().unwrap_err();
    assert!(err.contains("pkg install proot"), "{err}");

    let backend = f.backend(f.spec.rootfs.join("usr/bin/env"), Some("yes"));
    let err = backend.check_host().unwrap_err();
    assert!(err.contains("GRAFT_PROOT_NO_SECCOMP"), "{err}");
}

#[test]
fn detached_run_combines_output_and_reports_the_spawn() {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::time::Duration;

    use backend_proot::{DetachedRun, SupervisorSignals};
    use common::quote;

    let _lock = script_lock();
    let f = Fixture::new();
    let backend = f.fake_proot(&format!(
        "echo $$ > {}\n\
         if read line; then echo stdin-open; else echo stdin-empty; fi\n\
         echo out\n\
         echo err >&2\n\
         echo out-again\n\
         exit 7",
        quote(&f.path("pid"))
    ));
    let signals = SupervisorSignals::install().unwrap();
    let seen = Mutex::new(Vec::new());
    let pid = Cell::new(0);
    let result = backend.exec_detached(
        &f.spec,
        &DetachedRun {
            output: &|bytes| seen.lock().unwrap().extend_from_slice(bytes),
            signals: &signals,
            spawned: &|id| {
                pid.set(id);
                Ok(())
            },
            grace: Duration::from_secs(10),
        },
    );
    assert_eq!(result, Ok(7));
    assert_eq!(
        String::from_utf8(seen.into_inner().unwrap()).unwrap(),
        "stdin-empty\nout\nerr\nout-again\n"
    );
    assert_eq!(
        fs::read_to_string(f.path("pid")).unwrap().trim(),
        pid.get().to_string()
    );

    let result = backend.exec_detached(
        &f.spec,
        &DetachedRun {
            output: &|_| {},
            signals: &signals,
            spawned: &|id| {
                pid.set(id);
                Err("cannot record".into())
            },
            grace: Duration::from_secs(10),
        },
    );
    assert_eq!(result, Err("cannot record".into()));
    assert!(!Path::new(&format!("/proc/{}", pid.get())).exists());

    fs::write(f.path("proot"), "#!/nonexistent/interpreter\n").unwrap();
    pid.set(0);
    let err = backend
        .exec_detached(
            &f.spec,
            &DetachedRun {
                output: &|_| {},
                signals: &signals,
                spawned: &|id| {
                    pid.set(id);
                    Ok(())
                },
                grace: Duration::from_secs(10),
            },
        )
        .unwrap_err();
    assert!(err.contains("cannot spawn proot"), "{err}");
    assert_eq!(pid.get(), 0);
}
