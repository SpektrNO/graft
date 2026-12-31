//! In-memory sidecar v1 index for fake-root lookup and runtime updates.
//!
//! Extract writes the same version-1 bytes this module reads. The index stays
//! free of ptrace. Guest keys are relative, `/` separators, no leading slash.
//! The empty key is the rootfs directory. The last record for a path wins.

use std::path::Path;

use crate::error::Result;
use crate::extract::{read_sidecar, write_sidecar_atomic, SidecarRecord};

/// Loaded sidecar records, keyed by guest path.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SidecarIndex {
    records: Vec<SidecarRecord>,
}

impl SidecarIndex {
    /// Empty index. Used when `meta_db` is absent.
    pub fn new() -> Self {
        Self {
            records: Vec::new(),
        }
    }

    /// Decode a version-1 sidecar file.
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self {
            records: read_sidecar(path)?,
        })
    }

    /// Build an index from already decoded records.
    pub fn from_records(records: Vec<SidecarRecord>) -> Self {
        Self { records }
    }

    /// Records in file order. Later records override earlier ones on lookup.
    pub fn records(&self) -> &[SidecarRecord] {
        &self.records
    }

    /// Last record for `path`, or `None` when the path has no record.
    pub fn lookup(&self, path: &str) -> Option<&SidecarRecord> {
        self.records
            .iter()
            .rev()
            .find(|record| record_path(record) == path)
    }

    /// Replace every record for this path with `record`.
    pub fn replace(&mut self, record: SidecarRecord) {
        let path = record_path(&record).to_string();
        self.records
            .retain(|existing| record_path(existing) != path);
        self.records.push(record);
    }

    /// Drop every record for `path`.
    pub fn remove(&mut self, path: &str) {
        self.records.retain(|record| record_path(record) != path);
    }

    /// Move records from `from` to `to`. A directory rename also moves children.
    pub fn rename(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let from_prefix = format!("{from}/");
        let mut moved = Vec::new();
        self.records.retain(|record| {
            let path = record_path(record);
            if path == from {
                moved.push(rename_record(record, to));
                false
            } else if let Some(rest) = path.strip_prefix(&from_prefix) {
                moved.push(rename_record(record, &format!("{to}/{rest}")));
                false
            } else {
                true
            }
        });
        self.records.retain(|record| {
            let path = record_path(record);
            path != to && !path.starts_with(&format!("{to}/"))
        });
        self.records.extend(moved);
    }

    /// Swap the records of two paths, including directory children.
    pub fn exchange(&mut self, left: &str, right: &str) {
        if left == right {
            return;
        }
        let tmp = format!(".graft-exchange-{left}");
        self.rename(left, &tmp);
        self.rename(right, left);
        self.rename(&tmp, right);
    }

    /// Write version-1 bytes with a temp file and rename.
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        write_sidecar_atomic(path, &self.records)
    }
}

/// Sidecar key for an absolute guest path. `/` becomes the empty key.
pub fn sidecar_key(guest: &str) -> String {
    guest.trim_start_matches('/').to_string()
}

fn record_path(record: &SidecarRecord) -> &str {
    match record {
        SidecarRecord::Inode { path, .. } | SidecarRecord::Device { path, .. } => path,
    }
}

fn rename_record(record: &SidecarRecord, path: &str) -> SidecarRecord {
    match record {
        SidecarRecord::Inode { uid, gid, mode, .. } => SidecarRecord::Inode {
            path: path.to_string(),
            uid: *uid,
            gid: *gid,
            mode: *mode,
        },
        SidecarRecord::Device {
            uid,
            gid,
            mode,
            dev_type,
            major,
            minor,
            ..
        } => SidecarRecord::Device {
            path: path.to_string(),
            uid: *uid,
            gid: *gid,
            mode: *mode,
            dev_type: *dev_type,
            major: *major,
            minor: *minor,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_meta() -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("graft-sidecar-{}-{nanos}", std::process::id()))
    }

    fn inode(path: &str, uid: u32, gid: u32, mode: u32) -> SidecarRecord {
        SidecarRecord::Inode {
            path: path.into(),
            uid,
            gid,
            mode,
        }
    }

    #[test]
    fn v1_round_trip_lookup_and_last_record_wins() {
        let path = temp_meta();
        let index = SidecarIndex::from_records(vec![
            inode("etc/hostname", 1, 1, 0o600),
            inode("etc/hostname", 0, 0, 0o644),
            SidecarRecord::Device {
                path: "dev/null".into(),
                uid: 0,
                gid: 0,
                mode: 0o666,
                dev_type: b'c',
                major: 1,
                minor: 3,
            },
        ]);
        index.write_atomic(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap()[0], 1);
        let loaded = SidecarIndex::load(&path).unwrap();
        match loaded.lookup("etc/hostname") {
            Some(SidecarRecord::Inode { uid, gid, mode, .. }) => {
                assert_eq!((*uid, *gid, *mode), (0, 0, 0o644));
            }
            other => panic!("expected inode, got {other:?}"),
        }
        match loaded.lookup("dev/null") {
            Some(SidecarRecord::Device {
                dev_type,
                major,
                minor,
                ..
            }) => {
                assert_eq!((*dev_type, *major, *minor), (b'c', 1, 3));
            }
            other => panic!("expected device, got {other:?}"),
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn atomic_rewrite_replaces_one_path() {
        let path = temp_meta();
        let mut index = SidecarIndex::from_records(vec![
            inode("etc/hostname", 0, 0, 0o644),
            inode("etc/hosts", 0, 0, 0o644),
        ]);
        index.write_atomic(&path).unwrap();
        index.replace(inode("etc/hostname", 1000, 1000, 0o600));
        index.write_atomic(&path).unwrap();
        let loaded = SidecarIndex::load(&path).unwrap();
        match loaded.lookup("etc/hostname") {
            Some(SidecarRecord::Inode { uid, gid, mode, .. }) => {
                assert_eq!((*uid, *gid, *mode), (1000, 1000, 0o600));
            }
            other => panic!("expected replaced inode, got {other:?}"),
        }
        match loaded.lookup("etc/hosts") {
            Some(SidecarRecord::Inode { uid, gid, mode, .. }) => {
                assert_eq!((*uid, *gid, *mode), (0, 0, 0o644));
            }
            other => panic!("expected unchanged inode, got {other:?}"),
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn sidecar_key_strips_the_leading_slash() {
        assert_eq!(sidecar_key("/etc/hostname"), "etc/hostname");
        assert_eq!(sidecar_key("/"), "");
        assert_eq!(sidecar_key(""), "");
    }
}
