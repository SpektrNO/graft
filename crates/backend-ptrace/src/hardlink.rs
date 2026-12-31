//! Hard-link backing files. Host-testable; no ptrace.
//!
//! D2 A tries a real `linkat`. When the kernel returns `EACCES` or `EPERM`,
//! Graft keeps one shared content file and makes each guest name a symlink to
//! that file. The guest still sees a regular file.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

pub(crate) const BACKING_PREFIX: &str = ".graft-hl.";

/// True when `name` is a hidden backing file created by this module.
pub(crate) fn is_backing_name(name: &str) -> bool {
    name.starts_with(BACKING_PREFIX)
}

/// If `host` is an emulated guest name, return the shared content path.
pub(crate) fn backing_of(host: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(host).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let target = fs::read_link(host).ok()?;
    let backing = if target.is_absolute() {
        target
    } else {
        host.parent().unwrap_or_else(|| Path::new("/")).join(target)
    };
    let name = backing.file_name()?.to_str()?;
    if is_backing_name(name) && backing.is_file() {
        Some(backing)
    } else {
        None
    }
}

/// Guest names that currently point at `backing`.
pub(crate) fn guest_names(rootfs: &Path, backing: &Path) -> Vec<PathBuf> {
    let mut names = Vec::new();
    collect_names(rootfs, backing, &mut names);
    names
}

fn collect_names(dir: &Path, backing: &Path, names: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if is_backing_name(&file_name) {
            continue;
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.file_type().is_dir() {
            collect_names(&path, backing, names);
            continue;
        }
        if backing_of(&path).as_deref() == Some(backing) {
            names.push(path);
        }
    }
}

pub(crate) fn link_count(rootfs: &Path, backing: &Path) -> u32 {
    guest_names(rootfs, backing).len() as u32
}

/// Emulate `linkat` of `src_host` to `dst_host`.
pub(crate) fn emulate_link(src_host: &Path, dst_host: &Path) -> Result<(), i32> {
    if dst_host.exists() || fs::symlink_metadata(dst_host).is_ok() {
        return Err(17); // EEXIST
    }
    let src_meta = fs::symlink_metadata(src_host).map_err(|_| 2)?;
    if src_meta.file_type().is_dir() {
        return Err(1); // EPERM
    }
    let backing = if let Some(existing) = backing_of(src_host) {
        existing
    } else if src_meta.file_type().is_file() {
        plant_backing(src_host)?
    } else {
        return Err(1);
    };
    let target = relative_target(dst_host, &backing);
    symlink(&target, dst_host).map_err(|_| 5)?;
    Ok(())
}

fn plant_backing(src_host: &Path) -> Result<PathBuf, i32> {
    let dir = src_host.parent().ok_or(2)?;
    let backing = unique_backing(dir)?;
    fs::rename(src_host, &backing).map_err(|_| 5)?;
    let target = relative_target(src_host, &backing);
    if symlink(&target, src_host).is_err() {
        let _ = fs::rename(&backing, src_host);
        return Err(5);
    }
    Ok(backing)
}

fn unique_backing(dir: &Path) -> Result<PathBuf, i32> {
    for n in 0..10_000u32 {
        let candidate = dir.join(format!("{BACKING_PREFIX}{n}"));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(5)
}

fn relative_target(name: &Path, backing: &Path) -> PathBuf {
    match (name.parent(), backing.parent()) {
        (Some(name_dir), Some(back_dir)) if name_dir == back_dir => backing
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| backing.to_path_buf()),
        _ => backing.to_path_buf(),
    }
}

/// Unlink an emulated guest name. Removes the backing file when it was the last name.
pub(crate) fn unlink_emulated(rootfs: &Path, name: &Path) -> Result<(), i32> {
    let backing = backing_of(name).ok_or(2)?;
    fs::remove_file(name).map_err(|_| 5)?;
    if guest_names(rootfs, &backing).is_empty() {
        let _ = fs::remove_file(&backing);
    }
    Ok(())
}

/// Rename an emulated guest name. Other names keep pointing at the same content.
pub(crate) fn rename_emulated(rootfs: &Path, src: &Path, dst: &Path) -> Result<(), i32> {
    let backing = backing_of(src).ok_or(2)?;
    if let Some(dst_backing) = backing_of(dst) {
        fs::remove_file(dst).map_err(|_| 5)?;
        if dst_backing != backing && guest_names(rootfs, &dst_backing).is_empty() {
            let _ = fs::remove_file(&dst_backing);
        }
    } else if fs::symlink_metadata(dst).is_ok() {
        fs::remove_file(dst).map_err(|_| 5)?;
    }
    fs::rename(src, dst).map_err(|_| 5)?;
    let _ = rootfs;
    Ok(())
}

/// Patch a `struct stat` so an emulated name looks like the shared regular file.
pub(crate) fn patch_stat(buf: &mut [u8], backing: &Path, nlink: u32) -> Result<(), i32> {
    if buf.len() < 24 {
        return Err(14);
    }
    let meta = fs::metadata(backing).map_err(|_| 2)?;
    use std::os::unix::fs::MetadataExt;
    buf[0..8].copy_from_slice(&meta.dev().to_le_bytes());
    buf[8..16].copy_from_slice(&meta.ino().to_le_bytes());
    let mut mode = u32::from_le_bytes(buf[16..20].try_into().unwrap());
    mode = (mode & !0o170000) | 0o100000;
    buf[16..20].copy_from_slice(&mode.to_le_bytes());
    buf[20..24].copy_from_slice(&nlink.to_le_bytes());
    Ok(())
}

/// Patch a `struct statx` the same way. Layout is the Linux UAPI.
pub(crate) fn patch_statx(buf: &mut [u8], backing: &Path, nlink: u32) -> Result<(), i32> {
    if buf.len() < 36 {
        return Err(14);
    }
    let meta = fs::metadata(backing).map_err(|_| 2)?;
    use std::os::unix::fs::MetadataExt;
    buf[16..20].copy_from_slice(&nlink.to_le_bytes());
    let mut mode = u16::from_le_bytes(buf[28..30].try_into().unwrap());
    mode = (mode & !0o170000) | 0o100000;
    buf[28..30].copy_from_slice(&mode.to_le_bytes());
    if buf.len() >= 40 {
        buf[32..40].copy_from_slice(&meta.ino().to_le_bytes());
    }
    Ok(())
}

/// Hide backing names in a `getdents64` buffer and report emulated names as regular files.
pub(crate) fn patch_getdents64(dir_host: &Path, buf: &mut [u8], n: usize) -> usize {
    let mut src = 0usize;
    let mut dst = 0usize;
    while src + 19 <= n {
        let reclen = u16::from_le_bytes(buf[src + 16..src + 18].try_into().unwrap()) as usize;
        if reclen < 19 || src + reclen > n {
            break;
        }
        let name = {
            let name_bytes = &buf[src + 19..src + reclen];
            let name_end = name_bytes
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(name_bytes.len());
            String::from_utf8_lossy(&name_bytes[..name_end]).into_owned()
        };
        if is_backing_name(&name) {
            src += reclen;
            continue;
        }
        if dst != src {
            buf.copy_within(src..src + reclen, dst);
        }
        let host = dir_host.join(&name);
        if backing_of(&host).is_some() {
            buf[dst + 18] = 8; // DT_REG
        }
        dst += reclen;
        src += reclen;
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("graft-hl-{}-{nanos}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a"), b"shared\n").unwrap();
        root
    }

    #[test]
    fn follow_last_hides_the_emulated_guest_name() {
        let root = fixture();
        emulate_link(&root.join("a"), &root.join("b")).unwrap();
        let followed = fs::canonicalize(root.join("a")).unwrap();
        assert!(backing_of(&root.join("a")).is_some());
        assert!(backing_of(&followed).is_none());
        assert_eq!(fs::metadata(&followed).unwrap().nlink(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn two_names_share_content_and_stat_fields() {
        let root = fixture();
        emulate_link(&root.join("a"), &root.join("b")).unwrap();
        assert_eq!(fs::read(root.join("a")).unwrap(), b"shared\n");
        assert_eq!(fs::read(root.join("b")).unwrap(), b"shared\n");
        let backing = backing_of(&root.join("a")).unwrap();
        assert_eq!(
            backing_of(&root.join("b")).as_deref(),
            Some(backing.as_path())
        );
        assert_eq!(link_count(&root, &backing), 2);
        let meta = fs::metadata(&backing).unwrap();
        let mut stat = vec![0u8; 128];
        // Pretend the kernel reported a symlink.
        stat[16..20].copy_from_slice(&0o120777u32.to_le_bytes());
        patch_stat(&mut stat, &backing, 2).unwrap();
        let mode = u32::from_le_bytes(stat[16..20].try_into().unwrap());
        let nlink = u32::from_le_bytes(stat[20..24].try_into().unwrap());
        let ino = u64::from_le_bytes(stat[8..16].try_into().unwrap());
        assert_eq!(mode & 0o170000, 0o100000);
        assert_eq!(nlink, 2);
        assert_eq!(ino, meta.ino());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unlink_one_name_leaves_the_other() {
        let root = fixture();
        emulate_link(&root.join("a"), &root.join("b")).unwrap();
        unlink_emulated(&root, &root.join("a")).unwrap();
        assert!(!root.join("a").exists());
        assert_eq!(fs::read(root.join("b")).unwrap(), b"shared\n");
        let backing = backing_of(&root.join("b")).unwrap();
        assert_eq!(link_count(&root, &backing), 1);
        unlink_emulated(&root, &root.join("b")).unwrap();
        assert!(!backing.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn getdents_hides_backing_and_reports_regular_type() {
        let root = fixture();
        emulate_link(&root.join("a"), &root.join("b")).unwrap();
        let backing = backing_of(&root.join("a")).unwrap();
        let backing_name = backing.file_name().unwrap().to_str().unwrap();
        let mut buf = Vec::new();
        put_dirent(&mut buf, b"a", 10);
        put_dirent(&mut buf, backing_name.as_bytes(), 10);
        put_dirent(&mut buf, b"b", 10);
        let n = buf.len();
        let kept = patch_getdents64(&root, &mut buf, n);
        buf.truncate(kept);
        let names = dirent_names(&buf);
        assert_eq!(names, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(buf[18], 8);
        let _ = fs::remove_dir_all(root);
    }

    fn put_dirent(buf: &mut Vec<u8>, name: &[u8], dtype: u8) {
        let start = buf.len();
        let reclen = ((19 + name.len() + 1 + 7) & !7) as u16;
        buf.resize(start + reclen as usize, 0);
        buf[start + 16..start + 18].copy_from_slice(&reclen.to_le_bytes());
        buf[start + 18] = dtype;
        buf[start + 19..start + 19 + name.len()].copy_from_slice(name);
    }

    fn dirent_names(buf: &[u8]) -> Vec<String> {
        let mut names = Vec::new();
        let mut off = 0usize;
        while off + 19 <= buf.len() {
            let reclen = u16::from_le_bytes(buf[off + 16..off + 18].try_into().unwrap()) as usize;
            let bytes = &buf[off + 19..off + reclen];
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            names.push(String::from_utf8_lossy(&bytes[..end]).into_owned());
            off += reclen;
        }
        names
    }
}
