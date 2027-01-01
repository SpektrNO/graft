//! Guest `execve` classification and rewrite. Host-testable; no ptrace.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use oci_core::{Follow, RuntimePath};

use crate::elf::{inspect_bytes, rewrite_argv, shebang_argv, FileKind};

pub(crate) const ENOENT: i64 = 2;
pub(crate) const ENOEXEC: i64 = 8;
pub(crate) const EACCES: i64 = 13;
pub(crate) const ELOOP: i64 = 40;

const SHEBANG_CAP: usize = 4;

/// What the child or a rewritten guest `execve` should run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedExec {
    pub host_prog: std::path::PathBuf,
    pub argv: Vec<Vec<u8>>,
    pub guest_elf: String,
}

/// Classify `filename` in guest space and build the host `execve` image.
pub fn prepare_exec(
    paths: &RuntimePath,
    filename: &[u8],
    argv: &[Vec<u8>],
) -> Result<PreparedExec, i64> {
    prepare_at(paths, filename, argv, 0)
}

fn prepare_at(
    paths: &RuntimePath,
    filename: &[u8],
    argv: &[Vec<u8>],
    depth: usize,
) -> Result<PreparedExec, i64> {
    let resolved = paths
        .resolve(filename, Follow::FollowLast)
        .map_err(|errno| -(errno as i64))?;
    let meta = match fs::symlink_metadata(&resolved.host) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(-ENOENT),
        Err(_) => return Err(-EACCES),
    };
    if meta.file_type().is_dir() {
        return Err(-EACCES);
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Err(-EACCES);
    }
    let bytes = fs::read(&resolved.host).map_err(|_| -EACCES)?;
    let kind = inspect_bytes(&bytes).map_err(|_| -ENOEXEC)?;
    match kind {
        FileKind::Shebang {
            interpreter,
            argument,
        } => {
            if depth >= SHEBANG_CAP {
                return Err(-ELOOP);
            }
            let next_argv = shebang_argv(&interpreter, argument.as_deref(), filename, argv);
            prepare_at(paths, &interpreter, &next_argv, depth + 1)
        }
        FileKind::DynamicAarch64 { interp } => {
            rewrite_dynamic(paths, &resolved.guest, argv, &interp)
        }
        FileKind::StaticAarch64 => Ok(PreparedExec {
            host_prog: resolved.host,
            argv: argv.to_vec(),
            guest_elf: resolved.guest,
        }),
    }
}

fn rewrite_dynamic(
    paths: &RuntimePath,
    program_guest: &str,
    argv: &[Vec<u8>],
    interp: &[u8],
) -> Result<PreparedExec, i64> {
    let resolved = paths
        .resolve(interp, Follow::FollowLast)
        .map_err(|errno| -(errno as i64))?;
    if !path_is_executable(&resolved.host) {
        return if resolved.host.exists() {
            Err(-EACCES)
        } else {
            Err(-ENOENT)
        };
    }
    Ok(PreparedExec {
        host_prog: resolved.host,
        argv: rewrite_argv(interp, program_guest.as_bytes(), argv),
        guest_elf: program_guest.to_string(),
    })
}

fn path_is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// True when a prepared exec rewrote a dynamic guest onto a different loader file.
/// The first start maps that guest with the loader. A later `EACCES` start must
/// do the same, or a dynamic command after `/bin/sh` never runs.
pub fn maps_guest_with_loader(host_prog: &Path, guest_host: &Path) -> bool {
    host_prog != guest_host
}

/// Join a relative entrypoint to `cwd`, matching the path slice.
pub fn entrypoint_path(argv0: &str, cwd: &str) -> Vec<u8> {
    if argv0.starts_with('/') {
        argv0.as_bytes().to_vec()
    } else {
        let mut joined = cwd.as_bytes().to_vec();
        if !cwd.ends_with('/') {
            joined.push(b'/');
        }
        joined.extend_from_slice(argv0.as_bytes());
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn root() -> (std::path::PathBuf, RuntimePath) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("graft-exec-{}-{nanos}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir(root.join("lib")).unwrap();
        let paths = RuntimePath::new(root.clone(), Vec::new(), "/".into()).unwrap();
        (root, paths)
    }

    fn write_exec(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn static_elf() -> Vec<u8> {
        elf_with_interp(None)
    }

    fn dynamic_elf(interp: &[u8]) -> Vec<u8> {
        elf_with_interp(Some(interp))
    }

    fn elf_with_interp(interp: Option<&[u8]>) -> Vec<u8> {
        let interp_bytes = interp.map(|s| {
            let mut v = s.to_vec();
            v.push(0);
            v
        });
        let phdrs = if interp_bytes.is_some() { 2 } else { 1 };
        let interp_off = 64 + phdrs * 56;
        let mut bytes = vec![0u8; interp_off + interp_bytes.as_ref().map(|v| v.len()).unwrap_or(0)];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&183u16.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&(phdrs as u16).to_le_bytes());
        bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
        if let Some(interp_bytes) = interp_bytes {
            let off = 64 + 56;
            bytes[off..off + 4].copy_from_slice(&3u32.to_le_bytes());
            bytes[off + 8..off + 16].copy_from_slice(&(interp_off as u64).to_le_bytes());
            bytes[off + 32..off + 40].copy_from_slice(&(interp_bytes.len() as u64).to_le_bytes());
            bytes[interp_off..].copy_from_slice(&interp_bytes);
        }
        bytes
    }

    #[test]
    fn static_exec_keeps_host_path_and_argv() {
        let (root, paths) = root();
        write_exec(&root.join("bin/guest"), &static_elf());
        let prepared = prepare_exec(&paths, b"/bin/guest", &[b"/bin/guest".to_vec()]).unwrap();
        assert_eq!(prepared.host_prog, root.join("bin/guest"));
        assert_eq!(prepared.argv, vec![b"/bin/guest".to_vec()]);
        assert_eq!(prepared.guest_elf, "/bin/guest");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn dynamic_exec_uses_guest_loader_and_argv0() {
        let (root, paths) = root();
        write_exec(
            &root.join("bin/guest"),
            &dynamic_elf(b"/lib/ld-musl-aarch64.so.1"),
        );
        write_exec(&root.join("lib/ld-musl-aarch64.so.1"), &static_elf());
        let prepared =
            prepare_exec(&paths, b"/bin/guest", &[b"guest".to_vec(), b"arg".to_vec()]).unwrap();
        assert_eq!(prepared.host_prog, root.join("lib/ld-musl-aarch64.so.1"));
        assert_eq!(
            prepared.argv,
            vec![
                b"/lib/ld-musl-aarch64.so.1".to_vec(),
                b"--argv0".to_vec(),
                b"guest".to_vec(),
                b"/bin/guest".to_vec(),
                b"arg".to_vec(),
            ]
        );
        assert_eq!(prepared.guest_elf, "/bin/guest");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn glibc_interp_uses_the_same_rewrite() {
        let (root, paths) = root();
        write_exec(
            &root.join("bin/guest"),
            &dynamic_elf(b"/lib/ld-linux-aarch64.so.1"),
        );
        write_exec(&root.join("lib/ld-linux-aarch64.so.1"), &static_elf());
        let prepared = prepare_exec(&paths, b"/bin/guest", &[b"/bin/guest".to_vec()]).unwrap();
        assert_eq!(prepared.host_prog, root.join("lib/ld-linux-aarch64.so.1"));
        assert_eq!(prepared.argv[1], b"--argv0");
        assert_eq!(prepared.argv[3], b"/bin/guest");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn shebang_resolves_in_guest_space() {
        let (root, paths) = root();
        write_exec(&root.join("bin/guest"), &static_elf());
        write_exec(&root.join("bin/script"), b"#!/bin/guest\n");
        fs::create_dir_all(root.join("host-sh-marker")).unwrap();
        let prepared = prepare_exec(&paths, b"/bin/script", &[b"/bin/script".to_vec()]).unwrap();
        assert_eq!(prepared.host_prog, root.join("bin/guest"));
        assert_eq!(prepared.guest_elf, "/bin/guest");
        assert_eq!(prepared.argv[0], b"/bin/guest");
        assert_eq!(prepared.argv[1], b"/bin/script");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn shebang_recursion_past_cap_is_eloop() {
        let (root, paths) = root();
        for i in 0..5 {
            write_exec(
                &root.join(format!("bin/s{i}")),
                format!("#!/bin/s{}\n", i + 1).as_bytes(),
            );
        }
        write_exec(&root.join("bin/s5"), &static_elf());
        let err = prepare_exec(&paths, b"/bin/s0", &[b"/bin/s0".to_vec()]).unwrap_err();
        assert_eq!(err, -ELOOP);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn relative_exec_uses_tracked_cwd() {
        let (root, mut paths) = root();
        write_exec(&root.join("bin/guest"), &static_elf());
        paths.set_cwd("/bin".into()).unwrap();
        let prepared = prepare_exec(&paths, b"guest", &[b"guest".to_vec()]).unwrap();
        assert_eq!(prepared.guest_elf, "/bin/guest");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_host_sh_is_enoent() {
        let (root, paths) = root();
        let err =
            prepare_exec(&paths, b"/system/bin/sh", &[b"/system/bin/sh".to_vec()]).unwrap_err();
        assert_eq!(err, -ENOENT);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn vendored_dynamic_guest_rewrites_to_the_loader() {
        let (root, paths) = root();
        write_exec(
            &root.join("bin/guest"),
            include_bytes!("../fixtures/loader_exec_guest"),
        );
        write_exec(
            &root.join("lib/ld-musl-aarch64.so.1"),
            include_bytes!("../fixtures/ld-musl-aarch64.so.1"),
        );
        let prepared = prepare_exec(&paths, b"/bin/guest", &[b"/bin/guest".to_vec()]).unwrap();
        assert_eq!(prepared.host_prog, root.join("lib/ld-musl-aarch64.so.1"));
        assert_eq!(prepared.argv[0], b"/lib/ld-musl-aarch64.so.1");
        assert_eq!(prepared.guest_elf, "/bin/guest");
        let loader = fs::read(&prepared.host_prog).unwrap();
        assert!(crate::elf::userspace_startable(&loader));
        let guest_host = paths
            .resolve(prepared.guest_elf.as_bytes(), Follow::FollowLast)
            .unwrap()
            .host;
        assert!(maps_guest_with_loader(&prepared.host_prog, &guest_host));
        assert!(!crate::elf::userspace_startable(
            &fs::read(&guest_host).unwrap()
        ));
        assert_eq!(
            crate::elf::interpreter_stack_argv(&prepared.argv).unwrap(),
            vec![b"/bin/guest".to_vec()]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn later_static_start_maps_only_the_program() {
        let (root, paths) = root();
        write_exec(&root.join("bin/guest"), &static_elf());
        let prepared = prepare_exec(&paths, b"/bin/guest", &[b"/bin/guest".to_vec()]).unwrap();
        assert!(!maps_guest_with_loader(
            &prepared.host_prog,
            &prepared.host_prog
        ));
        assert!(crate::elf::userspace_startable(
            &fs::read(&prepared.host_prog).unwrap()
        ));
        assert!(crate::elf::interpreter_stack_argv(&prepared.argv).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_interpreter_is_enoent() {
        let (root, paths) = root();
        write_exec(
            &root.join("bin/guest"),
            &dynamic_elf(b"/lib/ld-musl-aarch64.so.1"),
        );
        let err = prepare_exec(&paths, b"/bin/guest", &[b"/bin/guest".to_vec()]).unwrap_err();
        assert_eq!(err, -ENOENT);
        let _ = fs::remove_dir_all(root);
    }
}
