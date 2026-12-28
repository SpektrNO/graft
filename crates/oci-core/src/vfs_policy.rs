//! Extract-time path containment.
//!
//! Runtime bind matching lives in [`crate::runtime_path`]. Dirfd resolution and
//! the rest of guest `ELOOP` policy stay later features. These helpers keep
//! unpack writes and whiteout deletes inside the destination root.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const MAX_SYMLINK_FOLLOWS: usize = 40;

/// Normalize a tar name to relative `/`-separated components that stay inside
/// the destination root. The empty vector denotes the root itself.
pub fn normalize_relative(name: &str) -> Result<Vec<String>> {
    if name.starts_with('/') {
        return Err(Error::containment(name, "absolute tar path is not allowed"));
    }
    if name.contains('\0') {
        return Err(Error::containment(name, "tar path contains a NUL byte"));
    }

    let mut stack = Vec::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if stack.pop().is_none() {
                return Err(Error::containment(
                    name,
                    "path escapes the destination root after normalization",
                ));
            }
            continue;
        }
        stack.push(part.to_string());
    }
    Ok(stack)
}

/// Guest path recorded in the sidecar: relative, `/` separators, no leading slash.
pub fn guest_path(components: &[String]) -> String {
    components.join("/")
}

pub fn host_path(root: &Path, components: &[String]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in components {
        path.push(part);
    }
    path
}

/// Walk to the parent of `components`. Relative in-root symlink parents are
/// followed; absolute parent symlink targets fail the extract. The last
/// component is not followed.
pub fn resolve_parent(
    root: &Path,
    components: &[String],
    create_missing: bool,
) -> Result<(PathBuf, String)> {
    ensure_root_dir(root)?;
    if components.is_empty() {
        return Err(Error::containment(
            "",
            "cannot resolve a parent of the destination root",
        ));
    }
    let last = components[components.len() - 1].clone();
    let parent = walk(
        root,
        &components[..components.len() - 1],
        create_missing,
        true,
    )?;
    let Some(parent) = parent else {
        return Err(Error::containment(
            guest_path(components),
            "missing parent directory",
        ));
    };
    Ok((host_path(root, &parent), last))
}

/// Resolve a directory path, following a final relative in-root symlink.
/// `Ok(None)` means the directory is absent.
pub fn resolve_dir(
    root: &Path,
    components: &[String],
    create_missing: bool,
) -> Result<Option<PathBuf>> {
    ensure_root_dir(root)?;
    let Some(resolved) = walk(root, components, create_missing, true)? else {
        return Ok(None);
    };
    let path = host_path(root, &resolved);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(Some(path)),
        Ok(_) => Err(Error::containment(
            guest_path(components),
            "path is not a directory inside the destination root",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Split a directory path that [`resolve_dir`] reported absent into the
/// resolved components of its deepest existing ancestor and the components
/// still missing below it. Uses the same symlink rules as [`resolve_dir`].
pub(crate) fn missing_dir_components(
    root: &Path,
    components: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    ensure_root_dir(root)?;
    let original = guest_path(components);
    let mut pending: VecDeque<String> = components.iter().cloned().collect();
    let mut current: Vec<String> = Vec::new();
    let mut follows = 0usize;

    while let Some(part) = pending.pop_front() {
        current.push(part);
        let path = host_path(root, &current);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut missing: Vec<String> = current.pop().into_iter().collect();
                missing.extend(pending);
                return Ok((current, missing));
            }
            Err(e) => return Err(e.into()),
            Ok(meta) if meta.file_type().is_symlink() => {
                follows += 1;
                if follows > MAX_SYMLINK_FOLLOWS {
                    return Err(Error::containment(
                        original,
                        "too many symlink follows while resolving parents",
                    ));
                }
                let target = fs::read_link(&path)?;
                current.pop();
                prepend_relative_target(&original, &mut current, &target, &mut pending)?;
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(Error::containment(
                    original,
                    "parent path is not a directory",
                ))
            }
        }
    }
    Ok((current, Vec::new()))
}

fn ensure_root_dir(root: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(root).map_err(|e| {
        Error::containment(root.display().to_string(), format!("destination root: {e}"))
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(Error::containment(
            root.display().to_string(),
            "destination root must be a real directory",
        ));
    }
    Ok(())
}

/// Returns resolved relative components, or `None` if a component is missing
/// and `create_missing` is false.
fn walk(
    root: &Path,
    components: &[String],
    create_missing: bool,
    follow_last: bool,
) -> Result<Option<Vec<String>>> {
    let original = guest_path(components);
    let mut pending: VecDeque<String> = components.iter().cloned().collect();
    let mut current: Vec<String> = Vec::new();
    let mut follows = 0usize;

    while let Some(part) = pending.pop_front() {
        current.push(part);
        let path = host_path(root, &current);
        let is_last = pending.is_empty();
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !is_last {
                    if create_missing {
                        fs::create_dir(&path)?;
                    } else {
                        return Ok(None);
                    }
                } else if create_missing && follow_last {
                    fs::create_dir(&path)?;
                }
            }
            Err(e) => return Err(e.into()),
            Ok(meta) if meta.file_type().is_symlink() => {
                if !(is_last && !follow_last) {
                    follows += 1;
                    if follows > MAX_SYMLINK_FOLLOWS {
                        return Err(Error::containment(
                            original,
                            "too many symlink follows while resolving parents",
                        ));
                    }
                    let target = fs::read_link(&path)?;
                    current.pop();
                    prepend_relative_target(&original, &mut current, &target, &mut pending)?;
                }
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                if is_last && !follow_last {
                    continue;
                }
                if create_missing {
                    remove_node(&path)?;
                    fs::create_dir(&path)?;
                } else {
                    return Err(Error::containment(
                        original,
                        "parent path is not a directory",
                    ));
                }
            }
        }
    }

    Ok(Some(current))
}

fn prepend_relative_target(
    original: &str,
    current: &mut Vec<String>,
    target: &Path,
    pending: &mut VecDeque<String>,
) -> Result<()> {
    if target.is_absolute() {
        return Err(Error::containment(
            original,
            "parent symlink target is absolute and is not followed as a host path",
        ));
    }
    let target = target
        .to_str()
        .ok_or_else(|| Error::containment(original, "parent symlink target is not valid UTF-8"))?;

    let mut prefix = VecDeque::new();
    for part in target.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if current.pop().is_none() {
                return Err(Error::containment(
                    original,
                    "parent symlink resolves outside the destination root",
                ));
            }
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

pub fn remove_node(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            fs::remove_dir_all(path)?;
            Ok(())
        }
        Ok(_) => {
            fs::remove_file(path)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_internal_dot_and_dotdot() {
        assert_eq!(
            normalize_relative("etc/./hostname").unwrap(),
            vec!["etc".to_string(), "hostname".to_string()]
        );
        assert_eq!(
            normalize_relative("foo/../etc/hostname").unwrap(),
            vec!["etc".to_string(), "hostname".to_string()]
        );
        assert_eq!(normalize_relative("./").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn rejects_escape_and_absolute() {
        assert!(normalize_relative("../outside").is_err());
        assert!(normalize_relative("etc/../../outside").is_err());
        assert!(normalize_relative("/etc/passwd").is_err());
    }
}
