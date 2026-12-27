//! Contained gzip/zstd layer extract, whiteouts, and sidecar metadata.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{symlink, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tar::{Archive, EntryType};

use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::registry::{layer_compression, LayerCompression, LayerDescriptor};
use crate::store::Store;
use crate::vfs_policy::{guest_path, normalize_relative, remove_node, resolve_dir, resolve_parent};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const SIDECAR_VERSION: u8 = 1;
const KIND_INODE: u8 = 1;
const KIND_DEVICE: u8 = 2;
// The value differs by architecture: x86_64's O_NOFOLLOW is aarch64's O_LARGEFILE.
const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;

/// Result of unpacking one image digest into the store (or a test destination).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractResult {
    pub rootfs: PathBuf,
    pub meta_db: PathBuf,
    pub manifest_digest: Digest,
}

/// One sidecar record a later fake-root `stat` can read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidecarRecord {
    Inode {
        path: String,
        uid: u32,
        gid: u32,
        mode: u32,
    },
    Device {
        path: String,
        uid: u32,
        gid: u32,
        mode: u32,
        dev_type: u8,
        major: u32,
        minor: u32,
    },
}

/// Unpack ordered layers for `manifest_digest` into the store layout.
pub fn extract(
    store: &Store,
    manifest_digest: &Digest,
    layers: &[LayerDescriptor],
) -> Result<ExtractResult> {
    extract_with_destination(store, manifest_digest, layers, None)
}

/// Same as [`extract`], with an optional destination rootfs path for host tests.
pub fn extract_with_destination(
    store: &Store,
    manifest_digest: &Digest,
    layers: &[LayerDescriptor],
    destination: Option<&Path>,
) -> Result<ExtractResult> {
    if layers.is_empty() {
        return Err(Error::extract("extract requires at least one layer"));
    }
    for layer in layers {
        if !store.contains(&layer.digest) {
            return Err(Error::MissingBlob {
                digest: layer.digest.as_str(),
            });
        }
        if layer_compression(&layer.media_type).is_none() {
            return Err(Error::UnsupportedCompression {
                media_type: layer.media_type.clone(),
            });
        }
    }

    let (final_rootfs, final_meta, publish_dir) = match destination {
        Some(dest) => {
            let parent = dest.parent().ok_or_else(|| {
                Error::extract("destination override must have a parent directory")
            })?;
            fs::create_dir_all(parent)?;
            (dest.to_path_buf(), parent.join("meta"), None)
        }
        None => {
            let image_dir = store.image_dir(manifest_digest);
            let rootfs = store.image_rootfs(manifest_digest);
            let meta = store.image_meta(manifest_digest);
            if rootfs.is_dir() && meta.is_file() {
                return Ok(ExtractResult {
                    rootfs,
                    meta_db: meta,
                    manifest_digest: manifest_digest.clone(),
                });
            }
            (rootfs, meta, Some(image_dir))
        }
    };

    fs::create_dir_all(store.tmp_dir())?;
    let work = store.tmp_dir().join(temp_name("extract"));
    let work_rootfs = work.join("rootfs");
    let work_meta = work.join("meta");
    fs::create_dir_all(&work_rootfs)?;

    let result = unpack_layers(store, layers, &work_rootfs, &work_meta);
    if let Err(err) = result {
        let _ = fs::remove_dir_all(&work);
        return Err(err);
    }

    let publish = (|| {
        if let Some(image_dir) = &publish_dir {
            if image_dir.exists() {
                fs::remove_dir_all(image_dir)?;
            }
            if let Some(parent) = image_dir.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&work, image_dir)?;
            Ok(ExtractResult {
                rootfs: store.image_rootfs(manifest_digest),
                meta_db: store.image_meta(manifest_digest),
                manifest_digest: manifest_digest.clone(),
            })
        } else {
            if final_rootfs.exists() {
                remove_node(&final_rootfs)?;
            }
            if final_meta.exists() {
                fs::remove_file(&final_meta)?;
            }
            fs::rename(&work_rootfs, &final_rootfs)?;
            fs::rename(&work_meta, &final_meta)?;
            let _ = fs::remove_dir_all(&work);
            Ok(ExtractResult {
                rootfs: final_rootfs.clone(),
                meta_db: final_meta.clone(),
                manifest_digest: manifest_digest.clone(),
            })
        }
    })();

    if publish.is_err() {
        let _ = fs::remove_dir_all(&work);
    }
    publish
}

/// Reload `layers[]` from the stored manifest blob after process restart.
pub fn layers_from_manifest(
    store: &Store,
    manifest_digest: &Digest,
) -> Result<Vec<LayerDescriptor>> {
    let mut file = store.open_blob(manifest_digest)?;
    let mut body = Vec::new();
    file.read_to_end(&mut body)?;
    let manifest: ManifestLayers = serde_json::from_slice(&body).map_err(|e| {
        Error::extract(format!(
            "manifest {} is not a layer list: {e}",
            manifest_digest.as_str()
        ))
    })?;
    if manifest.layers.is_empty() {
        return Err(Error::extract(format!(
            "manifest {} has no layers",
            manifest_digest.as_str()
        )));
    }
    let mut layers = Vec::with_capacity(manifest.layers.len());
    for layer in manifest.layers {
        layers.push(LayerDescriptor {
            digest: Digest::parse(&layer.digest)?,
            media_type: layer.media_type,
            size: layer.size,
        });
    }
    Ok(layers)
}

/// Decode a version-1 sidecar written by extract.
pub fn read_sidecar(path: &Path) -> Result<Vec<SidecarRecord>> {
    let bytes = fs::read(path)?;
    decode_sidecar(&bytes)
}

fn unpack_layers(
    store: &Store,
    layers: &[LayerDescriptor],
    rootfs: &Path,
    meta_path: &Path,
) -> Result<()> {
    let mut sidecar = SidecarWriter::default();
    sidecar.record_inode("", current_uid(), current_gid(), 0o755);

    for layer in layers {
        apply_layer(store, layer, rootfs, &mut sidecar)?;
    }

    sidecar.apply_dir_modes(rootfs)?;
    write_sidecar_atomic(meta_path, &sidecar.records)?;
    Ok(())
}

fn apply_layer(
    store: &Store,
    layer: &LayerDescriptor,
    rootfs: &Path,
    sidecar: &mut SidecarWriter,
) -> Result<()> {
    let tar_path = store.tmp_dir().join(temp_name("layer"));
    let decompress = decompress_layer(store, layer, &tar_path);
    if let Err(err) = decompress {
        let _ = fs::remove_file(&tar_path);
        return Err(err);
    }

    let result = (|| {
        let whiteouts = collect_whiteouts(&tar_path)?;
        apply_whiteouts(rootfs, &whiteouts)?;
        unpack_entries(&tar_path, rootfs, sidecar)?;
        Ok(())
    })();

    let _ = fs::remove_file(&tar_path);
    result.map_err(|e| match e {
        Error::Extract { reason } => {
            Error::extract(format!("layer {}: {reason}", layer.digest.as_str()))
        }
        other => other,
    })
}

fn decompress_layer(store: &Store, layer: &LayerDescriptor, dest: &Path) -> Result<()> {
    let blob = store.open_blob(&layer.digest)?;
    let mut output = File::create(dest)?;
    match layer_compression(&layer.media_type) {
        Some(LayerCompression::Gzip) => {
            let mut decoder = flate2::read::GzDecoder::new(blob);
            io::copy(&mut decoder, &mut output).map_err(|e| {
                Error::extract(format!(
                    "gzip stream for {} is corrupt or truncated: {e}",
                    layer.digest.as_str()
                ))
            })?;
        }
        Some(LayerCompression::Zstd) => {
            let mut decoder = ruzstd::decoding::StreamingDecoder::new(blob).map_err(|e| {
                Error::extract(format!(
                    "zstd stream for {} is corrupt or truncated: {e}",
                    layer.digest.as_str()
                ))
            })?;
            io::copy(&mut decoder, &mut output).map_err(|e| {
                Error::extract(format!(
                    "zstd stream for {} is corrupt or truncated: {e}",
                    layer.digest.as_str()
                ))
            })?;
        }
        None => {
            return Err(Error::UnsupportedCompression {
                media_type: layer.media_type.clone(),
            });
        }
    }
    output.flush()?;
    Ok(())
}

#[derive(Debug)]
enum Whiteout {
    Name { components: Vec<String> },
    Opaque { dir: Vec<String> },
}

fn collect_whiteouts(tar_path: &Path) -> Result<Vec<Whiteout>> {
    let file = File::open(tar_path)?;
    let mut archive = Archive::new(file);
    let mut whiteouts = Vec::new();
    for entry in archive.entries().map_err(tar_err)? {
        let entry = entry.map_err(tar_err)?;
        if is_tar_metadata(entry.header().entry_type()) {
            continue;
        }
        let name = entry_name(&entry)?;
        let components = normalize_relative(&name)?;
        if let Some(whiteout) = parse_whiteout(&components) {
            whiteouts.push(whiteout);
        }
    }
    Ok(whiteouts)
}

fn parse_whiteout(components: &[String]) -> Option<Whiteout> {
    let base = components.last()?;
    if base == ".wh..wh..opq" {
        return Some(Whiteout::Opaque {
            dir: components[..components.len() - 1].to_vec(),
        });
    }
    if let Some(name) = base.strip_prefix(".wh.") {
        if name.is_empty() || name == ".wh..opq" {
            return None;
        }
        let mut target = components[..components.len() - 1].to_vec();
        target.push(name.to_string());
        return Some(Whiteout::Name { components: target });
    }
    None
}

fn apply_whiteouts(rootfs: &Path, whiteouts: &[Whiteout]) -> Result<()> {
    for whiteout in whiteouts {
        match whiteout {
            Whiteout::Opaque { dir } => apply_opaque(rootfs, dir)?,
            Whiteout::Name { .. } => {}
        }
    }
    for whiteout in whiteouts {
        if let Whiteout::Name { components } = whiteout {
            apply_name_whiteout(rootfs, components)?;
        }
    }
    Ok(())
}

fn apply_opaque(rootfs: &Path, dir: &[String]) -> Result<()> {
    let Some(path) = resolve_dir(rootfs, dir, false)? else {
        return Ok(());
    };
    for child in fs::read_dir(&path)? {
        let child = child?;
        remove_node(&child.path())?;
    }
    Ok(())
}

fn apply_name_whiteout(rootfs: &Path, components: &[String]) -> Result<()> {
    if components.is_empty() {
        return Ok(());
    }
    let guest = guest_path(components);
    match resolve_parent(rootfs, components, false) {
        Ok((parent, last)) => {
            remove_node(&parent.join(last))?;
            Ok(())
        }
        Err(Error::Containment { reason, .. }) if reason.contains("missing") => Ok(()),
        Err(e) => Err(match e {
            Error::Containment { path: _, reason } => Error::containment(guest, reason),
            other => other,
        }),
    }
}

fn unpack_entries(tar_path: &Path, rootfs: &Path, sidecar: &mut SidecarWriter) -> Result<()> {
    let file = File::open(tar_path)?;
    let mut archive = Archive::new(file);
    for entry in archive.entries().map_err(tar_err)? {
        let mut entry = entry.map_err(tar_err)?;
        let entry_type = entry.header().entry_type();
        if is_tar_metadata(entry_type) {
            continue;
        }
        let name = entry_name(&entry)?;
        let components = normalize_relative(&name)?;
        if parse_whiteout(&components).is_some() {
            io::copy(&mut entry, &mut io::sink())?;
            continue;
        }
        unpack_one(&mut entry, rootfs, &components, sidecar)?;
    }
    Ok(())
}

fn unpack_one<R: Read>(
    entry: &mut tar::Entry<'_, R>,
    rootfs: &Path,
    components: &[String],
    sidecar: &mut SidecarWriter,
) -> Result<()> {
    let header = entry.header();
    let uid = header.uid().unwrap_or(0) as u32;
    let gid = header.gid().unwrap_or(0) as u32;
    let mode = header.mode().unwrap_or(0o644);
    let entry_type = header.entry_type();
    let typeflag = header.as_bytes()[156];
    let major = header.device_major().ok().flatten().unwrap_or(0);
    let minor = header.device_minor().ok().flatten().unwrap_or(0);
    let guest = guest_path(components);

    if components.is_empty() {
        sidecar.record_inode("", uid, gid, mode);
        sidecar.remember_dir(Vec::new(), mode);
        try_chmod(rootfs, mode);
        try_chown(rootfs, uid, gid);
        return Ok(());
    }

    if typeflag == b's' {
        io::copy(entry, &mut io::sink())?;
        return Ok(());
    }

    match entry_type {
        EntryType::Directory => {
            let dir = resolve_dir(rootfs, components, true)?
                .ok_or_else(|| Error::extract(format!("could not create directory `{guest}`")))?;
            sidecar.record_inode(&guest, uid, gid, mode);
            sidecar.remember_dir(components.to_vec(), mode);
            try_chown(&dir, uid, gid);
            Ok(())
        }
        EntryType::Regular | EntryType::Continuous => {
            let dest = prepare_leaf(rootfs, components)?;
            write_regular(&dest, entry, mode)?;
            try_chown(&dest, uid, gid);
            sidecar.record_inode(&guest, uid, gid, mode);
            Ok(())
        }
        EntryType::Symlink => {
            let dest = prepare_leaf(rootfs, components)?;
            let target = link_target_bytes(entry)?;
            let target_os = bytes_to_os(&target, &guest)?;
            symlink(&target_os, &dest)?;
            sidecar.record_inode(&guest, uid, gid, mode);
            Ok(())
        }
        EntryType::Link => {
            let dest = prepare_leaf(rootfs, components)?;
            let link_name = link_target_string(entry)?;
            let target_components = normalize_relative(&link_name)?;
            if target_components.is_empty() {
                return Err(Error::containment(
                    link_name,
                    "hard-link target is the destination root",
                ));
            }
            let (parent, last) = resolve_parent(rootfs, &target_components, false)?;
            let target_path = parent.join(&last);
            let meta = fs::symlink_metadata(&target_path).map_err(|_| {
                Error::containment(
                    link_name.clone(),
                    "hard-link target is missing inside the destination root",
                )
            })?;
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(Error::containment(
                    link_name,
                    "hard-link target must be an existing non-directory inside the root",
                ));
            }
            let linked = fs::hard_link(&target_path, &dest);
            finish_hard_link(linked, &target_path, &dest, &meta)?;
            sidecar.record_inode(&guest, uid, gid, mode);
            Ok(())
        }
        EntryType::Char | EntryType::Block => {
            io::copy(entry, &mut io::sink())?;
            let dev_type = if entry_type == EntryType::Char {
                b'c'
            } else {
                b'b'
            };
            sidecar.records.push(SidecarRecord::Device {
                path: guest.clone(),
                uid,
                gid,
                mode,
                dev_type,
                major,
                minor,
            });
            Ok(())
        }
        EntryType::Fifo => {
            io::copy(entry, &mut io::sink())?;
            let dest = prepare_leaf(rootfs, components)?;
            if try_mkfifo(&dest, mode) {
                try_chmod(&dest, mode);
                try_chown(&dest, uid, gid);
            }
            sidecar.record_inode(&guest, uid, gid, mode);
            Ok(())
        }
        other => Err(Error::extract(format!(
            "unsupported tar entry type {other:?} for `{guest}`"
        ))),
    }
}

fn prepare_leaf(rootfs: &Path, components: &[String]) -> Result<PathBuf> {
    let (parent, last) = resolve_parent(rootfs, components, true)?;
    let dest = parent.join(&last);
    remove_node(&dest)?;
    Ok(dest)
}

fn write_regular(dest: &Path, reader: &mut impl Read, mode: u32) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(O_NOFOLLOW)
        .open(dest)?;
    io::copy(reader, &mut file)?;
    file.flush()?;
    try_chmod(dest, mode);
    Ok(())
}

/// Android's app sandbox refuses `link()`, so a permission error falls back
/// to an independent copy of the target. Every other error fails extract.
fn finish_hard_link(
    linked: io::Result<()>,
    target: &Path,
    dest: &Path,
    meta: &fs::Metadata,
) -> Result<()> {
    match linked {
        Ok(()) => Ok(()),
        Err(err) if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => {
            copy_link_target(target, dest, meta)
        }
        Err(err) => Err(err.into()),
    }
}

fn copy_link_target(target: &Path, dest: &Path, meta: &fs::Metadata) -> Result<()> {
    let mode = meta.mode() & 0o7777;
    let kind = meta.file_type();
    if kind.is_fifo() {
        // Never open a FIFO: a blocking read-only open waits for a writer.
        if !try_mkfifo(dest, mode) {
            return Err(Error::extract("cannot copy hard-linked FIFO"));
        }
    } else if kind.is_file() {
        let mut input = open_link_target(target, mode)?;
        if !input.metadata()?.is_file() {
            return Err(Error::extract(
                "hard-link target changed while it was being copied",
            ));
        }
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(dest)?;
        io::copy(&mut input, &mut output)?;
        output.flush()?;
    } else {
        return Err(Error::extract(
            "hard-link target cannot be copied: expected a regular file or FIFO",
        ));
    }
    try_chown(dest, meta.uid(), meta.gid());
    fs::set_permissions(dest, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Open `target` read-only without following a symlink. A file without
/// owner-read gets that bit only for the duration of the open.
fn open_link_target(target: &Path, mode: u32) -> io::Result<File> {
    let open = || {
        OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | libc::O_NONBLOCK)
            .open(target)
    };
    if mode & 0o400 != 0 {
        return open();
    }
    fs::set_permissions(target, fs::Permissions::from_mode(mode | 0o400))?;
    let opened = open();
    fs::set_permissions(target, fs::Permissions::from_mode(mode))?;
    opened
}

fn try_chmod(path: &Path, mode: u32) {
    let perm_bits = mode & 0o7777;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(perm_bits));
}

fn try_chown(path: &Path, uid: u32, gid: u32) {
    let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
}

fn try_mkfifo(path: &Path, mode: u32) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::mkfifo(c_path.as_ptr(), (mode & 0o777) as libc::mode_t) == 0 }
}

fn is_tar_metadata(entry_type: EntryType) -> bool {
    entry_type.is_gnu_longname()
        || entry_type.is_gnu_longlink()
        || entry_type.is_pax_global_extensions()
        || entry_type.is_pax_local_extensions()
}

fn entry_name<R: Read>(entry: &tar::Entry<'_, R>) -> Result<String> {
    let bytes = entry.path_bytes();
    String::from_utf8(bytes.into_owned())
        .map_err(|_| Error::extract("tar entry name is not valid UTF-8"))
}

fn link_target_bytes<R: Read>(entry: &tar::Entry<'_, R>) -> Result<Vec<u8>> {
    match entry.link_name_bytes() {
        Some(bytes) => Ok(bytes.into_owned()),
        None => Err(Error::extract("symlink is missing a target")),
    }
}

fn link_target_string<R: Read>(entry: &tar::Entry<'_, R>) -> Result<String> {
    let bytes = link_target_bytes(entry)?;
    String::from_utf8(bytes).map_err(|_| Error::extract("hard-link target is not valid UTF-8"))
}

fn bytes_to_os(bytes: &[u8], guest: &str) -> Result<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    if bytes.contains(&0) {
        return Err(Error::containment(
            guest,
            "symlink target contains a NUL byte",
        ));
    }
    Ok(std::ffi::OsString::from_vec(bytes.to_vec()))
}

fn tar_err(err: io::Error) -> Error {
    Error::extract(format!("tar error: {err}"))
}

#[derive(Default)]
struct SidecarWriter {
    records: Vec<SidecarRecord>,
    dir_modes: Vec<(Vec<String>, u32)>,
}

impl SidecarWriter {
    fn record_inode(&mut self, path: &str, uid: u32, gid: u32, mode: u32) {
        self.records.push(SidecarRecord::Inode {
            path: path.to_string(),
            uid,
            gid,
            mode,
        });
    }

    fn remember_dir(&mut self, components: Vec<String>, mode: u32) {
        self.dir_modes.push((components, mode));
    }

    fn apply_dir_modes(&self, rootfs: &Path) -> Result<()> {
        for (components, mode) in self.dir_modes.iter().rev() {
            if let Some(path) = resolve_dir(rootfs, components, false)? {
                try_chmod(&path, *mode);
            }
        }
        Ok(())
    }
}

pub(crate) fn write_sidecar_atomic(path: &Path, records: &[SidecarRecord]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::extract("sidecar path has no parent"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(temp_name("meta"));
    let write = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(&[SIDECAR_VERSION])?;
        for record in records {
            let payload = encode_record(record)?;
            file.write_all(&(payload.len() as u32).to_le_bytes())?;
            file.write_all(&payload)?;
        }
        file.flush()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write
}

fn encode_record(record: &SidecarRecord) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    match record {
        SidecarRecord::Inode {
            path,
            uid,
            gid,
            mode,
        } => {
            write_path(&mut payload, path)?;
            payload.push(KIND_INODE);
            payload.extend_from_slice(&uid.to_le_bytes());
            payload.extend_from_slice(&gid.to_le_bytes());
            payload.extend_from_slice(&mode.to_le_bytes());
        }
        SidecarRecord::Device {
            path,
            uid,
            gid,
            mode,
            dev_type,
            major,
            minor,
        } => {
            write_path(&mut payload, path)?;
            payload.push(KIND_DEVICE);
            payload.extend_from_slice(&uid.to_le_bytes());
            payload.extend_from_slice(&gid.to_le_bytes());
            payload.extend_from_slice(&mode.to_le_bytes());
            payload.push(*dev_type);
            payload.extend_from_slice(&major.to_le_bytes());
            payload.extend_from_slice(&minor.to_le_bytes());
        }
    }
    Ok(payload)
}

fn write_path(payload: &mut Vec<u8>, path: &str) -> Result<()> {
    let bytes = path.as_bytes();
    payload.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    payload.extend_from_slice(bytes);
    Ok(())
}

fn decode_sidecar(bytes: &[u8]) -> Result<Vec<SidecarRecord>> {
    if bytes.is_empty() {
        return Err(Error::extract("sidecar is empty"));
    }
    if bytes[0] != SIDECAR_VERSION {
        return Err(Error::extract(format!(
            "unsupported sidecar version {}",
            bytes[0]
        )));
    }
    let mut i = 1usize;
    let mut records = Vec::new();
    while i < bytes.len() {
        if i + 4 > bytes.len() {
            return Err(Error::extract("truncated sidecar record length"));
        }
        let len = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
        i += 4;
        if i + len > bytes.len() {
            return Err(Error::extract("truncated sidecar payload"));
        }
        records.push(decode_record(&bytes[i..i + len])?);
        i += len;
    }
    Ok(records)
}

fn decode_record(payload: &[u8]) -> Result<SidecarRecord> {
    if payload.len() < 4 {
        return Err(Error::extract("sidecar payload is too short"));
    }
    let path_len = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
    if payload.len() < 4 + path_len + 1 {
        return Err(Error::extract("sidecar path is truncated"));
    }
    let path = std::str::from_utf8(&payload[4..4 + path_len])
        .map_err(|_| Error::extract("sidecar path is not UTF-8"))?
        .to_string();
    let mut i = 4 + path_len;
    let kind = payload[i];
    i += 1;
    match kind {
        KIND_INODE => {
            if payload.len() < i + 12 {
                return Err(Error::extract("sidecar inode record is truncated"));
            }
            Ok(SidecarRecord::Inode {
                path,
                uid: u32::from_le_bytes(payload[i..i + 4].try_into().unwrap()),
                gid: u32::from_le_bytes(payload[i + 4..i + 8].try_into().unwrap()),
                mode: u32::from_le_bytes(payload[i + 8..i + 12].try_into().unwrap()),
            })
        }
        KIND_DEVICE => {
            if payload.len() < i + 21 {
                return Err(Error::extract("sidecar device record is truncated"));
            }
            Ok(SidecarRecord::Device {
                path,
                uid: u32::from_le_bytes(payload[i..i + 4].try_into().unwrap()),
                gid: u32::from_le_bytes(payload[i + 4..i + 8].try_into().unwrap()),
                mode: u32::from_le_bytes(payload[i + 8..i + 12].try_into().unwrap()),
                dev_type: payload[i + 12],
                major: u32::from_le_bytes(payload[i + 13..i + 17].try_into().unwrap()),
                minor: u32::from_le_bytes(payload[i + 17..i + 21].try_into().unwrap()),
            })
        }
        other => Err(Error::extract(format!(
            "unknown sidecar record kind {other}"
        ))),
    }
}

fn current_uid() -> u32 {
    unsafe { libc::getuid() }
}

fn current_gid() -> u32 {
    unsafe { libc::getgid() }
}

fn temp_name(prefix: &str) -> String {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{}-{}-{}", std::process::id(), nanos, n)
}

#[derive(Debug, Deserialize)]
struct ManifestLayers {
    layers: Vec<LayerJson>,
}

#[derive(Debug, Deserialize)]
struct LayerJson {
    digest: String,
    #[serde(rename = "mediaType")]
    media_type: String,
    size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(temp_name("graft-link"));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    fn refused(errno: i32, target: &Path, dest: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(target).unwrap();
        finish_hard_link(
            Err(io::Error::from_raw_os_error(errno)),
            target,
            dest,
            &meta,
        )
    }

    #[test]
    fn refused_hard_link_copies_content_and_mode() {
        for errno in [libc::EACCES, libc::EPERM] {
            for mode in [0o755, 0o4750, 0o000, 0o200] {
                let dir = TempDir::new();
                let (target, dest) = (dir.0.join("a"), dir.0.join("b"));
                fs::write(&target, b"payload").unwrap();
                chmod(&target, mode);
                let mode = mode_of(&target);

                refused(errno, &target, &dest).unwrap();

                let (a, b) = (
                    fs::symlink_metadata(&target).unwrap(),
                    fs::symlink_metadata(&dest).unwrap(),
                );
                assert!(b.is_file());
                assert_ne!(a.ino(), b.ino());
                assert_eq!(mode_of(&target), mode);
                assert_eq!(mode_of(&dest), mode);
                chmod(&dest, 0o600);
                assert_eq!(fs::read(&dest).unwrap(), b"payload");
            }
        }
    }

    #[test]
    fn refused_hard_link_to_fifo_creates_fifo() {
        let dir = TempDir::new();
        let (target, dest) = (dir.0.join("a"), dir.0.join("b"));
        if !try_mkfifo(&target, 0o600) {
            return;
        }
        chmod(&target, 0o640);

        refused(libc::EACCES, &target, &dest).unwrap();

        assert!(fs::symlink_metadata(&dest).unwrap().file_type().is_fifo());
        assert_eq!(mode_of(&dest), 0o640);
    }

    #[test]
    fn link_target_open_does_not_follow_symlinks() {
        let dir = TempDir::new();
        let (real, link) = (dir.0.join("real"), dir.0.join("link"));
        fs::write(&real, b"x").unwrap();
        symlink(&real, &link).unwrap();

        let err = open_link_target(&link, 0o644).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ELOOP));
    }

    #[test]
    fn nofollow_flag_refuses_symlinks_on_this_architecture() {
        let dir = TempDir::new();
        let (real, link) = (dir.0.join("real"), dir.0.join("link"));
        fs::write(&real, b"x").unwrap();
        symlink(&real, &link).unwrap();

        let err = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(&link)
            .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ELOOP));
        #[cfg(any(target_os = "linux", target_os = "android"))]
        assert_ne!(O_NOFOLLOW, libc::O_LARGEFILE);
    }

    #[test]
    fn other_hard_link_errors_still_fail() {
        let dir = TempDir::new();
        let (target, dest) = (dir.0.join("a"), dir.0.join("b"));
        fs::write(&target, b"x").unwrap();

        let err = refused(libc::EXDEV, &target, &dest).unwrap_err();
        assert!(matches!(err, Error::Io(e) if e.raw_os_error() == Some(libc::EXDEV)));
        assert!(!dest.exists());
    }
}
