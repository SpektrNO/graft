//! Locate the guest's own `env` binary inside the rootfs and binds.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use runtime_api::{BindMount, RuntimeSpec};

const CANDIDATES: [&str; 2] = ["/usr/bin/env", "/bin/env"];
const MAX_SYMLINKS: usize = 40;

/// Return the guest path of the first executable `env` candidate.
pub(crate) fn find_env(spec: &RuntimeSpec) -> Result<&'static str, String> {
    CANDIDATES
        .into_iter()
        .find(|candidate| is_executable(&spec.rootfs, &spec.binds, candidate))
        .ok_or_else(|| {
            format!(
                "rootfs {} has no executable /usr/bin/env or /bin/env",
                spec.rootfs.display()
            )
        })
}

fn split(path: &OsStr) -> Vec<OsString> {
    path.as_bytes()
        .split(|&b| b == b'/')
        .filter(|part| !part.is_empty())
        .map(|part| OsStr::from_bytes(part).to_os_string())
        .collect()
}

fn is_executable(rootfs: &Path, binds: &[BindMount], candidate: &str) -> bool {
    let Some(host) = resolve(rootfs, binds, candidate) else {
        return false;
    };
    fs::symlink_metadata(host)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o100 != 0)
}

/// Follow `candidate` in guest space and return the host path of its final node.
fn resolve(rootfs: &Path, binds: &[BindMount], candidate: &str) -> Option<PathBuf> {
    let mut current: Vec<OsString> = Vec::new();
    let mut pending: VecDeque<OsString> = split(OsStr::new(candidate)).into();
    let mut links = 0;

    while let Some(part) = pending.pop_front() {
        if part == "." {
            continue;
        }
        if part == ".." {
            current.pop();
            continue;
        }
        current.push(part);
        let host = to_host(rootfs, binds, &current);
        let meta = match fs::symlink_metadata(&host) {
            Ok(meta) => meta,
            // proot creates the missing parents of a bind mount point.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && !pending.is_empty()
                    && binds
                        .iter()
                        .any(|bind| bind_prefix(bind).starts_with(&current)) =>
            {
                continue;
            }
            Err(_) => return None,
        };
        if meta.file_type().is_symlink() {
            links += 1;
            if links > MAX_SYMLINKS {
                return None;
            }
            let target = fs::read_link(&host).ok()?;
            if target.as_os_str().is_empty() {
                return None;
            }
            current.pop();
            if target.is_absolute() {
                current.clear();
            }
            for component in split(target.as_os_str()).into_iter().rev() {
                pending.push_front(component);
            }
        } else if !pending.is_empty() && !meta.is_dir() {
            return None;
        }
    }
    Some(to_host(rootfs, binds, &current))
}

fn bind_prefix(bind: &BindMount) -> Vec<OsString> {
    let mut prefix = Vec::new();
    for part in split(OsStr::new(&bind.guest)) {
        match part.as_bytes() {
            b"." => {}
            b".." => {
                prefix.pop();
            }
            _ => prefix.push(part),
        }
    }
    prefix
}

fn to_host(rootfs: &Path, binds: &[BindMount], guest: &[OsString]) -> PathBuf {
    let mut base = rootfs;
    let mut matched = 0;
    for bind in binds {
        let prefix = bind_prefix(bind);
        if !prefix.is_empty() && prefix.len() >= matched && guest.starts_with(&prefix) {
            base = &bind.host;
            matched = prefix.len();
        }
    }
    let mut host = base.to_path_buf();
    host.extend(&guest[matched..]);
    host
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::test_support::{executable, Fixture};

    #[test]
    fn prefers_usr_bin_env() {
        let f = Fixture::new();
        executable(&f.rootfs.join("bin/env"));
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));

        fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
        assert_eq!(find_env(&f.spec), Ok("/bin/env"));
    }

    #[test]
    fn follows_absolute_symlink_inside_guest() {
        let f = Fixture::new();
        fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
        executable(&f.rootfs.join("bin/busybox"));
        symlink("/bin/busybox", f.rootfs.join("usr/bin/env")).unwrap();
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }

    #[test]
    fn follows_relative_directory_symlink() {
        let f = Fixture::new();
        fs::remove_dir_all(f.rootfs.join("usr")).unwrap();
        executable(&f.rootfs.join("system/usr/bin/env"));
        symlink("system/usr", f.rootfs.join("usr")).unwrap();
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }

    #[test]
    fn parent_components_stop_at_guest_root() {
        let f = Fixture::new();
        fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
        executable(&f.rootfs.join("bin/busybox"));
        symlink("../../../.././bin/busybox", f.rootfs.join("usr/bin/env")).unwrap();
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }

    #[test]
    fn unusable_env_fails() {
        let f = Fixture::new();
        let env = f.rootfs.join("usr/bin/env");

        fs::set_permissions(&env, fs::Permissions::from_mode(0o644)).unwrap();
        let err = find_env(&f.spec).unwrap_err();
        assert!(err.contains("/usr/bin/env") && err.contains("/bin/env"));

        fs::remove_file(&env).unwrap();
        assert!(find_env(&f.spec).is_err());

        symlink("loop", &env).unwrap();
        symlink("env", f.rootfs.join("usr/bin/loop")).unwrap();
        assert!(find_env(&f.spec).is_err());
    }

    #[test]
    fn looks_through_binds() {
        let mut f = Fixture::new();
        fs::remove_dir_all(f.rootfs.join("usr")).unwrap();
        let bound = f.base.join("bound");
        executable(&bound.join("env"));
        f.spec.binds.push(BindMount {
            host: bound,
            guest: "/usr/bin".into(),
        });
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));

        let empty = f.base.join("empty");
        fs::create_dir(&empty).unwrap();
        f.spec.binds.push(BindMount {
            host: empty,
            guest: "/usr/bin".into(),
        });
        assert!(find_env(&f.spec).is_err());
    }
}
