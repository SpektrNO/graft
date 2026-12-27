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
        // Make `/proc/self/environ` unreadable, as it is on some Android devices.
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

    let env = fs::read_to_string(f.path("env")).unwrap();
    assert_eq!(env, format!("PROOT_TMP_DIR={}\0", f.base.display()));
}

#[test]
fn fake_proot_receives_no_seccomp_when_requested() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, RECORDER, Some("1"));

    assert_eq!(backend.exec(&f.spec), Ok(0));

    let env = fs::read_to_string(f.path("env")).unwrap();
    let mut seen: Vec<&str> = env.split_terminator('\0').collect();
    seen.sort_unstable();
    let tmp = format!("PROOT_TMP_DIR={}", f.base.display());
    assert_eq!(seen, ["PROOT_NO_SECCOMP=1", tmp.as_str()]);
}

#[test]
fn records_environment_when_proc_environ_is_unavailable() {
    let _lock = script_lock();
    let f = Fixture::new();
    let backend = recorder(&f, HIDDEN_RECORDER, None);

    assert_eq!(backend.exec(&f.spec), Ok(0));

    let env = fs::read_to_string(f.path("env")).unwrap();
    assert_eq!(env, format!("PROOT_TMP_DIR={}\0", f.base.display()));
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
