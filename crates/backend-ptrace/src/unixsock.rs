//! Pathname `AF_UNIX` address classify, encode, and short-alias bookkeeping.
//!
//! This module does not call ptrace. The tracer reads guest memory, asks these
//! helpers what to rewrite, and writes the result into a scratch slot.

use std::collections::HashMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Linux `AF_UNIX`.
pub(crate) const AF_UNIX: u16 = 1;
/// `sizeof(sockaddr_un)` on Linux: family plus 108-byte `sun_path`.
pub(crate) const SOCKADDR_UN_LEN: usize = 110;
/// `sun_path` capacity, including a trailing NUL for a pathname.
pub(crate) const SUN_PATH_LEN: usize = 108;
/// Spec cap: a larger `addrlen` is `EINVAL`.
pub(crate) const MAX_ADDRLEN: i64 = 128;
/// Longest pathname that fits `sun_path` with a trailing NUL.
pub(crate) const MAX_PATHNAME: usize = SUN_PATH_LEN - 1;

const EINVAL: i64 = 22;
const EFAULT: i64 = 14;

/// What a guest socket address is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UnixAddr {
    /// `addrlen == 2`: family only.
    Unnamed,
    /// Leading NUL in `sun_path`. Not a filesystem path.
    Abstract,
    /// Filesystem pathname, without a trailing NUL.
    Pathname(Vec<u8>),
    /// `sa_family` is not `AF_UNIX`.
    OtherFamily,
}

/// Decode a guest `sockaddr` buffer.
///
/// A negative `addrlen` or an `addrlen` larger than 128 is `EINVAL`. An
/// `addrlen` smaller than 2 cannot hold a family and is `EINVAL`.
pub(crate) fn classify(bytes: &[u8], addrlen: i64) -> Result<UnixAddr, i64> {
    if addrlen < 0 || addrlen > MAX_ADDRLEN {
        return Err(EINVAL);
    }
    if addrlen < 2 {
        return Err(EINVAL);
    }
    if bytes.len() < 2 {
        return Err(EFAULT);
    }
    let family = u16::from_le_bytes([bytes[0], bytes[1]]);
    if family != AF_UNIX {
        return Ok(UnixAddr::OtherFamily);
    }
    if addrlen == 2 {
        return Ok(UnixAddr::Unnamed);
    }
    let path_len = (addrlen as usize).saturating_sub(2).min(SUN_PATH_LEN);
    if bytes.len() < 2 + path_len.min(1) && path_len > 0 {
        return Err(EFAULT);
    }
    if bytes.len() < 2 {
        return Err(EFAULT);
    }
    let available = bytes.len().saturating_sub(2).min(path_len);
    if available == 0 {
        return Ok(UnixAddr::Unnamed);
    }
    if bytes[2] == 0 {
        return Ok(UnixAddr::Abstract);
    }
    let raw = &bytes[2..2 + available];
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    if end == 0 {
        return Ok(UnixAddr::Abstract);
    }
    Ok(UnixAddr::Pathname(raw[..end].to_vec()))
}

/// Encode a pathname `sockaddr_un`. `addrlen` is `2 + path.len() + 1`.
pub(crate) fn encode_pathname(path: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + path.len() + 1);
    out.extend_from_slice(&AF_UNIX.to_le_bytes());
    out.extend_from_slice(path);
    out.push(0);
    out
}

/// Unnamed `AF_UNIX` address used on a reverse-map miss (D5 A).
pub(crate) fn encode_unnamed() -> Vec<u8> {
    AF_UNIX.to_le_bytes().to_vec()
}

/// True when `path` plus a trailing NUL does not fit `sun_path`.
pub(crate) fn needs_alias(path: &[u8]) -> bool {
    path.len() > MAX_PATHNAME
}

/// Host-side short aliases for translated paths that exceed `sun_path` (D4 A).
#[derive(Debug, Default)]
pub(crate) struct AliasTable {
    dir: Option<PathBuf>,
    next: u32,
    by_alias: HashMap<Vec<u8>, AliasRec>,
    by_host: HashMap<PathBuf, Vec<u8>>,
}

#[derive(Clone, Debug)]
struct AliasRec {
    host: PathBuf,
    guest: String,
}

impl AliasTable {
    /// Short path the kernel can bind or connect. Creates the alias directory
    /// on first use.
    pub(crate) fn alias_for(&mut self, host: &Path, guest: &str) -> Result<Vec<u8>, i64> {
        if let Some(existing) = self.by_host.get(host) {
            return Ok(existing.clone());
        }
        let dir = self.ensure_dir()?;
        self.next = self.next.saturating_add(1);
        let alias = dir.join(format!("s{}", self.next));
        let alias_bytes = alias.as_os_str().as_bytes().to_vec();
        if needs_alias(&alias_bytes) {
            return Err(36); // ENAMETOOLONG: even the alias does not fit.
        }
        self.by_host.insert(host.to_path_buf(), alias_bytes.clone());
        self.by_alias.insert(
            alias_bytes.clone(),
            AliasRec {
                host: host.to_path_buf(),
                guest: guest.to_string(),
            },
        );
        Ok(alias_bytes)
    }

    /// Guest path for a kernel-returned alias, if this table owns it.
    pub(crate) fn guest_of_alias(&self, path: &[u8]) -> Option<&str> {
        self.by_alias.get(path).map(|rec| rec.guest.as_str())
    }

    /// After a successful bind at `alias`, place a node at the translated host
    /// path so the guest tree contains the socket name.
    pub(crate) fn publish_bind(&self, alias: &[u8]) {
        let Some(rec) = self.by_alias.get(alias) else {
            return;
        };
        let alias_path = PathBuf::from(std::ffi::OsStr::from_bytes(alias));
        if rec.host.exists() {
            return;
        }
        if fs::hard_link(&alias_path, &rec.host).is_ok() {
            return;
        }
        let _ = std::os::unix::fs::symlink(&alias_path, &rec.host);
    }

    /// For connect of a long host path, point the alias at the host node.
    pub(crate) fn prepare_connect_alias(&self, alias: &[u8]) {
        let Some(rec) = self.by_alias.get(alias) else {
            return;
        };
        let alias_path = PathBuf::from(std::ffi::OsStr::from_bytes(alias));
        if alias_path.exists() {
            return;
        }
        let _ = std::os::unix::fs::symlink(&rec.host, &alias_path);
    }

    fn ensure_dir(&mut self) -> Result<PathBuf, i64> {
        if let Some(dir) = &self.dir {
            return Ok(dir.clone());
        }
        let dir = short_alias_dir().ok_or(2i64)?;
        fs::create_dir_all(&dir).map_err(|_| 13i64)?;
        self.dir = Some(dir.clone());
        Ok(dir)
    }
}

impl Drop for AliasTable {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn short_alias_dir() -> Option<PathBuf> {
    let pid = std::process::id();
    let mut candidates = Vec::new();
    if let Ok(tmp) = std::env::var("TMPDIR") {
        if !tmp.is_empty() {
            candidates.push(PathBuf::from(tmp));
        }
    }
    candidates.push(PathBuf::from("/tmp"));
    candidates.push(std::env::temp_dir());
    for base in candidates {
        if !dir_writable(&base) {
            continue;
        }
        let dir = base.join(format!("g{pid}"));
        let probe = dir.join("s1");
        if !needs_alias(probe.as_os_str().as_bytes()) {
            return Some(dir);
        }
    }
    None
}

fn dir_writable(path: &Path) -> bool {
    if fs::create_dir_all(path).is_err() {
        return false;
    }
    let probe = path.join(format!(".graft-w-{}", std::process::id()));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Read a little-endian `socklen_t` / `int` from guest bytes.
pub(crate) fn read_i32(bytes: &[u8]) -> Option<i32> {
    let raw: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(i32::from_le_bytes(raw))
}

/// aarch64 `msghdr` offsets on Linux.
pub(crate) const MSGHDR_LEN: usize = 56;
pub(crate) const MSGHDR_NAME: usize = 0;
pub(crate) const MSGHDR_NAMELEN: usize = 8;

pub(crate) fn msg_name(hdr: &[u8]) -> Option<u64> {
    let raw: [u8; 8] = hdr.get(MSGHDR_NAME..MSGHDR_NAME + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(raw))
}

pub(crate) fn msg_namelen(hdr: &[u8]) -> Option<i32> {
    read_i32(hdr.get(MSGHDR_NAMELEN..)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oci_core::{Follow, RuntimePath};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn pathname_addr(path: &[u8]) -> (Vec<u8>, i64) {
        let bytes = encode_pathname(path);
        let len = bytes.len() as i64;
        (bytes, len)
    }

    #[test]
    fn absolute_pathname_classifies() {
        let (bytes, len) = pathname_addr(b"/tmp/graft.sock");
        assert_eq!(
            classify(&bytes, len).unwrap(),
            UnixAddr::Pathname(b"/tmp/graft.sock".to_vec())
        );
    }

    #[test]
    fn relative_pathname_classifies() {
        let (bytes, len) = pathname_addr(b"graft.sock");
        assert_eq!(
            classify(&bytes, len).unwrap(),
            UnixAddr::Pathname(b"graft.sock".to_vec())
        );
    }

    #[test]
    fn abstract_leading_nul_is_unchanged() {
        let mut bytes = vec![1, 0, 0];
        bytes.extend_from_slice(b"graftabs");
        assert_eq!(
            classify(&bytes, bytes.len() as i64).unwrap(),
            UnixAddr::Abstract
        );
    }

    #[test]
    fn unnamed_addrlen_two_is_unchanged() {
        assert_eq!(classify(&[1, 0], 2).unwrap(), UnixAddr::Unnamed);
    }

    #[test]
    fn inet_family_is_left_alone() {
        let mut bytes = vec![2, 0];
        bytes.extend_from_slice(&[0; 14]);
        assert_eq!(classify(&bytes, 16).unwrap(), UnixAddr::OtherFamily);
    }

    #[test]
    fn reverse_map_and_miss() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("graft-unix-{nanos}"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("tmp")).unwrap();
        let paths = RuntimePath::new(root.clone(), Vec::new(), "/".into()).unwrap();
        let host = root.join("tmp/graft.sock");
        assert_eq!(paths.to_guest(&host).as_deref(), Some("/tmp/graft.sock"));
        assert_eq!(paths.to_guest(Path::new("/outside/graft.sock")), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn long_host_path_needs_an_alias() {
        let long = vec![b'a'; MAX_PATHNAME + 1];
        assert!(needs_alias(&long));
        assert!(!needs_alias(b"/tmp/graft.sock"));
        let mut table = AliasTable::default();
        let host = PathBuf::from("/").join("x".repeat(120));
        let alias = table.alias_for(&host, "/tmp/graft.sock").unwrap();
        assert!(!needs_alias(&alias));
        assert_eq!(table.guest_of_alias(&alias), Some("/tmp/graft.sock"));
        let again = table.alias_for(&host, "/tmp/graft.sock").unwrap();
        assert_eq!(alias, again);
    }

    #[test]
    fn relative_resolve_uses_cwd() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("graft-unix-rel-{nanos}"));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("tmp")).unwrap();
        let paths = RuntimePath::new(root.clone(), Vec::new(), "/tmp".into()).unwrap();
        let resolved = paths
            .resolve_at(paths.cwd(), b"graft.sock", Follow::NoFollowLast)
            .unwrap();
        assert_eq!(resolved.guest, "/tmp/graft.sock");
        assert_eq!(resolved.host, root.join("tmp/graft.sock"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn oversized_addrlen_is_einval() {
        assert_eq!(classify(&[1, 0], 129).unwrap_err(), EINVAL);
        assert_eq!(classify(&[1, 0], -1).unwrap_err(), EINVAL);
    }
}
