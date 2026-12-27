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
const L2S_PREFIX: &[u8] = b".l2s.";

/// Return the guest path of the first executable `env` candidate.
pub(crate) fn find_env(spec: &RuntimeSpec) -> Result<&'static str, String> {
    let guest = GuestFs::new(&spec.rootfs, &spec.binds);
    CANDIDATES
        .into_iter()
        .find(|candidate| guest.as_ref().is_some_and(|g| g.is_executable(candidate)))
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

/// Lexically normalized components of an absolute guest path.
pub(crate) fn normalize(path: &str) -> Vec<OsString> {
    let mut parts = Vec::new();
    for part in split(OsStr::new(path)) {
        match part.as_bytes() {
            b"." => {}
            b".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts
}

/// A bind with its canonical host path and resolved guest path.
struct Binding {
    host: PathBuf,
    guest: Vec<OsString>,
}

/// The guest filesystem as `proot` sets it up.
struct GuestFs {
    rootfs: PathBuf,
    binds: Vec<Binding>,
}

impl GuestFs {
    fn new(rootfs: &Path, binds: &[BindMount]) -> Option<Self> {
        let mut fs_view = Self {
            rootfs: fs::canonicalize(rootfs).ok()?,
            binds: Vec::new(),
        };
        let mut pending: Vec<&BindMount> = binds.iter().collect();
        pending.sort_by_key(|bind| normalize(&bind.guest).len());
        for bind in pending {
            let Ok(host) = fs::canonicalize(&bind.host) else {
                continue;
            };
            let deref_final = !host.is_dir() || bind.guest.ends_with('/');
            let Some(guest) = fs_view.walk(OsStr::new(&bind.guest), deref_final, true) else {
                continue;
            };
            fs_view.binds.retain(|b| b.guest != guest);
            fs_view.binds.push(Binding { host, guest });
        }
        Some(fs_view)
    }

    fn is_executable(&self, candidate: &str) -> bool {
        let Some(guest) = self.walk(OsStr::new(candidate), true, false) else {
            return false;
        };
        fs::symlink_metadata(self.to_host(&guest))
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o100 != 0)
    }

    fn to_host(&self, guest: &[OsString]) -> PathBuf {
        let mut base = &self.rootfs;
        let mut matched = 0;
        for bind in &self.binds {
            if bind.guest.len() >= matched && guest.starts_with(&bind.guest) {
                base = &bind.host;
                matched = bind.guest.len();
            }
        }
        let mut host = base.clone();
        host.extend(&guest[matched..]);
        host
    }

    /// Resolve `path` in guest space and return its canonical guest components.
    /// With `glue`, missing components are accepted, as when `proot` sets up a bind.
    fn walk(&self, path: &OsStr, deref_final: bool, glue: bool) -> Option<Vec<OsString>> {
        let mut current: Vec<OsString> = Vec::new();
        let mut pending: VecDeque<OsString> = split(path).into();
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
            let host = self.to_host(&current);
            let meta = match fs::symlink_metadata(&host) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // proot creates the missing parents of a bind mount point.
                    let mount_parent = !pending.is_empty()
                        && self
                            .binds
                            .iter()
                            .any(|bind| bind.guest.starts_with(&current));
                    if glue || mount_parent {
                        continue;
                    }
                    return None;
                }
                Err(_) => return None,
            };
            if meta.file_type().is_symlink() {
                if pending.is_empty() && !deref_final {
                    break;
                }
                links += 1;
                if links > MAX_SYMLINKS {
                    return None;
                }
                let target = fs::read_link(&host).ok()?;
                if target.as_os_str().is_empty() {
                    return None;
                }
                current.pop();
                let components = match self.l2s_guest_path(&target) {
                    Some(mapped) => {
                        current.clear();
                        mapped
                    }
                    None => {
                        if target.is_absolute() {
                            current.clear();
                        }
                        split(target.as_os_str())
                    }
                };
                for component in components.into_iter().rev() {
                    pending.push_front(component);
                }
            } else if !pending.is_empty() && !meta.is_dir() {
                return None;
            }
        }
        Some(current)
    }

    /// Map a `--link2symlink` host target back into guest space.
    fn l2s_guest_path(&self, target: &Path) -> Option<Vec<OsString>> {
        if !target.is_absolute() || !is_l2s_name(target.file_name()?.as_bytes()) {
            return None;
        }
        if target
            .as_os_str()
            .as_bytes()
            .split(|&b| b == b'/')
            .any(|part| part == b"..")
        {
            return None;
        }
        let mut best: Option<(&Path, &[OsString])> = None;
        let roots = std::iter::once((self.rootfs.as_path(), &[][..])).chain(
            self.binds
                .iter()
                .map(|bind| (bind.host.as_path(), bind.guest.as_slice())),
        );
        for (host, guest) in roots {
            let longer = best.is_none_or(|(b, _)| host.as_os_str().len() > b.as_os_str().len());
            if longer && target.starts_with(host) {
                best = Some((host, guest));
            }
        }
        let (host, guest) = best?;
        let mut mapped = guest.to_vec();
        mapped.extend(split(target.strip_prefix(host).ok()?.as_os_str()));
        Some(mapped)
    }
}

/// `.l2s.<name>NNNN` or `.l2s.<name>NNNN.<count>`.
fn is_l2s_name(name: &[u8]) -> bool {
    let Some(rest) = name.strip_prefix(L2S_PREFIX) else {
        return false;
    };
    let ends_with_slot = |s: &[u8]| s.len() >= 4 && s[s.len() - 4..].iter().all(u8::is_ascii_digit);
    if ends_with_slot(rest) {
        return true;
    }
    let Some(dot) = rest.iter().rposition(|&b| b == b'.') else {
        return false;
    };
    let count = &rest[dot + 1..];
    ends_with_slot(&rest[..dot])
        && (4..=9).contains(&count.len())
        && count.iter().all(u8::is_ascii_digit)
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

    /// Replace `file` with the chain `--link2symlink` writes for a hard link.
    fn link2symlink(file: &Path, count: &str) {
        let dir = fs::canonicalize(file.parent().unwrap()).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        let middle = dir.join(format!(".l2s.{name}0001"));
        let backing = dir.join(format!(".l2s.{name}0001.{count}"));
        fs::rename(file, &backing).unwrap();
        symlink(&backing, &middle).unwrap();
        symlink(&middle, file).unwrap();
    }

    #[test]
    fn follows_link2symlink_chains() {
        for count in ["0002", "10000"] {
            let mut f = Fixture::new();
            let busybox = f.rootfs.join("bin/busybox");
            executable(&busybox);
            fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
            symlink("/bin/busybox", f.rootfs.join("usr/bin/env")).unwrap();
            link2symlink(&busybox, count);
            assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));

            // The chain names the canonical rootfs even when the spec uses a symlink.
            let alias = f.base.join("alias");
            symlink(&f.rootfs, &alias).unwrap();
            f.spec.rootfs = alias;
            assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
        }
    }

    #[test]
    fn follows_link2symlink_chains_inside_binds() {
        let mut f = Fixture::new();
        let bound = f.base.join("bound");
        executable(&bound.join("env"));
        link2symlink(&bound.join("env"), "0002");
        f.spec.binds.push(BindMount {
            host: bound,
            guest: "/usr/bin".into(),
        });
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }

    #[test]
    fn recognizes_only_link2symlink_names() {
        assert!(is_l2s_name(b".l2s.busybox0001"));
        assert!(is_l2s_name(b".l2s.a.b0001.0002"));
        assert!(!is_l2s_name(b"busybox0001"));
        assert!(!is_l2s_name(b".l2s.busybox"));
        assert!(!is_l2s_name(b".l2s.busybox0001.2"));
    }

    #[test]
    fn canonicalizes_symlinked_bind_hosts() {
        let mut f = Fixture::new();
        fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
        let bound = f.base.join("bound");
        executable(&bound.join("env"));
        let alias = f.base.join("alias");
        symlink(&bound, &alias).unwrap();
        f.spec.binds.push(BindMount {
            host: alias,
            guest: "/usr/bin".into(),
        });
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }

    #[test]
    fn resolves_bind_guests_through_intermediate_symlinks() {
        let mut f = Fixture::new();
        fs::rename(f.rootfs.join("usr"), f.rootfs.join("u")).unwrap();
        symlink("/u", f.rootfs.join("usr")).unwrap();
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));

        let empty = f.base.join("empty");
        fs::create_dir(&empty).unwrap();
        f.spec.binds.push(BindMount {
            host: empty,
            guest: "/usr/bin".into(),
        });
        assert!(find_env(&f.spec).is_err());
    }

    #[test]
    fn file_binds_replace_the_target_of_a_guest_symlink() {
        let mut f = Fixture::new();
        executable(&f.rootfs.join("bin/busybox"));
        fs::remove_file(f.rootfs.join("usr/bin/env")).unwrap();
        symlink("/bin/busybox", f.rootfs.join("usr/bin/env")).unwrap();
        let plain = f.base.join("plain");
        fs::write(&plain, b"").unwrap();
        f.spec.binds.push(BindMount {
            host: plain,
            guest: "/usr/bin/env".into(),
        });
        assert!(find_env(&f.spec).is_err());
    }

    #[test]
    fn directory_binds_keep_a_final_guest_symlink() {
        let mut f = Fixture::new();
        fs::remove_dir_all(f.rootfs.join("usr/bin")).unwrap();
        fs::create_dir(f.rootfs.join("elsewhere")).unwrap();
        symlink("/elsewhere", f.rootfs.join("usr/bin")).unwrap();
        let bound = f.base.join("bound");
        executable(&bound.join("env"));
        f.spec.binds.push(BindMount {
            host: bound,
            guest: "/usr/bin".into(),
        });
        assert_eq!(find_env(&f.spec), Ok("/usr/bin/env"));
    }
}
