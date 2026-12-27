use std::fs;
use std::io::{Cursor, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::write::GzEncoder;
use flate2::Compression;
use oci_core::{
    extract, layers_from_manifest, read_sidecar, Digest, Error, LayerDescriptor, SidecarRecord,
    Store,
};
use tar::{Builder, EntryType, Header};

static TEST_IDS: AtomicU64 = AtomicU64::new(0);

const GZIP: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
const ZSTD: &str = "application/vnd.oci.image.layer.v1.tar+zstd";
const PLAIN: &str = "application/vnd.oci.image.layer.v1.tar";

struct Fixture {
    root: PathBuf,
    store: Store,
    manifest: Digest,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "graft-extract-{}-{}",
            std::process::id(),
            TEST_IDS.fetch_add(1, Ordering::Relaxed)
        ));
        let store = Store::open(&root).unwrap();
        let manifest = Digest::hash_bytes(b"fixture-manifest");
        Self {
            root,
            store,
            manifest,
        }
    }

    fn ingest_layer(&self, bytes: &[u8], media_type: &str) -> LayerDescriptor {
        let digest = Digest::hash_bytes(bytes);
        self.store.ingest_bytes(&digest, bytes).unwrap();
        LayerDescriptor {
            digest,
            media_type: media_type.to_string(),
            size: bytes.len() as u64,
        }
    }

    fn extract(
        &self,
        layers: &[LayerDescriptor],
    ) -> std::result::Result<oci_core::ExtractResult, Error> {
        extract(&self.store, &self.manifest, layers)
    }

    fn rootfs(&self) -> PathBuf {
        self.store.image_rootfs(&self.manifest)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn gzip_tar(tar: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(tar).unwrap();
    encoder.finish().unwrap()
}

fn zstd_tar(tar: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(
        Cursor::new(tar),
        ruzstd::encoding::CompressionLevel::Fastest,
    )
}

fn tar_from(build: impl FnOnce(&mut Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    build(&mut builder);
    builder.finish().unwrap();
    builder.into_inner().unwrap()
}

fn add_dir(builder: &mut Builder<Vec<u8>>, path: &str, mode: u32) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Directory);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(0);
    builder
        .append_data(&mut header, path, Cursor::new([]))
        .unwrap();
}

fn add_file(
    builder: &mut Builder<Vec<u8>>,
    path: &str,
    data: &[u8],
    mode: u32,
    uid: u32,
    gid: u32,
) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(mode);
    header.set_uid(uid as u64);
    header.set_gid(gid as u64);
    header.set_size(data.len() as u64);
    builder
        .append_data(&mut header, path, Cursor::new(data))
        .unwrap();
}

fn add_symlink(builder: &mut Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Symlink);
    header.set_mode(0o777);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(0);
    builder.append_link(&mut header, path, target).unwrap();
}

fn add_hard_link(builder: &mut Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Link);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(0);
    builder.append_link(&mut header, path, target).unwrap();
}

fn add_char_device(builder: &mut Builder<Vec<u8>>, path: &str, major: u32, minor: u32) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Char);
    header.set_mode(0o666);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(0);
    header.set_device_major(major).unwrap();
    header.set_device_minor(minor).unwrap();
    builder
        .append_data(&mut header, path, Cursor::new([]))
        .unwrap();
}

fn add_raw_file(builder: &mut Builder<Vec<u8>>, path: &str, data: &[u8]) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(data.len() as u64);
    {
        let name = &mut header.as_old_mut().name;
        name.fill(0);
        name[..path.len()].copy_from_slice(path.as_bytes());
    }
    header.set_cksum();
    builder.append(&header, Cursor::new(data)).unwrap();
}

fn add_raw_hard_link(builder: &mut Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = Header::new_ustar();
    header.set_entry_type(EntryType::Link);
    header.set_mode(0o644);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(0);
    header.set_path(path).unwrap();
    {
        let link = &mut header.as_old_mut().linkname;
        link.fill(0);
        link[..target.len()].copy_from_slice(target.as_bytes());
    }
    header.set_cksum();
    builder.append(&header, Cursor::new([])).unwrap();
}

/// Whether the filesystem holding `dir` lets this process create hard links.
fn hard_links_work(dir: &Path) -> bool {
    let probe = dir.join("link-probe");
    fs::write(&probe, b"probe").unwrap();
    fs::hard_link(&probe, dir.join("link-probe-copy")).is_ok()
}

fn gzip_layer(fx: &Fixture, tar: &[u8]) -> LayerDescriptor {
    fx.ingest_layer(&gzip_tar(tar), GZIP)
}

#[test]
fn gzip_layer_unpacks_regular_file() {
    let fx = Fixture::new();
    let tar = tar_from(|b| {
        add_dir(b, "etc", 0o755);
        add_file(b, "etc/hostname", b"graft\n", 0o644, 0, 0);
    });
    let layer = gzip_layer(&fx, &tar);
    let result = fx.extract(&[layer]).unwrap();
    assert_eq!(
        fs::read_to_string(result.rootfs.join("etc/hostname")).unwrap(),
        "graft\n"
    );
}

#[test]
fn zstd_layer_unpacks_regular_file() {
    let fx = Fixture::new();
    let tar = tar_from(|b| {
        add_dir(b, "etc", 0o755);
        add_file(b, "etc/hostname", b"zstd\n", 0o644, 0, 0);
    });
    let layer = fx.ingest_layer(&zstd_tar(&tar), ZSTD);
    let result = fx.extract(&[layer]).unwrap();
    assert_eq!(
        fs::read_to_string(result.rootfs.join("etc/hostname")).unwrap(),
        "zstd\n"
    );
}

#[test]
fn uncompressed_media_type_fails() {
    let fx = Fixture::new();
    let tar = tar_from(|b| add_file(b, "hello", b"nope", 0o644, 0, 0));
    let layer = fx.ingest_layer(&tar, PLAIN);
    let err = fx.extract(&[layer]).unwrap_err();
    assert!(matches!(err, Error::UnsupportedCompression { .. }));
    assert!(!fx.rootfs().exists());
}

#[test]
fn whiteout_order_across_layers() {
    let fx = Fixture::new();
    let layer_a = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "etc", 0o755);
            add_file(b, "etc/motd", b"from-a\n", 0o644, 0, 0);
        }),
    );
    let layer_b = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "etc/.wh.motd", b"", 0o644, 0, 0)),
    );
    let layer_c = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "etc/motd", b"from-c\n", 0o644, 0, 0)),
    );

    let result = fx
        .extract(&[layer_a.clone(), layer_b.clone(), layer_c])
        .unwrap();
    assert_eq!(
        fs::read_to_string(result.rootfs.join("etc/motd")).unwrap(),
        "from-c\n"
    );
    assert!(!result.rootfs.join("etc/.wh.motd").exists());

    let fx2 = Fixture::new();
    let a = gzip_layer(
        &fx2,
        &tar_from(|b| {
            add_dir(b, "etc", 0o755);
            add_file(b, "etc/motd", b"from-a\n", 0o644, 0, 0);
        }),
    );
    let b = gzip_layer(
        &fx2,
        &tar_from(|b| add_file(b, "etc/.wh.motd", b"", 0o644, 0, 0)),
    );
    let result = fx2.extract(&[a, b]).unwrap();
    assert!(!result.rootfs.join("etc/motd").exists());
    assert!(!result.rootfs.join("etc/.wh.motd").exists());
}

#[test]
fn opaque_directory_hides_lower_children() {
    let fx = Fixture::new();
    let lower = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "var", 0o755);
            add_dir(b, "var/cache", 0o755);
            add_file(b, "var/cache/a", b"a", 0o644, 0, 0);
            add_file(b, "var/cache/b", b"b", 0o644, 0, 0);
        }),
    );
    let upper = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_file(b, "var/cache/.wh..wh..opq", b"", 0o644, 0, 0);
            add_file(b, "var/cache/c", b"c", 0o644, 0, 0);
        }),
    );
    let result = fx.extract(&[lower, upper]).unwrap();
    let cache = result.rootfs.join("var/cache");
    assert!(cache.join("c").exists());
    assert!(!cache.join("a").exists());
    assert!(!cache.join("b").exists());
    assert!(!cache.join(".wh..wh..opq").exists());
}

#[test]
fn whiteout_of_missing_name_is_noop() {
    let fx = Fixture::new();
    let layer = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "etc", 0o755);
            add_file(b, "etc/.wh.absent", b"", 0o644, 0, 0);
        }),
    );
    let result = fx.extract(&[layer]).unwrap();
    assert!(!result.rootfs.join("etc/.wh.absent").exists());
    assert!(!result.rootfs.join("etc/absent").exists());
}

#[test]
fn normalization_accepts_internal_dots() {
    let fx = Fixture::new();
    let layer = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "etc", 0o755);
            add_file(b, "etc/./hostname", b"dot\n", 0o644, 0, 0);
        }),
    );
    fx.extract(&[layer]).unwrap();
    assert_eq!(
        fs::read_to_string(fx.rootfs().join("etc/hostname")).unwrap(),
        "dot\n"
    );

    let fx = Fixture::new();
    let layer = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "etc", 0o755);
            add_raw_file(b, "foo/../etc/hostname", b"dotdot\n");
        }),
    );
    fx.extract(&[layer]).unwrap();
    assert_eq!(
        fs::read_to_string(fx.rootfs().join("etc/hostname")).unwrap(),
        "dotdot\n"
    );
}

#[test]
fn normalization_rejects_escape_and_leaves_sibling_untouched() {
    for name in ["../outside", "etc/../../outside", "/etc/passwd"] {
        let fx = Fixture::new();
        let sibling = fx.root.join("outside-sibling");
        fs::create_dir_all(&sibling).unwrap();
        let tar = tar_from(|b| add_raw_file(b, name, b"pwn\n"));
        let layer = gzip_layer(&fx, &tar);
        let err = fx.extract(&[layer]).unwrap_err();
        assert!(
            matches!(err, Error::Containment { .. }),
            "expected containment for {name}, got {err:?}"
        );
        assert!(!fx.rootfs().exists());
        assert!(fs::read_dir(&sibling).unwrap().next().is_none());
        assert!(!Path::new("/etc/passwd-graft-extract-test").exists());
    }
}

#[test]
fn symlink_parent_escape_fails_without_writing_outside() {
    let fx = Fixture::new();
    let outside = fx.root.join("outside-usr");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), b"keep").unwrap();
    let outside_s = outside.to_str().unwrap().to_string();

    let lower = gzip_layer(&fx, &tar_from(|b| add_symlink(b, "usr", &outside_s)));
    let upper = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "usr/passwd", b"nope\n", 0o644, 0, 0)),
    );
    let err = fx.extract(&[lower, upper]).unwrap_err();
    assert!(matches!(err, Error::Containment { .. }), "{err:?}");
    assert!(!outside.join("passwd").exists());
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
    assert!(!fx.rootfs().exists());
}

#[test]
fn whiteout_through_escaping_symlink_fails() {
    let fx = Fixture::new();
    let outside = fx.root.join("outside-etc");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("passwd"), b"host\n").unwrap();
    let outside_s = outside.to_str().unwrap().to_string();

    let lower = gzip_layer(&fx, &tar_from(|b| add_symlink(b, "etc", &outside_s)));
    let upper = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "etc/.wh.passwd", b"", 0o644, 0, 0)),
    );
    let err = fx.extract(&[lower, upper]).unwrap_err();
    assert!(matches!(err, Error::Containment { .. }), "{err:?}");
    assert_eq!(fs::read(outside.join("passwd")).unwrap(), b"host\n");

    let fx = Fixture::new();
    let outside = fx.root.join("outside-etc-opq");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("passwd"), b"host\n").unwrap();
    let outside_s = outside.to_str().unwrap().to_string();
    let lower = gzip_layer(&fx, &tar_from(|b| add_symlink(b, "etc", &outside_s)));
    let upper = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "etc/.wh..wh..opq", b"", 0o644, 0, 0)),
    );
    let err = fx.extract(&[lower, upper]).unwrap_err();
    assert!(matches!(err, Error::Containment { .. }), "{err:?}");
    assert_eq!(fs::read(outside.join("passwd")).unwrap(), b"host\n");
}

#[test]
fn absolute_symlink_is_stored_not_followed() {
    let fx = Fixture::new();
    let tar = tar_from(|b| {
        add_dir(b, "bin", 0o755);
        add_symlink(b, "bin/sh", "/bin/busybox");
    });
    let result = fx.extract(&[gzip_layer(&fx, &tar)]).unwrap();
    let link = result.rootfs.join("bin/sh");
    let meta = fs::symlink_metadata(&link).unwrap();
    assert!(meta.file_type().is_symlink());
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("/bin/busybox"));
}

#[test]
fn relative_in_root_symlink_parent_is_resolved() {
    let fx = Fixture::new();
    let lower = gzip_layer(
        &fx,
        &tar_from(|b| {
            add_dir(b, "usr", 0o755);
            add_dir(b, "usr/bin", 0o755);
            add_symlink(b, "bin", "usr/bin");
        }),
    );
    let upper = gzip_layer(
        &fx,
        &tar_from(|b| add_file(b, "bin/tool", b"ok\n", 0o755, 0, 0)),
    );
    let result = fx.extract(&[lower, upper]).unwrap();
    assert_eq!(
        fs::read_to_string(result.rootfs.join("usr/bin/tool")).unwrap(),
        "ok\n"
    );
}

#[test]
fn hard_link_inside_root_shares_content() {
    let fx = Fixture::new();
    let tar = tar_from(|b| {
        add_file(b, "a", b"shared\n", 0o750, 0, 0);
        add_hard_link(b, "b", "a");
    });
    let result = fx.extract(&[gzip_layer(&fx, &tar)]).unwrap();
    let (a, b) = (result.rootfs.join("a"), result.rootfs.join("b"));
    assert_eq!(fs::read(&a).unwrap(), b"shared\n");
    assert_eq!(fs::read(&b).unwrap(), fs::read(&a).unwrap());
    let (a, b) = (
        fs::symlink_metadata(a).unwrap(),
        fs::symlink_metadata(b).unwrap(),
    );
    assert!(b.is_file());
    assert_eq!(b.mode(), a.mode());
    if hard_links_work(&fx.root) {
        assert_eq!(a.ino(), b.ino());
    }
}

#[test]
fn hard_link_escape_fails() {
    for target in ["../outside", "/etc/passwd"] {
        let fx = Fixture::new();
        let outside = fx.root.join("outside");
        fs::write(&outside, b"secret\n").unwrap();
        let tar = tar_from(|b| {
            add_file(b, "a", b"inside\n", 0o644, 0, 0);
            add_raw_hard_link(b, "link", target);
        });
        let err = fx.extract(&[gzip_layer(&fx, &tar)]).unwrap_err();
        assert!(
            matches!(err, Error::Containment { .. }),
            "target {target}: {err:?}"
        );
        assert!(!fx.rootfs().join("link").exists());
        assert_eq!(fs::read(&outside).unwrap(), b"secret\n");
    }
}

#[test]
fn sidecar_records_uid_gid_mode_and_devices() {
    let fx = Fixture::new();
    let tar = tar_from(|b| {
        add_dir(b, "etc", 0o755);
        add_file(b, "etc/hostname", b"root\n", 0o644, 0, 0);
        add_dir(b, "dev", 0o755);
        add_char_device(b, "dev/null", 1, 3);
    });
    let result = fx.extract(&[gzip_layer(&fx, &tar)]).unwrap();
    let bytes = fs::read(&result.meta_db).unwrap();
    assert_eq!(bytes[0], 1);
    let records = read_sidecar(&result.meta_db).unwrap();
    let inode = records.iter().find_map(|r| match r {
        SidecarRecord::Inode {
            path,
            uid,
            gid,
            mode,
        } if path == "etc/hostname" => Some((*uid, *gid, *mode)),
        _ => None,
    });
    assert_eq!(inode, Some((0, 0, 0o644)));
    assert!(!result.rootfs.join("dev/null").exists());
    let device = records.iter().find_map(|r| match r {
        SidecarRecord::Device {
            path,
            uid,
            gid,
            mode,
            dev_type,
            major,
            minor,
        } if path == "dev/null" => Some((*uid, *gid, *mode, *dev_type, *major, *minor)),
        _ => None,
    });
    assert_eq!(device, Some((0, 0, 0o666, b'c', 1, 3)));
}

#[test]
fn mode_bits_make_file_executable() {
    let fx = Fixture::new();
    let tar = tar_from(|b| add_file(b, "runme", b"#!/bin/sh\n", 0o755, 0, 0));
    let result = fx.extract(&[gzip_layer(&fx, &tar)]).unwrap();
    let mode = fs::metadata(result.rootfs.join("runme"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
}

#[test]
fn missing_blob_fails() {
    let fx = Fixture::new();
    let missing = Digest::hash_bytes(b"not-stored");
    let layer = LayerDescriptor {
        digest: missing,
        media_type: GZIP.to_string(),
        size: 1,
    };
    let err = fx.extract(&[layer]).unwrap_err();
    assert!(matches!(err, Error::MissingBlob { .. }), "{err:?}");
    assert!(!fx.rootfs().exists());
}

#[test]
fn reload_layers_from_stored_manifest() {
    let fx = Fixture::new();
    let tar = tar_from(|b| add_file(b, "hello", b"hi\n", 0o644, 0, 0));
    let gz = gzip_tar(&tar);
    let layer_digest = Digest::hash_bytes(&gz);
    fx.store.ingest_bytes(&layer_digest, &gz).unwrap();
    let manifest = format!(
        r#"{{"config":{{"digest":"sha256:{cfg}"}},"layers":[{{"digest":"{digest}","mediaType":"{GZIP}","size":{size}}}]}}"#,
        cfg = "a".repeat(64),
        digest = layer_digest.as_str(),
        size = gz.len()
    );
    let manifest_digest = Digest::hash_bytes(manifest.as_bytes());
    fx.store
        .ingest_bytes(&manifest_digest, manifest.as_bytes())
        .unwrap();
    let layers = layers_from_manifest(&fx.store, &manifest_digest).unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].digest, layer_digest);
    extract(&fx.store, &manifest_digest, &layers).unwrap();
    assert_eq!(
        fs::read_to_string(fx.store.image_rootfs(&manifest_digest).join("hello")).unwrap(),
        "hi\n"
    );
}
