use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::Digest as _;

use crate::digest::{finish, hasher, Digest};
use crate::error::{Error, Result};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Content-addressable blob store.
///
/// Layout:
/// ```text
/// <root>/blobs/sha256/<hex>
/// <root>/tmp/
/// <root>/images/sha256/<manifest-hex>/{rootfs,meta}
/// <root>/containers/<id>/{rootfs,meta}
/// <root>/refs/sha256/<key>
/// <root>/detached/<id>/
/// ```
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let store = Self { root: root.into() };
        fs::create_dir_all(store.blobs_dir())?;
        fs::create_dir_all(store.tmp_dir())?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs").join("sha256")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn images_dir(&self) -> PathBuf {
        self.root.join("images").join("sha256")
    }

    pub fn image_dir(&self, manifest: &Digest) -> PathBuf {
        self.images_dir().join(manifest.hex())
    }

    pub fn image_rootfs(&self, manifest: &Digest) -> PathBuf {
        self.image_dir(manifest).join("rootfs")
    }

    pub fn image_meta(&self, manifest: &Digest) -> PathBuf {
        self.image_dir(manifest).join("meta")
    }

    pub fn containers_dir(&self) -> PathBuf {
        self.root.join("containers")
    }

    pub fn container_dir(&self, id: &str) -> PathBuf {
        self.containers_dir().join(id)
    }

    /// Directory of detached container records. Created on the first detached start.
    pub fn detached_dir(&self) -> PathBuf {
        self.root.join("detached")
    }

    /// Directory of image reference mappings. Created on the first write.
    pub fn refs_dir(&self) -> PathBuf {
        self.root.join("refs").join("sha256")
    }

    pub(crate) fn ref_path(&self, key: &Digest) -> PathBuf {
        self.refs_dir().join(key.hex())
    }

    /// Atomically replace the mapping stored under `key`.
    pub(crate) fn write_ref(&self, key: &Digest, manifest: &Digest) -> Result<()> {
        fs::create_dir_all(self.tmp_dir())?;
        fs::create_dir_all(self.refs_dir())?;
        let tmp_path = self.tmp_dir().join(temp_name());
        let result = fs::write(&tmp_path, format!("{manifest}\n"))
            .and_then(|()| fs::rename(&tmp_path, self.ref_path(key)));
        if result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        Ok(result?)
    }

    pub fn blob_path(&self, digest: &Digest) -> PathBuf {
        self.blobs_dir().join(digest.hex())
    }

    pub fn contains(&self, digest: &Digest) -> bool {
        self.blob_path(digest).is_file()
    }

    pub fn open_blob(&self, digest: &Digest) -> Result<File> {
        File::open(self.blob_path(digest))
            .map_err(|e| Error::Store(format!("cannot open blob {}: {e}", digest.as_str())))
    }

    /// Stream `reader` to a temp file, hash while writing, and rename into
    /// `blobs/sha256/<hex>` only when the digest matches `expected`.
    pub fn ingest<R: Read>(&self, expected: &Digest, mut reader: R) -> Result<Digest> {
        if self.contains(expected) {
            // Drain the reader so the HTTP connection can be reused, but keep the existing blob.
            let mut sink = [0u8; 8192];
            loop {
                let n = reader.read(&mut sink)?;
                if n == 0 {
                    break;
                }
            }
            return Ok(expected.clone());
        }

        fs::create_dir_all(self.tmp_dir())?;
        fs::create_dir_all(self.blobs_dir())?;

        let tmp_path = self.tmp_dir().join(temp_name());
        let result = (|| {
            let mut file = File::create(&tmp_path)?;
            let mut hasher = hasher();
            let mut buf = [0u8; 8192];
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                file.write_all(&buf[..n])?;
            }
            file.flush()?;
            drop(file);

            let actual = finish(hasher);
            if actual != *expected {
                return Err(Error::DigestMismatch {
                    expected: expected.as_str(),
                    actual: actual.as_str(),
                });
            }

            let dest = self.blob_path(expected);
            if dest.is_file() {
                let _ = fs::remove_file(&tmp_path);
                return Ok(actual);
            }
            fs::rename(&tmp_path, &dest)?;
            Ok(actual)
        })();

        if result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        result
    }

    pub fn ingest_bytes(&self, expected: &Digest, bytes: &[u8]) -> Result<Digest> {
        self.ingest(expected, bytes)
    }
}

/// Default store root: `$GRAFT_STORE`, otherwise `~/.local/share/graft`.
pub fn default_store_root() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("GRAFT_STORE") {
        if !path.is_empty() {
            return Ok(PathBuf::from(path));
        }
    }
    let home = std::env::var_os("HOME")
        .ok_or_else(|| Error::Store("HOME is not set and GRAFT_STORE is unset".to_string()))?;
    Ok(PathBuf::from(home).join(".local/share/graft"))
}

fn temp_name() -> String {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("blob-{}-{}-{}", std::process::id(), nanos, n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::Digest;

    fn temp_store() -> (PathBuf, Store) {
        let root = std::env::temp_dir().join(format!(
            "graft-store-test-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let store = Store::open(&root).unwrap();
        (root, store)
    }

    #[test]
    fn detached_dir_is_not_created_on_open() {
        let (root, store) = temp_store();
        assert_eq!(store.detached_dir(), root.join("detached"));
        assert!(!store.detached_dir().exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ingest_match_renames_into_blobs() {
        let (root, store) = temp_store();
        let bytes = b"hello graft\n";
        let digest = Digest::hash_bytes(bytes);
        store.ingest_bytes(&digest, bytes).unwrap();
        assert!(store.contains(&digest));
        assert!(fs::read_dir(store.tmp_dir()).unwrap().next().is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ingest_mismatch_does_not_publish() {
        let (root, store) = temp_store();
        let bytes = b"hello graft\n";
        let actual = Digest::hash_bytes(bytes);
        let mut wrong = actual.hex().as_bytes().to_vec();
        wrong[0] = if wrong[0] == b'a' { b'b' } else { b'a' };
        let expected =
            Digest::parse(&format!("sha256:{}", String::from_utf8(wrong).unwrap())).unwrap();
        let err = store.ingest_bytes(&expected, bytes).unwrap_err();
        assert!(matches!(err, Error::DigestMismatch { .. }));
        assert!(!store.contains(&expected));
        assert!(!store.contains(&actual));
        let _ = fs::remove_dir_all(root);
    }
}
