//! Validate a [`RuntimeSpec`] and build the `proot` invocation.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use runtime_api::RuntimeSpec;

use crate::{guest, ProotHost};

/// A fully resolved `proot` invocation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProotCommand {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) env: Vec<(OsString, OsString)>,
}

pub(crate) fn build_command(spec: &RuntimeSpec, host: &ProotHost) -> Result<ProotCommand, String> {
    validate(spec)?;
    let guest_env = guest::find_env(spec)?;
    let program = locate_proot(host)?;
    let env = proot_env(host)?;

    let mut args: Vec<OsString> = vec!["--kill-on-exit".into(), "--link2symlink".into()];
    if spec.fake_root {
        args.push("-0".into());
    }
    args.push("-r".into());
    args.push(spec.rootfs.clone().into_os_string());
    args.push("-w".into());
    args.push(spec.cwd.clone().into());
    for bind in &spec.binds {
        let mut pair = bind.host.clone().into_os_string();
        pair.push(":");
        pair.push(&bind.guest);
        args.push("-b".into());
        args.push(pair);
    }
    args.extend([guest_env.into(), "-i".into(), "--".into()]);
    for (key, value) in &spec.env {
        args.push(format!("{key}={value}").into());
    }
    args.extend(spec.entrypoint_argv.iter().map(OsString::from));

    Ok(ProotCommand { program, args, env })
}

pub(crate) fn check_host(host: &ProotHost) -> Result<(), String> {
    locate_proot(host)?;
    proot_env(host)?;
    Ok(())
}

fn has_nul(value: &OsStr) -> bool {
    value.as_bytes().contains(&0)
}

fn validate(spec: &RuntimeSpec) -> Result<(), String> {
    let argv0 = match spec.entrypoint_argv.first() {
        Some(argv0) if !argv0.is_empty() => argv0,
        _ => return Err("no command to run: entrypoint_argv is empty".into()),
    };
    if spec.entrypoint_argv.iter().any(|arg| arg.contains('\0')) {
        return Err("entrypoint_argv contains a NUL byte".into());
    }
    if argv0.contains('=') {
        return Err(format!(
            "command `{argv0}` contains `=`, which env would read as an assignment"
        ));
    }
    if argv0 == "-" {
        return Err("command `-` would be read by env as `-i`".into());
    }

    let rootfs = &spec.rootfs;
    if has_nul(rootfs.as_os_str()) {
        return Err("rootfs contains a NUL byte".into());
    }
    if !rootfs.is_absolute() {
        return Err(format!(
            "rootfs {} is not an absolute path",
            rootfs.display()
        ));
    }
    match fs::metadata(rootfs) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("rootfs {} is not a directory", rootfs.display())),
        Err(e) => return Err(format!("rootfs {}: {e}", rootfs.display())),
    }

    if spec.cwd.contains('\0') {
        return Err("cwd contains a NUL byte".into());
    }
    if !spec.cwd.starts_with('/') {
        return Err(format!("cwd `{}` is not an absolute guest path", spec.cwd));
    }

    for (i, bind) in spec.binds.iter().enumerate() {
        let host = bind.host.as_os_str();
        if has_nul(host) {
            return Err(format!("binds[{i}].host contains a NUL byte"));
        }
        if host.as_bytes().contains(&b':') {
            return Err(format!("bind host {} contains `:`", bind.host.display()));
        }
        if !bind.host.is_absolute() {
            return Err(format!(
                "bind host {} is not an absolute path",
                bind.host.display()
            ));
        }
        if let Err(e) = fs::metadata(&bind.host) {
            return Err(format!("bind host {}: {e}", bind.host.display()));
        }

        let guest = &bind.guest;
        if guest.contains('\0') {
            return Err(format!("binds[{i}].guest contains a NUL byte"));
        }
        if !guest.starts_with('/')
            || guest::normalize(guest).is_empty()
            || guest.contains(':')
            || guest.ends_with('!')
        {
            return Err(format!("invalid bind guest `{guest}`"));
        }
    }

    for (key, value) in &spec.env {
        if key.contains('\0') {
            return Err(format!("env key {key:?} contains a NUL byte"));
        }
        if key.is_empty() || key.contains('=') {
            return Err(format!("invalid env key {key:?}"));
        }
        if value.contains('\0') {
            return Err(format!("env value for {key:?} contains a NUL byte"));
        }
    }
    Ok(())
}

fn usable_binary(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn locate_proot(host: &ProotHost) -> Result<PathBuf, String> {
    if let Some(path) = &host.proot_override {
        if path.is_absolute() && usable_binary(path) {
            return Ok(path.clone());
        }
        return Err(format!(
            "proot override {} is not an absolute path to an executable file",
            path.display()
        ));
    }

    if let Some(prefix) = host.prefix.as_ref().filter(|p| p.is_absolute()) {
        let candidate = prefix.join("bin/proot");
        if usable_binary(&candidate) {
            return Ok(candidate);
        }
    }

    if let Some(path) = &host.path {
        for entry in std::env::split_paths(path) {
            if !entry.is_absolute() {
                continue;
            }
            let candidate = entry.join("proot");
            if usable_binary(&candidate) {
                return Ok(candidate);
            }
        }
    }

    let prefix = host.prefix.as_ref().map_or_else(
        || "unset".into(),
        |p| p.join("bin/proot").display().to_string(),
    );
    let path = host
        .path
        .as_ref()
        .map_or_else(|| "unset".into(), |p| p.to_string_lossy().into_owned());
    Err(format!(
        "proot not found (searched PREFIX: {prefix}; PATH: {path}); install it with `pkg install proot`"
    ))
}

fn proot_env(host: &ProotHost) -> Result<Vec<(OsString, OsString)>, String> {
    let candidates = [
        host.tmpdir.clone(),
        host.prefix.as_ref().map(|p| p.join("tmp")),
        Some(PathBuf::from("/tmp")),
    ];
    let tmp = candidates
        .into_iter()
        .flatten()
        .find(|dir| dir.is_absolute() && fs::metadata(dir).is_ok_and(|m| m.is_dir()))
        .ok_or_else(|| {
            "no temp directory for proot: set TMPDIR to an existing absolute directory".to_string()
        })?;

    let mut env = vec![("PROOT_TMP_DIR".into(), tmp.into_os_string())];
    match host.no_seccomp.as_ref().map(|v| v.as_bytes()) {
        None | Some(b"") | Some(b"0") => {}
        Some(b"1") => env.push(("PROOT_NO_SECCOMP".into(), "1".into())),
        Some(other) => {
            return Err(format!(
                "GRAFT_PROOT_NO_SECCOMP must be 0 or 1, got {:?}",
                String::from_utf8_lossy(other)
            ))
        }
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use runtime_api::BindMount;

    use super::*;
    use crate::test_support::{executable, Fixture};

    fn strings(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn error_with(f: &Fixture, change: impl FnOnce(&mut RuntimeSpec)) -> String {
        let mut spec = f.spec.clone();
        change(&mut spec);
        build_command(&spec, &f.host).unwrap_err()
    }

    #[test]
    fn argument_order_with_and_without_fake_root() {
        let mut f = Fixture::new();
        let a = f.base.join("a");
        let b = f.base.join("b");
        fs::create_dir(&a).unwrap();
        fs::write(&b, b"").unwrap();
        f.spec.binds = vec![
            BindMount {
                host: b.clone(),
                guest: "/mnt/b".into(),
            },
            BindMount {
                host: a.clone(),
                guest: "/mnt/a".into(),
            },
        ];
        f.spec.env.push(("HOME".into(), "/root".into()));

        let rootfs = f.rootfs.to_str().unwrap();
        let bind_b = format!("{}:/mnt/b", b.display());
        let bind_a = format!("{}:/mnt/a", a.display());
        let mut expected = strings(&[
            "--kill-on-exit",
            "--link2symlink",
            "-0",
            "-r",
            rootfs,
            "-w",
            "/root",
            "-b",
            &bind_b,
            "-b",
            &bind_a,
            "/usr/bin/env",
            "-i",
            "--",
            "PATH=/usr/bin:/bin",
            "HOME=/root",
            "sh",
            "-c",
            "echo hi",
        ]);
        assert_eq!(build_command(&f.spec, &f.host).unwrap().args, expected);

        f.spec.fake_root = false;
        expected.remove(2);
        assert_eq!(build_command(&f.spec, &f.host).unwrap().args, expected);
    }

    #[test]
    fn meta_db_is_ignored() {
        let mut f = Fixture::new();
        let without = build_command(&f.spec, &f.host).unwrap();
        f.spec.meta_db = Some(f.base.join("missing-meta"));
        assert_eq!(build_command(&f.spec, &f.host).unwrap(), without);
    }

    #[test]
    fn rejects_invalid_argv() {
        let f = Fixture::new();
        assert!(error_with(&f, |s| s.entrypoint_argv.clear()).contains("no command"));
        assert!(error_with(&f, |s| s.entrypoint_argv[0].clear()).contains("no command"));
        assert!(
            error_with(&f, |s| s.entrypoint_argv[1] = "a\0b".into()).contains("entrypoint_argv")
        );
        assert!(error_with(&f, |s| s.entrypoint_argv[0] = "a=b".into()).contains("a=b"));
        assert!(error_with(&f, |s| s.entrypoint_argv[0] = "-".into()).contains("`-`"));
    }

    #[test]
    fn rejects_invalid_paths() {
        let f = Fixture::new();
        let missing = f.base.join("missing");
        let file = f.base.join("proot");
        assert!(error_with(&f, |s| s.rootfs = missing).contains("missing"));
        assert!(error_with(&f, |s| s.rootfs = file).contains("not a directory"));
        assert!(error_with(&f, |s| s.rootfs = ".".into()).contains("rootfs ."));
        assert!(error_with(&f, |s| s.cwd = "root".into()).contains("`root`"));
        assert!(error_with(&f, |s| s.cwd = "/a\0".into()).contains("cwd"));
    }

    #[test]
    fn rejects_invalid_binds() {
        let f = Fixture::new();
        let colon = f.base.join("a:b");
        fs::create_dir(&colon).unwrap();
        let cases = [
            (PathBuf::from("."), "/mnt"),
            (f.base.join("missing"), "/mnt"),
            (colon, "/mnt"),
            (f.base.clone(), "mnt"),
            (f.base.clone(), "/"),
            (f.base.clone(), "//"),
            (f.base.clone(), "/."),
            (f.base.clone(), "/.."),
            (f.base.clone(), "/mnt/.."),
            (f.base.clone(), "/mnt:ro"),
            (f.base.clone(), "/mnt!"),
            (f.base.clone(), "/mnt\0"),
        ];
        for (host, guest) in cases {
            let err = error_with(&f, |s| {
                s.binds.push(BindMount {
                    host: host.clone(),
                    guest: guest.into(),
                })
            });
            assert!(err.contains("bind"), "{host:?} -> {guest:?}: {err}");
        }
    }

    #[test]
    fn rejects_invalid_env() {
        let f = Fixture::new();
        for (key, value) in [("", "v"), ("A=B", "v"), ("A\0", "v"), ("A", "v\0")] {
            let err = error_with(&f, |s| s.env.push((key.into(), value.into())));
            assert!(err.contains("env"), "{err}");
        }
    }

    #[test]
    fn passes_env_edge_cases_unchanged() {
        let mut f = Fixture::new();
        f.spec.env = vec![
            ("-K".into(), "-v".into()),
            ("A".into(), "b=c".into()),
            ("E".into(), String::new()),
        ];
        let after_separator = |f: &Fixture| {
            let args = build_command(&f.spec, &f.host).unwrap().args;
            let at = args.iter().position(|a| a == "--").unwrap();
            args[at + 1..].to_vec()
        };
        assert_eq!(
            after_separator(&f),
            strings(&["-K=-v", "A=b=c", "E=", "sh", "-c", "echo hi"])
        );
        f.spec.env.clear();
        assert_eq!(after_separator(&f), strings(&["sh", "-c", "echo hi"]));
    }

    #[test]
    fn locates_proot_in_priority_order() {
        let f = Fixture::new();
        let prefix = f.base.join("prefix");
        let prefix_proot = prefix.join("bin/proot");
        let path_dir = f.base.join("pathdir");
        let path_proot = path_dir.join("proot");
        executable(&prefix_proot);
        executable(&path_proot);

        let mut host = f.host.clone();
        host.prefix = Some(prefix);
        host.path = Some(
            std::env::join_paths([PathBuf::new(), PathBuf::from("relative"), path_dir]).unwrap(),
        );
        let program = |host: &ProotHost| build_command(&f.spec, host).map(|c| c.program);

        assert_eq!(program(&host).unwrap(), f.base.join("proot"));

        host.proot_override = Some(f.base.join("absent"));
        assert!(program(&host).unwrap_err().contains("proot override"));
        host.proot_override = Some("proot".into());
        assert!(program(&host).is_err());

        host.proot_override = None;
        assert_eq!(program(&host).unwrap(), prefix_proot);

        fs::remove_file(&prefix_proot).unwrap();
        assert_eq!(program(&host).unwrap(), path_proot);

        fs::set_permissions(&path_proot, fs::Permissions::from_mode(0o644)).unwrap();
        let err = program(&host).unwrap_err();
        assert!(err.contains("proot not found") && err.contains("pkg install proot"));
    }

    #[test]
    fn proot_environment_is_minimal() {
        let f = Fixture::new();
        let mut host = f.host.clone();
        let tmp = (
            OsString::from("PROOT_TMP_DIR"),
            f.base.clone().into_os_string(),
        );
        let env = |host: &ProotHost| build_command(&f.spec, host).map(|c| c.env);

        assert_eq!(env(&host).unwrap(), vec![tmp.clone()]);
        for off in ["", "0"] {
            host.no_seccomp = Some(off.into());
            assert_eq!(env(&host).unwrap(), vec![tmp.clone()]);
        }
        host.no_seccomp = Some("1".into());
        assert_eq!(
            env(&host).unwrap(),
            vec![tmp, ("PROOT_NO_SECCOMP".into(), "1".into())]
        );
        host.no_seccomp = Some("yes".into());
        assert!(env(&host).unwrap_err().contains("GRAFT_PROOT_NO_SECCOMP"));
    }

    #[test]
    fn chooses_temp_directory() {
        let f = Fixture::new();
        let prefix = f.base.join("prefix");
        let prefix_tmp = prefix.join("tmp");
        fs::create_dir_all(&prefix_tmp).unwrap();
        let mut host = f.host.clone();
        host.prefix = Some(prefix);
        let tmp = |host: &ProotHost| {
            build_command(&f.spec, host).map(|c| PathBuf::from(c.env[0].1.clone()))
        };

        assert_eq!(tmp(&host).unwrap(), f.base);
        host.tmpdir = Some(f.base.join("missing"));
        assert_eq!(tmp(&host).unwrap(), prefix_tmp);
        host.tmpdir = None;
        assert_eq!(tmp(&host).unwrap(), prefix_tmp);

        fs::remove_dir(&prefix_tmp).unwrap();
        if Path::new("/tmp").is_dir() {
            assert_eq!(tmp(&host).unwrap(), PathBuf::from("/tmp"));
        } else {
            assert!(tmp(&host).unwrap_err().contains("TMPDIR"));
        }
    }
}
