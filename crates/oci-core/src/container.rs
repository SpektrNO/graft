//! Per-container rootfs copies, guest DNS files, and bind lists.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::IpAddr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{
    lchown, symlink, DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt,
};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::{load_image_config, merge_config, normalize_guest_path, Bind, RunOptions};
use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::extract::{read_sidecar, write_sidecar_atomic, ExtractResult, SidecarRecord};
use crate::store::Store;
use crate::vfs_policy::{
    guest_path, host_path, missing_dir_components, remove_node, resolve_dir, resolve_parent,
};

static CONTAINER_COUNTER: AtomicU64 = AtomicU64::new(0);

const DEFAULT_DNS: [&str; 2] = ["1.1.1.1", "8.8.8.8"];
const MAX_NAMESERVERS: usize = 3;
const HOSTS: &str = "127.0.0.1 localhost\n::1 localhost ip6-localhost ip6-loopback\n";
const DEVICE_BINDS: [&str; 4] = ["dev/null", "dev/zero", "dev/urandom", "dev/random"];
const KERNEL_BINDS: [&str; 2] = ["proc", "sys"];

/// Host facts used to choose nameservers and default binds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostContext {
    /// Termux `$PREFIX/etc/resolv.conf`, when `PREFIX` is set.
    pub termux_resolv_conf: Option<PathBuf>,
    /// Raw `net.dns1` and `net.dns2` property values.
    pub android_dns: Vec<String>,
    /// Directory under which the fixed default bind paths are looked up.
    pub device_root: PathBuf,
    /// Targets of the stdio file descriptors.
    pub stdio_ttys: Vec<PathBuf>,
    /// Raw `GRAFT_DNS_FALLBACK` value.
    pub fallback_dns_env: Option<String>,
}

impl HostContext {
    /// Read the host facts from the current process.
    pub fn from_process() -> Self {
        let termux_resolv_conf = std::env::var_os("PREFIX")
            .filter(|prefix| !prefix.is_empty())
            .map(|prefix| PathBuf::from(prefix).join("etc/resolv.conf"));
        let getprop = if Path::new("/system/bin/getprop").exists() {
            "/system/bin/getprop"
        } else {
            "getprop"
        };
        let android_dns = ["net.dns1", "net.dns2"]
            .into_iter()
            .filter_map(|name| read_property(getprop, name))
            .collect();
        let stdio_ttys = (0..=2)
            .filter_map(|fd| fs::read_link(format!("/proc/self/fd/{fd}")).ok())
            .collect();
        let fallback_dns_env = std::env::var_os("GRAFT_DNS_FALLBACK")
            .map(|value| value.to_string_lossy().into_owned());
        Self {
            termux_resolv_conf,
            android_dns,
            device_root: PathBuf::from("/"),
            stdio_ttys,
            fallback_dns_env,
        }
    }
}

fn read_property(getprop: &str, name: &str) -> Option<String> {
    let output = Command::new(getprop)
        .arg(name)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// One prepared container. The fields from `rootfs` on map onto a runtime spec.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedContainer {
    pub id: String,
    pub dir: PathBuf,
    pub manifest_digest: Digest,
    pub rootfs: PathBuf,
    pub entrypoint_argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub binds: Vec<Bind>,
    pub fake_root: bool,
    pub meta_db: PathBuf,
}

/// Copy an extracted image into a new `<store>/containers/<id>/` and write
/// the guest DNS files into that copy. The image tree is only read.
pub fn prepare_container(
    store: &Store,
    image: &ExtractResult,
    options: &RunOptions,
    host: &HostContext,
) -> Result<PreparedContainer> {
    let config = load_image_config(store, &image.manifest_digest)?;
    let merged = merge_config(&config, options)?;
    let binds = build_binds(options, host)?;
    let resolv_conf = build_resolv_conf(options, host)?;

    match fs::symlink_metadata(&image.rootfs) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(Error::container(format!(
                "image rootfs {} is not a real directory",
                image.rootfs.display()
            )))
        }
        Err(e) => {
            return Err(Error::container(format!(
                "image rootfs {}: {e}",
                image.rootfs.display()
            )))
        }
    }
    let mut records = read_sidecar(&image.meta_db)?;

    let id = next_id();
    let dir = std::path::absolute(store.container_dir(&id))?;
    let tmp = store.tmp_dir();
    fs::create_dir_all(&tmp)?;
    let work = tmp.join(format!("container-{id}"));
    fs::create_dir(&work)?;

    let staged = (|| {
        let rootfs = work.join("rootfs");
        let meta = work.join("meta");
        copy_tree(&image.rootfs, &rootfs)?;
        copy_bytes(&image.meta_db, &meta)
            .map_err(|e| Error::container(format!("cannot copy image sidecar: {e}")))?;

        write_guest_files(&rootfs, &resolv_conf, &mut records)?;
        ensure_cwd(&rootfs, &merged.cwd, &binds, &mut records)?;
        write_sidecar_atomic(&meta, &records)?;

        fs::create_dir_all(store.containers_dir())?;
        fs::rename(&work, &dir)?;
        Ok(())
    })();
    if let Err(err) = staged {
        let _ = remove_tree(&work);
        return Err(err);
    }

    Ok(PreparedContainer {
        id,
        rootfs: dir.join("rootfs"),
        meta_db: dir.join("meta"),
        dir,
        manifest_digest: image.manifest_digest.clone(),
        entrypoint_argv: merged.argv,
        env: merged.env,
        cwd: merged.cwd,
        binds,
        fake_root: options.fake_root,
    })
}

/// Delete one container directory created by [`prepare_container`].
pub fn remove_container(store: &Store, container: &PreparedContainer) -> Result<()> {
    remove_container_dir(store, &container.dir)
}

/// Delete `<store>/containers/<id>/` for an id read back from disk.
pub fn remove_container_id(store: &Store, id: &str) -> Result<()> {
    let mut components = Path::new(id).components();
    let single = matches!(components.next(), Some(Component::Normal(name)) if name == id)
        && components.next().is_none();
    if !single {
        return Err(Error::container(format!("invalid container id `{id}`")));
    }
    remove_container_dir(store, &store.container_dir(id))
}

fn remove_container_dir(store: &Store, path: &Path) -> Result<()> {
    let containers = std::path::absolute(store.containers_dir())?;
    let dir = std::path::absolute(path)?;
    let direct_child = dir.parent() == Some(containers.as_path())
        && matches!(dir.components().next_back(), Some(Component::Normal(_)));
    if !direct_child {
        return Err(Error::container(format!(
            "{} is not a container directory under {}",
            path.display(),
            containers.display()
        )));
    }
    let meta = fs::symlink_metadata(&dir)
        .map_err(|e| Error::container(format!("container {}: {e}", dir.display())))?;
    if !meta.is_dir() {
        return Err(Error::container(format!(
            "container {} is not a real directory",
            dir.display()
        )));
    }
    remove_tree(&dir)
        .map_err(|e| Error::container(format!("cannot remove container {}: {e}", dir.display())))
}

fn next_id() -> String {
    let n = CONTAINER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, n)
}

// ---- copy ----

fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(source).map_err(|e| read_err("/", e))?;
    let mut copier = Copier {
        links: HashMap::new(),
        dir_modes: Vec::new(),
    };
    copier.copy_dir(source, dest, "", &meta)?;
    // Apply directory modes last so hard links into earlier directories work.
    for (dir, mode) in copier.dir_modes.iter().rev() {
        set_mode(dir, *mode)?;
    }
    Ok(())
}

struct Copier {
    links: HashMap<(u64, u64), PathBuf>,
    dir_modes: Vec<(PathBuf, u32)>,
}

impl Copier {
    fn copy_dir(
        &mut self,
        source: &Path,
        dest: &Path,
        guest: &str,
        meta: &fs::Metadata,
    ) -> Result<()> {
        let entries = fs::read_dir(source).map_err(|e| read_err(guest, e))?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dest)
            .map_err(|e| copy_err(guest, e))?;
        set_mode(dest, 0o700)?;
        self.dir_modes.push((dest.to_path_buf(), meta.mode()));

        for entry in entries {
            let entry = entry.map_err(|e| read_err(guest, e))?;
            let name = entry.file_name();
            let child_guest = if guest.is_empty() {
                name.to_string_lossy().into_owned()
            } else {
                format!("{guest}/{}", name.to_string_lossy())
            };
            self.copy_node(&entry.path(), &dest.join(&name), &child_guest)?;
        }
        carry_owner(dest, meta);
        Ok(())
    }

    fn copy_node(&mut self, source: &Path, dest: &Path, guest: &str) -> Result<()> {
        let meta = fs::symlink_metadata(source).map_err(|e| read_err(guest, e))?;
        let kind = meta.file_type();
        if kind.is_dir() {
            self.copy_dir(source, dest, guest, &meta)?;
        } else if kind.is_symlink() {
            let target = fs::read_link(source).map_err(|e| read_err(guest, e))?;
            symlink(&target, dest).map_err(|e| copy_err(guest, e))?;
            carry_owner(dest, &meta);
        } else if kind.is_file() {
            let key = (meta.dev(), meta.ino());
            if let Some(existing) = self.links.get(&key) {
                if fs::hard_link(existing, dest).is_ok() {
                    return Ok(());
                }
            }
            let mut input = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(source)
                .map_err(|e| read_err(guest, e))?;
            let mut output = new_file(dest, 0o600).map_err(|e| copy_err(guest, e))?;
            io::copy(&mut input, &mut output).map_err(|e| copy_err(guest, e))?;
            drop(output);
            carry_owner(dest, &meta);
            set_mode(dest, meta.mode())?;
            if meta.nlink() > 1 {
                self.links.entry(key).or_insert_with(|| dest.to_path_buf());
            }
        } else if kind.is_fifo() && try_mkfifo(dest, meta.mode()) {
            carry_owner(dest, &meta);
            set_mode(dest, meta.mode())?;
        }
        // Sockets and device nodes are skipped.
        Ok(())
    }
}

fn read_err(guest: &str, err: io::Error) -> Error {
    Error::container(format!(
        "cannot read image path `/{}`: {err}",
        guest.trim_start_matches('/')
    ))
}

fn copy_err(guest: &str, err: io::Error) -> Error {
    Error::container(format!(
        "cannot copy image path `/{}`: {err}",
        guest.trim_start_matches('/')
    ))
}

fn carry_owner(path: &Path, meta: &fs::Metadata) {
    let _ = lchown(path, Some(meta.uid()), Some(meta.gid()));
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
}

fn new_file(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

fn copy_bytes(source: &Path, dest: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    let mut output = new_file(dest, 0o600)?;
    io::copy(&mut input, &mut output)?;
    Ok(())
}

fn try_mkfifo(path: &Path, mode: u32) -> bool {
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated path for the call.
    unsafe { libc::mkfifo(c_path.as_ptr(), (mode & 0o777) as libc::mode_t) == 0 }
}

/// Delete a tree without following symlinks, unlocking directories first.
fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return fs::remove_file(path);
    }
    set_mode(path, (meta.mode() & 0o7777) | 0o700)?;
    for entry in fs::read_dir(path)? {
        remove_tree(&entry?.path())?;
    }
    fs::remove_dir(path)
}

// ---- guest files ----

/// Temporarily grants owner write and execute on a directory.
struct WritableDir {
    path: PathBuf,
    original: Option<u32>,
}

impl WritableDir {
    fn unlock(path: &Path) -> Result<Self> {
        let mode = fs::symlink_metadata(path)?.mode() & 0o7777;
        let original = if mode & 0o300 != 0o300 {
            set_mode(path, mode | 0o300)?;
            Some(mode)
        } else {
            None
        };
        Ok(Self {
            path: path.to_path_buf(),
            original,
        })
    }

    fn restore(mut self) -> Result<()> {
        if let Some(mode) = self.original.take() {
            set_mode(&self.path, mode)?;
        }
        Ok(())
    }
}

impl Drop for WritableDir {
    fn drop(&mut self) {
        if let Some(mode) = self.original {
            let _ = set_mode(&self.path, mode);
        }
    }
}

fn resolved_components(rootfs: &Path, path: &Path) -> Result<Vec<String>> {
    let relative = path.strip_prefix(rootfs).map_err(|_| {
        Error::containment(path.display().to_string(), "resolved outside the rootfs")
    })?;
    Ok(relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect())
}

fn record_inode(records: &mut Vec<SidecarRecord>, path: &str, mode: u32) {
    records.retain(|record| match record {
        SidecarRecord::Inode { path: p, .. } | SidecarRecord::Device { path: p, .. } => p != path,
    });
    records.push(SidecarRecord::Inode {
        path: path.to_string(),
        uid: 0,
        gid: 0,
        mode,
    });
}

/// Create the missing components of a directory that `resolve_dir` reported absent.
fn create_missing_dir(
    rootfs: &Path,
    components: &[String],
    records: &mut Vec<SidecarRecord>,
) -> Result<PathBuf> {
    let (mut current, missing) = missing_dir_components(rootfs, components)?;
    let mut path = host_path(rootfs, &current);
    let guard = WritableDir::unlock(&path)?;
    for part in missing {
        current.push(part);
        path = resolve_dir(rootfs, &current, true)?.ok_or_else(|| {
            Error::container(format!("could not create `/{}`", guest_path(&current)))
        })?;
        set_mode(&path, 0o755)?;
        record_inode(records, &guest_path(&current), 0o755);
    }
    guard.restore()?;
    Ok(path)
}

fn write_guest_files(
    rootfs: &Path,
    resolv_conf: &str,
    records: &mut Vec<SidecarRecord>,
) -> Result<()> {
    let etc_name = vec!["etc".to_string()];
    let etc = match resolve_dir(rootfs, &etc_name, false)? {
        Some(etc) => etc,
        None => {
            if fs::symlink_metadata(rootfs.join("etc")).is_ok() {
                return Err(Error::containment(
                    "etc",
                    "`etc` is a symlink that does not resolve to a directory",
                ));
            }
            create_missing_dir(rootfs, &etc_name, records)?
        }
    };

    let guard = WritableDir::unlock(&etc)?;
    for (name, contents) in [("resolv.conf", resolv_conf), ("hosts", HOSTS)] {
        let (parent, last) = resolve_parent(rootfs, &["etc".to_string(), name.to_string()], false)?;
        let path = parent.join(&last);
        remove_node(&path)?;
        let mut file = new_file(&path, 0o644)?;
        file.write_all(contents.as_bytes())?;
        file.set_permissions(fs::Permissions::from_mode(0o644))?;

        let lexical = format!("etc/{name}");
        records.retain(|record| match record {
            SidecarRecord::Inode { path, .. } | SidecarRecord::Device { path, .. } => {
                *path != lexical
            }
        });
        let mut resolved = resolved_components(rootfs, &parent)?;
        resolved.push(last);
        record_inode(records, &guest_path(&resolved), 0o644);
    }
    guard.restore()
}

fn ensure_cwd(
    rootfs: &Path,
    cwd: &str,
    binds: &[Bind],
    records: &mut Vec<SidecarRecord>,
) -> Result<()> {
    if cwd == "/" || binds.iter().any(|bind| is_at_or_below(cwd, &bind.guest)) {
        return Ok(());
    }
    let components: Vec<String> = cwd[1..].split('/').map(str::to_string).collect();
    match resolve_dir(rootfs, &components, false) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => create_missing_dir(rootfs, &components, records).map(|_| ()),
        Err(Error::Containment { reason, .. }) if reason.contains("not a directory") => Err(
            Error::config(format!("working directory `{cwd}` is not a directory")),
        ),
        // Absolute or escaping symlinks are left for the backend to resolve.
        Err(Error::Containment { .. }) => Ok(()),
        Err(e) => Err(e),
    }
}

fn is_at_or_below(path: &str, base: &str) -> bool {
    path == base
        || path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

// ---- DNS ----

fn build_resolv_conf(options: &RunOptions, host: &HostContext) -> Result<String> {
    let fallback = fallback_dns(options, host)?;

    let mut servers = Vec::new();
    let mut extra = Vec::new();
    if let Some(path) = &host.termux_resolv_conf {
        if let Ok(bytes) = fs::read(path) {
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                let line = line.trim();
                let mut fields = line.split_whitespace();
                match fields.next() {
                    Some("nameserver") => {
                        if let Some(ip) = fields.next().and_then(|v| v.parse::<IpAddr>().ok()) {
                            servers.push(ip);
                        }
                    }
                    Some("search" | "domain" | "options") => extra.push(line.to_string()),
                    _ => {}
                }
            }
        }
    }
    if servers.is_empty() {
        extra.clear();
        servers = host
            .android_dns
            .iter()
            .filter_map(|value| value.trim().parse::<IpAddr>().ok())
            .collect();
    }
    if servers.is_empty() {
        servers = fallback;
    }

    let mut kept: Vec<IpAddr> = Vec::new();
    for ip in servers {
        if kept.len() < MAX_NAMESERVERS && !kept.contains(&ip) {
            kept.push(ip);
        }
    }
    let mut out = String::new();
    for ip in kept {
        out.push_str(&format!("nameserver {ip}\n"));
    }
    for line in extra {
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out)
}

fn fallback_dns(options: &RunOptions, host: &HostContext) -> Result<Vec<IpAddr>> {
    let (source, values): (&str, Vec<&str>) = if let Some(list) = &options.fallback_dns {
        ("fallback_dns", list.iter().map(String::as_str).collect())
    } else if let Some(raw) = &host.fallback_dns_env {
        ("GRAFT_DNS_FALLBACK", raw.split(',').collect())
    } else {
        ("default DNS", DEFAULT_DNS.to_vec())
    };
    if values.is_empty() {
        return Err(Error::config(format!("{source} lists no addresses")));
    }
    values
        .into_iter()
        .map(|value| {
            value
                .trim()
                .parse::<IpAddr>()
                .map_err(|_| Error::config(format!("{source} has an invalid IP address `{value}`")))
        })
        .collect()
}

// ---- binds ----

fn build_binds(options: &RunOptions, host: &HostContext) -> Result<Vec<Bind>> {
    let mut binds: Vec<Bind> = Vec::new();
    let default_bind = |relative: &str| {
        let path = host.device_root.join(relative);
        fs::metadata(&path).is_ok().then(|| Bind {
            host: path,
            guest: format!("/{relative}"),
        })
    };

    binds.extend(DEVICE_BINDS.iter().filter_map(|p| default_bind(p)));
    for tty in &host.stdio_ttys {
        let Some(path) = tty.to_str() else { continue };
        let is_pts = path
            .strip_prefix("/dev/pts/")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if is_pts && !binds.iter().any(|bind| bind.guest == path) {
            binds.push(Bind {
                host: tty.clone(),
                guest: path.to_string(),
            });
        }
    }
    binds.extend(KERNEL_BINDS.iter().filter_map(|p| default_bind(p)));

    for bind in &options.binds {
        if bind.host.as_os_str().is_empty() || bind.guest.is_empty() {
            return Err(Error::config(format!(
                "bind `{}:{}` needs both a host and a guest path",
                bind.host.display(),
                bind.guest
            )));
        }
        if bind.guest.contains(':') {
            return Err(Error::config(format!(
                "bind guest `{}` has an unsupported options suffix",
                bind.guest
            )));
        }
        let guest = normalize_guest_path(&bind.guest, "bind guest")?;
        if guest == "/" {
            return Err(Error::config("bind guest cannot be the guest root `/`"));
        }
        let host_path = std::path::absolute(&bind.host)?;
        if let Err(e) = fs::metadata(&host_path) {
            return Err(Error::config(format!(
                "bind host {} does not exist: {e}",
                bind.host.display()
            )));
        }
        let user = Bind {
            host: host_path,
            guest,
        };
        match binds.iter_mut().find(|b| b.guest == user.guest) {
            Some(existing) => *existing = user,
            None => binds.push(user),
        }
    }
    Ok(binds)
}
