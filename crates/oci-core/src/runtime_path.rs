//! Runtime guest-path resolution.
//!
//! Canonicalizes a guest path in guest space, follows or refuses the last
//! symlink, and maps the result onto the rootfs or a bind. This module stays
//! free of ptrace.

use std::collections::VecDeque;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const MAX_SYMLINK_FOLLOWS: usize = 40;
const PATH_MAX: usize = 4096;

/// Whether the last path component is followed when it is a symlink.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Follow {
    FollowLast,
    NoFollowLast,
}

/// A host bind visible at an absolute guest path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BindSpec {
    pub host: PathBuf,
    pub guest: String,
}

/// A resolved guest lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedPath {
    pub host: PathBuf,
    pub guest: String,
}

/// Rootfs, binds, and the tracked guest working directory.
#[derive(Clone, Debug)]
pub struct RuntimePath {
    rootfs: PathBuf,
    binds: Vec<BindSpec>,
    cwd: String,
}

impl RuntimePath {
    /// Build a resolver. `cwd` must be an absolute guest path.
    pub fn new(rootfs: PathBuf, binds: Vec<BindSpec>, cwd: String) -> Result<Self, i32> {
        if !cwd.starts_with('/') {
            return Err(libc_errno::EINVAL);
        }
        let cwd = normalize_guest(&cwd)?;
        Ok(Self { rootfs, binds, cwd })
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub fn rootfs(&self) -> &Path {
        &self.rootfs
    }

    pub fn set_cwd(&mut self, guest: String) -> Result<(), i32> {
        if !guest.starts_with('/') {
            return Err(libc_errno::EINVAL);
        }
        self.cwd = normalize_guest(&guest)?;
        Ok(())
    }

    /// Resolve `path` against this rootfs, bind list, and cwd.
    pub fn resolve(&self, path: &[u8], follow: Follow) -> Result<ResolvedPath, i32> {
        self.resolve_at(&self.cwd, path, follow)
    }

    /// Resolve `path` from an absolute guest start directory.
    ///
    /// An absolute `path` ignores `start` and walks from guest `/`. A relative
    /// `path` walks from `start`. `start` must be an absolute guest path.
    pub fn resolve_at(
        &self,
        start: &str,
        path: &[u8],
        follow: Follow,
    ) -> Result<ResolvedPath, i32> {
        if path.is_empty() {
            return Err(libc_errno::ENOENT);
        }
        if path.len() >= PATH_MAX {
            return Err(libc_errno::ENAMETOOLONG);
        }
        if path.contains(&0) {
            return Err(libc_errno::ENOENT);
        }
        let path = std::str::from_utf8(path).map_err(|_| libc_errno::ENOENT)?;
        let start = if path.starts_with('/') {
            "/".to_string()
        } else {
            if !start.starts_with('/') {
                return Err(libc_errno::EINVAL);
            }
            normalize_guest(start)?
        };
        let guest = self.walk(&start, path, follow)?;
        let host = self.to_host(&guest)?;
        Ok(ResolvedPath { host, guest })
    }

    /// True when reverse-map of `host` used a bind host prefix.
    pub fn maps_to_bind(&self, host: &Path) -> bool {
        self.binds
            .iter()
            .any(|bind| strip_host_prefix(host, &bind.host).is_some())
    }

    /// Reverse-map a host path to a guest path.
    ///
    /// The longest matching bind host prefix wins. Otherwise a host path under
    /// `rootfs` becomes the guest path with that prefix removed. A host path
    /// outside the rootfs and every bind host is a miss.
    pub fn to_guest(&self, host: &Path) -> Option<String> {
        let mut best: Option<(&BindSpec, PathBuf)> = None;
        for bind in &self.binds {
            if let Some(rest) = strip_host_prefix(host, &bind.host) {
                let better = best.as_ref().is_none_or(|(prev, _)| {
                    bind.host.as_os_str().len() > prev.host.as_os_str().len()
                });
                if better {
                    best = Some((bind, rest));
                }
            }
        }
        if let Some((bind, rest)) = best {
            return join_host_guest(&bind.guest, &rest);
        }
        let rest = strip_host_prefix(host, &self.rootfs)?;
        join_host_guest("/", &rest)
    }

    fn walk(&self, start: &str, path: &str, follow: Follow) -> Result<String, i32> {
        let mut current = split_guest(start);
        let mut pending: VecDeque<String> = split_components(path);
        let mut follows = 0usize;

        while let Some(part) = pending.pop_front() {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                self.pop_dotdot(&mut current);
                continue;
            }
            current.push(part);
            let is_last = pending.is_empty();
            let guest = join_guest(&current);
            let host = self.to_host(&guest)?;
            let meta = match fs::symlink_metadata(&host) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    if is_last {
                        return Ok(guest);
                    }
                    // Missing parents stay in the path so the kernel can
                    // report ENOENT for the original lookup.
                    while let Some(rest) = pending.pop_front() {
                        if rest.is_empty() || rest == "." {
                            continue;
                        }
                        if rest == ".." {
                            self.pop_dotdot(&mut current);
                            continue;
                        }
                        current.push(rest);
                    }
                    return Ok(join_guest(&current));
                }
                Err(_) => return Err(libc_errno::EIO),
            };
            if meta.file_type().is_symlink() && (!is_last || follow == Follow::FollowLast) {
                follows += 1;
                if follows > MAX_SYMLINK_FOLLOWS {
                    return Err(libc_errno::ELOOP);
                }
                let target = fs::read_link(&host).map_err(|_| libc_errno::EIO)?;
                current.pop();
                self.prepend_target(&mut current, &target, &mut pending)?;
            }
        }
        Ok(join_guest(&current))
    }

    fn pop_dotdot(&self, current: &mut Vec<String>) {
        if current.is_empty() {
            return;
        }
        let guest = join_guest(current);
        if let Some(bind) = self.matching_bind(&guest) {
            if guest == bind.guest {
                return;
            }
        }
        current.pop();
    }

    fn matching_bind(&self, guest: &str) -> Option<&BindSpec> {
        let mut best: Option<&BindSpec> = None;
        for bind in &self.binds {
            if guest_matches(guest, &bind.guest)
                && best.is_none_or(|prev| bind.guest.len() > prev.guest.len())
            {
                best = Some(bind);
            }
        }
        best
    }

    fn to_host(&self, guest: &str) -> Result<PathBuf, i32> {
        if let Some(bind) = self.matching_bind(guest) {
            let rest = guest
                .strip_prefix(&bind.guest)
                .unwrap_or("")
                .trim_start_matches('/');
            let mut host = bind.host.clone();
            if !rest.is_empty() {
                for part in rest.split('/') {
                    if part.is_empty() || part == "." {
                        continue;
                    }
                    if part == ".." {
                        return Err(libc_errno::ENOENT);
                    }
                    host.push(part);
                }
            }
            if !host_stays_under(&host, &bind.host) {
                return Err(libc_errno::ENOENT);
            }
            return Ok(host);
        }
        let mut host = self.rootfs.clone();
        if guest != "/" {
            for part in guest.trim_start_matches('/').split('/') {
                if part.is_empty() || part == "." {
                    continue;
                }
                if part == ".." {
                    return Err(libc_errno::ENOENT);
                }
                host.push(part);
            }
        }
        if !host_stays_under(&host, &self.rootfs) {
            return Err(libc_errno::ENOENT);
        }
        Ok(host)
    }
}

fn guest_matches(path: &str, prefix: &str) -> bool {
    path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

fn host_stays_under(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

fn strip_host_prefix(host: &Path, root: &Path) -> Option<PathBuf> {
    if host == root {
        return Some(PathBuf::new());
    }
    host.strip_prefix(root).ok().map(Path::to_path_buf)
}

fn join_host_guest(guest_root: &str, rest: &Path) -> Option<String> {
    let mut guest = if guest_root == "/" {
        String::from("/")
    } else {
        guest_root.to_string()
    };
    for part in rest.iter() {
        let part = part.to_str()?;
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        if guest != "/" {
            guest.push('/');
        }
        guest.push_str(part);
    }
    Some(guest)
}

fn split_guest(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn split_components(path: &str) -> VecDeque<String> {
    path.split('/')
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

fn join_guest(parts: &[String]) -> String {
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn normalize_guest(path: &str) -> Result<String, i32> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop();
            continue;
        }
        parts.push(part.to_string());
    }
    Ok(join_guest(&parts))
}

impl RuntimePath {
    fn prepend_target(
        &self,
        current: &mut Vec<String>,
        target: &Path,
        pending: &mut VecDeque<String>,
    ) -> Result<(), i32> {
        let bytes = target.as_os_str().as_bytes();
        if bytes.is_empty() {
            return Err(libc_errno::ENOENT);
        }
        let target = std::str::from_utf8(bytes).map_err(|_| libc_errno::ENOENT)?;
        let mut prefix = VecDeque::new();
        if target.starts_with('/') {
            current.clear();
        }
        for part in target.split('/') {
            if part.is_empty() || part == "." {
                continue;
            }
            if part == ".." {
                self.pop_dotdot(current);
                continue;
            }
            prefix.push_back(part.to_string());
        }
        while let Some(rest) = pending.pop_front() {
            prefix.push_back(rest);
        }
        *pending = prefix;
        Ok(())
    }
}

/// Linux errno numbers used by the resolver. Kept numeric so this crate does
/// not depend on a particular libc binding for every target.
pub mod libc_errno {
    pub const ENOENT: i32 = 2;
    pub const EIO: i32 = 5;
    pub const ELOOP: i32 = 40;
    pub const ENAMETOOLONG: i32 = 36;
    pub const EINVAL: i32 = 22;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir()
                .join(format!("graft-runtime-path-{}-{nanos}", std::process::id()));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("etc")).unwrap();
            fs::write(root.join("etc/hostname"), b"guest\n").unwrap();
            fs::create_dir(root.join("bin")).unwrap();
            symlink("/etc/hostname", root.join("etc/hostname.link")).unwrap();
            symlink("missing", root.join("etc/dangling")).unwrap();
            Self(root)
        }

        fn resolver(&self, cwd: &str) -> RuntimePath {
            RuntimePath::new(self.0.clone(), Vec::new(), cwd.to_string()).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn maps_absolute_and_relative_paths_under_rootfs() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/etc");
        let abs = resolver
            .resolve(b"/etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(abs.host, fixture.0.join("etc/hostname"));
        let rel = resolver.resolve(b"hostname", Follow::FollowLast).unwrap();
        assert_eq!(rel.host, fixture.0.join("etc/hostname"));
        assert_eq!(rel.guest, "/etc/hostname");
    }

    #[test]
    fn dot_and_dotdot_stay_inside_guest_root() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve(b"/etc/./../etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(resolved.guest, "/etc/hostname");
        let root = resolver.resolve(b"/../../etc", Follow::FollowLast).unwrap();
        assert_eq!(root.guest, "/etc");
    }

    #[test]
    fn absolute_symlink_restarts_at_guest_root() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve(b"/etc/hostname.link", Follow::FollowLast)
            .unwrap();
        assert_eq!(resolved.host, fixture.0.join("etc/hostname"));
        assert!(!resolved.host.starts_with("/etc/hostname"));
    }

    #[test]
    fn nofollow_leaves_the_last_symlink() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve(b"/etc/hostname.link", Follow::NoFollowLast)
            .unwrap();
        assert_eq!(resolved.host, fixture.0.join("etc/hostname.link"));
    }

    #[test]
    fn symlink_loop_returns_eloop() {
        let fixture = Fixture::new();
        symlink("loop-b", fixture.0.join("loop-a")).unwrap();
        symlink("loop-a", fixture.0.join("loop-b")).unwrap();
        let resolver = fixture.resolver("/");
        let err = resolver
            .resolve(b"/loop-a", Follow::FollowLast)
            .unwrap_err();
        assert_eq!(err, libc_errno::ELOOP);
    }

    #[test]
    fn longest_bind_prefix_wins() {
        let fixture = Fixture::new();
        let host_dev = fixture.0.join("host-dev");
        fs::create_dir(&host_dev).unwrap();
        fs::write(host_dev.join("null"), b"short").unwrap();
        let host_null = fixture.0.join("host-null");
        fs::write(&host_null, b"long").unwrap();
        let resolver = RuntimePath::new(
            fixture.0.clone(),
            vec![
                BindSpec {
                    host: host_dev.clone(),
                    guest: "/dev".into(),
                },
                BindSpec {
                    host: host_null.clone(),
                    guest: "/dev/null".into(),
                },
            ],
            "/".into(),
        )
        .unwrap();
        let resolved = resolver.resolve(b"/dev/null", Follow::FollowLast).unwrap();
        assert_eq!(resolved.host, host_null);
    }

    #[test]
    fn missing_guest_system_shell_stays_under_rootfs() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve(b"/system/bin/sh", Follow::FollowLast)
            .unwrap();
        assert_eq!(resolved.host, fixture.0.join("system/bin/sh"));
        assert_ne!(resolved.host, PathBuf::from("/system/bin/sh"));
    }

    #[test]
    fn empty_path_is_enoent() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        assert_eq!(
            resolver.resolve(b"", Follow::FollowLast).unwrap_err(),
            libc_errno::ENOENT
        );
    }

    #[test]
    fn lexical_dotdot_cannot_escape_the_rootfs() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve(b"/../../etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(resolved.host, fixture.0.join("etc/hostname"));
        assert!(resolved.host.starts_with(&fixture.0));
    }

    #[test]
    fn bind_root_dotdot_stops_for_paths_and_symlink_targets() {
        let fixture = Fixture::new();
        let bind_host = fixture.0.join("bindhost");
        fs::create_dir(&bind_host).unwrap();
        fs::write(bind_host.join("note"), b"bind\n").unwrap();
        symlink("../etc/hostname", bind_host.join("escape.link")).unwrap();
        let resolver = RuntimePath::new(
            fixture.0.clone(),
            vec![BindSpec {
                host: bind_host.clone(),
                guest: "/mnt".into(),
            }],
            "/".into(),
        )
        .unwrap();
        let walked = resolver
            .resolve(b"/mnt/../etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(walked.guest, "/mnt/etc/hostname");
        let linked = resolver
            .resolve(b"/mnt/escape.link", Follow::FollowLast)
            .unwrap();
        assert_eq!(linked.guest, "/mnt/etc/hostname");
        assert_eq!(linked.host, bind_host.join("etc/hostname"));
    }

    #[test]
    fn reverse_map_strips_the_rootfs_prefix() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        assert_eq!(
            resolver
                .to_guest(&fixture.0.join("etc/hostname"))
                .as_deref(),
            Some("/etc/hostname")
        );
        assert_eq!(resolver.to_guest(&fixture.0).as_deref(), Some("/"));
    }

    #[test]
    fn reverse_map_longest_bind_host_prefix_wins() {
        let fixture = Fixture::new();
        let host_dev = fixture.0.join("host-dev");
        fs::create_dir(&host_dev).unwrap();
        fs::write(host_dev.join("null"), b"short").unwrap();
        let host_null = fixture.0.join("host-null");
        fs::write(&host_null, b"long").unwrap();
        let resolver = RuntimePath::new(
            fixture.0.clone(),
            vec![
                BindSpec {
                    host: host_dev.clone(),
                    guest: "/dev".into(),
                },
                BindSpec {
                    host: host_null.clone(),
                    guest: "/dev/null".into(),
                },
            ],
            "/".into(),
        )
        .unwrap();
        assert_eq!(resolver.to_guest(&host_null).as_deref(), Some("/dev/null"));
        assert_eq!(
            resolver.to_guest(&host_dev.join("null")).as_deref(),
            Some("/dev/null")
        );
    }

    #[test]
    fn maps_to_bind_only_for_bind_host_paths() {
        let fixture = Fixture::new();
        let bind_host = fixture.0.join("bindhost");
        fs::create_dir(&bind_host).unwrap();
        fs::write(bind_host.join("note"), b"bind\n").unwrap();
        let paths = RuntimePath::new(
            fixture.0.clone(),
            vec![BindSpec {
                host: bind_host.clone(),
                guest: "/mnt".into(),
            }],
            "/".into(),
        )
        .unwrap();
        assert!(paths.maps_to_bind(&bind_host.join("note")));
        assert!(!paths.maps_to_bind(&fixture.0.join("etc/hostname")));
    }

    #[test]
    fn reverse_map_misses_a_host_path_outside_rootfs_and_binds() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        assert_eq!(resolver.to_guest(Path::new("/etc/hostname")), None);
        assert_eq!(resolver.to_guest(Path::new("/system/bin/sh")), None);
    }

    #[test]
    fn resolve_at_etc_matches_absolute_hostname() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let from_dir = resolver
            .resolve_at("/etc", b"hostname", Follow::FollowLast)
            .unwrap();
        let absolute = resolver
            .resolve(b"/etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(from_dir.host, absolute.host);
        assert_eq!(from_dir.guest, "/etc/hostname");
    }

    #[test]
    fn resolve_at_dotdot_cannot_climb_above_guest_root_or_bind() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let root = resolver
            .resolve_at("/etc", b"../../etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(root.guest, "/etc/hostname");
        let bind_host = fixture.0.join("bindhost");
        fs::create_dir(&bind_host).unwrap();
        fs::write(bind_host.join("note"), b"bind\n").unwrap();
        let resolver = RuntimePath::new(
            fixture.0.clone(),
            vec![BindSpec {
                host: bind_host.clone(),
                guest: "/mnt".into(),
            }],
            "/".into(),
        )
        .unwrap();
        let walked = resolver
            .resolve_at("/mnt", b"../etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(walked.guest, "/mnt/etc/hostname");
        assert_eq!(walked.host, bind_host.join("etc/hostname"));
    }

    #[test]
    fn absolute_path_ignores_resolve_at_start() {
        let fixture = Fixture::new();
        let resolver = fixture.resolver("/");
        let resolved = resolver
            .resolve_at("/bin", b"/etc/hostname", Follow::FollowLast)
            .unwrap();
        assert_eq!(resolved.guest, "/etc/hostname");
        assert_eq!(resolved.host, fixture.0.join("etc/hostname"));
    }
}
