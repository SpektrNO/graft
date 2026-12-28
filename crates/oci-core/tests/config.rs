use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::write::GzEncoder;
use flate2::Compression;
use oci_core::{
    extract, load_image_config, merge_config, parse_bind, prepare_container, read_sidecar,
    remove_container, Bind, Digest, Error, ExtractResult, HostContext, ImageConfig,
    LayerDescriptor, PreparedContainer, RunOptions, SidecarRecord, Store,
};
use serde_json::{json, Value};
use tar::{Builder, EntryType, Header};

static TEST_IDS: AtomicU64 = AtomicU64::new(0);

const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn image(entrypoint: &[&str], cmd: &[&str]) -> ImageConfig {
    ImageConfig {
        entrypoint: strings(entrypoint),
        cmd: strings(cmd),
        ..ImageConfig::default()
    }
}

fn is_config(err: &Error) -> bool {
    matches!(err, Error::Config { .. })
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    match fs::read_dir(dir) {
        Ok(read) => read.map(|e| e.unwrap().path()).collect(),
        Err(_) => Vec::new(),
    }
}

fn unlock_tree(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        chmod(path, 0o700);
        for child in entries(path) {
            unlock_tree(&child);
        }
    }
}

/// Snapshot of every node under `root`: mode plus content or link target.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
        for path in entries(dir) {
            let meta = fs::symlink_metadata(&path).unwrap();
            let body = if meta.file_type().is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if meta.is_dir() {
                walk(root, &path, out);
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                (meta.mode(), body),
            );
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn header(kind: EntryType, mode: u32, size: u64) -> Header {
    let mut header = Header::new_ustar();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(size);
    header
}

fn add_dir(b: &mut Builder<Vec<u8>>, path: &str, mode: u32) {
    b.append_data(
        &mut header(EntryType::Directory, mode, 0),
        path,
        Cursor::new([]),
    )
    .unwrap();
}

fn add_file(b: &mut Builder<Vec<u8>>, path: &str, data: &[u8], mode: u32) {
    let mut h = header(EntryType::Regular, mode, data.len() as u64);
    h.set_uid(1000);
    h.set_gid(1000);
    b.append_data(&mut h, path, Cursor::new(data)).unwrap();
}

fn add_link(b: &mut Builder<Vec<u8>>, kind: EntryType, path: &str, target: &str) {
    b.append_link(&mut header(kind, 0o777, 0), path, target)
        .unwrap();
}

fn default_tree(b: &mut Builder<Vec<u8>>) {
    add_dir(b, "etc", 0o755);
    add_file(b, "etc/hostname", b"graft\n", 0o644);
    add_file(b, "etc/resolv.conf", b"nameserver 10.0.0.1\n", 0o600);
    add_file(b, "etc/hosts", b"10.0.0.2 image\n", 0o600);
    add_dir(b, "root", 0o700);
}

struct Fixture {
    base: PathBuf,
    store: Store,
    image: ExtractResult,
    host: HostContext,
}

impl Fixture {
    fn new() -> Self {
        Self::build(json!({"config": {"Cmd": ["/bin/sh"]}}), default_tree)
    }

    fn build(config: Value, tree: impl FnOnce(&mut Builder<Vec<u8>>)) -> Self {
        let base = std::env::temp_dir().join(format!(
            "graft-config-{}-{}",
            std::process::id(),
            TEST_IDS.fetch_add(1, Ordering::Relaxed)
        ));
        let store = Store::open(base.join("store")).unwrap();

        let mut builder = Builder::new(Vec::new());
        tree(&mut builder);
        let tar = builder.into_inner().unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        let layer_bytes = encoder.finish().unwrap();
        let layer = LayerDescriptor {
            digest: put(&store, &layer_bytes),
            media_type: "application/vnd.oci.image.layer.v1.tar+gzip".to_string(),
            size: layer_bytes.len() as u64,
        };

        let config_digest = put(&store, config.to_string().as_bytes());
        let manifest = json!({
            "schemaVersion": 2,
            "config": {"digest": config_digest.as_str()},
            "layers": [{
                "digest": layer.digest.as_str(),
                "mediaType": layer.media_type,
                "size": layer.size,
            }],
        });
        let manifest_digest = put(&store, manifest.to_string().as_bytes());
        let image = extract(&store, &manifest_digest, &[layer]).unwrap();

        let devices = base.join("devices");
        fs::create_dir_all(devices.join("dev")).unwrap();
        for name in ["null", "zero", "urandom", "random"] {
            fs::write(devices.join("dev").join(name), b"").unwrap();
        }
        fs::create_dir(devices.join("proc")).unwrap();
        fs::create_dir(devices.join("sys")).unwrap();

        let host = HostContext {
            termux_resolv_conf: None,
            android_dns: Vec::new(),
            device_root: devices,
            stdio_ttys: Vec::new(),
            fallback_dns_env: None,
        };
        Self {
            base,
            store,
            image,
            host,
        }
    }

    fn prepare(&self, options: &RunOptions) -> Result<PreparedContainer, Error> {
        prepare_container(&self.store, &self.image, options, &self.host)
    }

    fn ok(&self) -> PreparedContainer {
        self.prepare(&RunOptions::default()).unwrap()
    }

    fn assert_nothing_left(&self) {
        assert!(entries(&self.store.containers_dir()).is_empty());
        assert!(entries(&self.store.tmp_dir()).is_empty());
    }

    fn resolv(&self, options: &RunOptions) -> String {
        let c = self.prepare(options).unwrap();
        fs::read_to_string(c.rootfs.join("etc/resolv.conf")).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unlock_tree(&self.base);
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn put(store: &Store, bytes: &[u8]) -> Digest {
    let digest = Digest::hash_bytes(bytes);
    store.ingest_bytes(&digest, bytes).unwrap();
    digest
}

fn guests(c: &PreparedContainer) -> Vec<&str> {
    c.binds.iter().map(|b| b.guest.as_str()).collect()
}

// 1
#[test]
fn default_argv_is_entrypoint_then_cmd() {
    let img = image(&["python3"], &["-m", "http.server"]);
    let merged = merge_config(&img, &RunOptions::default()).unwrap();
    assert_eq!(merged.argv, strings(&["python3", "-m", "http.server"]));

    let empty = RunOptions {
        command: Some(Vec::new()),
        ..RunOptions::default()
    };
    assert_eq!(merge_config(&img, &empty).unwrap().argv, merged.argv);
}

// 2
#[test]
fn user_command_replaces_cmd() {
    let img = image(&["python3"], &["-m", "http.server"]);
    let options = RunOptions {
        command: Some(strings(&["-c", "print(1)"])),
        ..RunOptions::default()
    };
    assert_eq!(
        merge_config(&img, &options).unwrap().argv,
        strings(&["python3", "-c", "print(1)"])
    );
}

// 3
#[test]
fn user_command_without_entrypoint() {
    let img = image(&[], &["/bin/sh"]);
    let options = RunOptions {
        command: Some(strings(&["ls", "-l"])),
        ..RunOptions::default()
    };
    assert_eq!(
        merge_config(&img, &options).unwrap().argv,
        strings(&["ls", "-l"])
    );
}

// 4
#[test]
fn no_command_fails_without_container() {
    let fx = Fixture::build(json!({"config": {}}), default_tree);
    let err = fx.prepare(&RunOptions::default()).unwrap_err();
    assert!(is_config(&err), "{err}");
    fx.assert_nothing_left();

    assert!(is_config(
        &merge_config(&image(&[""], &[]), &RunOptions::default()).unwrap_err()
    ));
    assert!(is_config(
        &merge_config(&image(&["sh"], &["a\0b"]), &RunOptions::default()).unwrap_err()
    ));
}

// 5
#[test]
fn null_and_missing_fields_are_empty() {
    let fx = Fixture::build(
        json!({"architecture": "arm64", "config": {"Entrypoint": null, "Cmd": ["sh"], "User": "x"}}),
        default_tree,
    );
    let config = load_image_config(&fx.store, &fx.image.manifest_digest).unwrap();
    assert_eq!(config, image(&[], &["sh"]));

    let fx = Fixture::build(json!({"config": null}), default_tree);
    let config = load_image_config(&fx.store, &fx.image.manifest_digest).unwrap();
    assert_eq!(config, ImageConfig::default());

    let fx = Fixture::build(json!({"config": {"Cmd": "sh"}}), default_tree);
    let err = load_image_config(&fx.store, &fx.image.manifest_digest).unwrap_err();
    assert!(is_config(&err), "{err}");
}

// 6
#[test]
fn env_override_keeps_position() {
    let mut img = image(&[], &["sh"]);
    img.env = strings(&["HOME=/root", "LANG=C", "PATH=/bin"]);
    let options = RunOptions {
        env: strings(&["HOME=/home/guest"]),
        ..RunOptions::default()
    };
    assert_eq!(
        merge_config(&img, &options).unwrap().env,
        pairs(&[("HOME", "/home/guest"), ("LANG", "C"), ("PATH", "/bin")])
    );

    let options = RunOptions {
        env: strings(&["A=1", "A=b=c", "E="]),
        ..RunOptions::default()
    };
    let env = merge_config(&img, &options).unwrap().env;
    assert_eq!(env[3..], pairs(&[("A", "b=c"), ("E", "")]));
}

// 7
#[test]
fn env_validation_and_defaults() {
    let mut img = image(&[], &["sh"]);
    img.env = strings(&["NOEQUALS", "=empty", "LANG=C"]);
    assert_eq!(
        merge_config(&img, &RunOptions::default()).unwrap().env,
        pairs(&[("LANG", "C"), ("PATH", DEFAULT_PATH), ("HOME", "/root")])
    );
    for bad in ["NOEQUALS", "=x", "A=b\0"] {
        let options = RunOptions {
            env: strings(&[bad]),
            ..RunOptions::default()
        };
        assert!(is_config(&merge_config(&img, &options).unwrap_err()));
    }
}

// 8
#[test]
fn host_environment_does_not_leak() {
    // Re-run this test in a child so the parallel test process keeps its environment.
    // LD_PRELOAD is set after the child starts because bionic refuses to launch
    // a process whose preload library is missing.
    const CHILD: &str = "GRAFT_TEST_ENV_CHILD";
    if std::env::var(CHILD).as_deref() != Ok("1") {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "host_environment_does_not_leak"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let report = format!(
            "child {}\nstdout:\n{stdout}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{report}");
        assert!(stdout.contains("1 passed"), "{report}");
        return;
    }
    std::env::set_var("LD_PRELOAD", "/nonexistent/graft-libhook.so");
    let mut img = image(&[], &["sh"]);
    img.env = strings(&["LD_LIBRARY_PATH=/opt/lib"]);
    let env = merge_config(&img, &RunOptions::default()).unwrap().env;
    assert!(env.iter().all(|(k, _)| k != "LD_PRELOAD"));
    assert_eq!(
        env[0],
        ("LD_LIBRARY_PATH".to_string(), "/opt/lib".to_string())
    );
}

// 9
#[test]
fn cwd_precedence_and_normalization() {
    let mut img = image(&[], &["sh"]);
    assert_eq!(merge_config(&img, &RunOptions::default()).unwrap().cwd, "/");
    img.working_dir = "/root".to_string();
    assert_eq!(
        merge_config(&img, &RunOptions::default()).unwrap().cwd,
        "/root"
    );
    let with = |dir: &str| {
        merge_config(
            &img,
            &RunOptions {
                workdir: Some(dir.to_string()),
                ..RunOptions::default()
            },
        )
    };
    assert_eq!(with("/tmp/").unwrap().cwd, "/tmp");
    assert_eq!(with("/a/../b").unwrap().cwd, "/b");
    assert_eq!(with("//a/./b/").unwrap().cwd, "/a/b");
    for bad in ["relative", "", "/..", "/a\0"] {
        assert!(is_config(&with(bad).unwrap_err()), "{bad:?}");
    }
}

// 10
#[test]
fn cwd_is_created_only_in_the_copy() {
    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        default_tree(b);
        add_dir(b, "ro", 0o555);
        add_link(b, EntryType::Symlink, "abs", "/opt");
    });
    let options = RunOptions {
        workdir: Some("/work/new".to_string()),
        ..RunOptions::default()
    };
    let c = fx.prepare(&options).unwrap();
    assert!(c.rootfs.join("work/new").is_dir());
    assert_eq!(mode_of(&c.rootfs.join("work/new")), 0o755);
    assert!(!fx.image.rootfs.join("work").exists());
    let records = read_sidecar(&c.meta_db).unwrap();
    for dir in ["work", "work/new"] {
        assert!(records.contains(&inode(dir, 0o755)));
    }

    let options = RunOptions {
        workdir: Some("/mnt/data/sub".to_string()),
        binds: vec![Bind {
            host: fx.base.clone(),
            guest: "/mnt/data".to_string(),
        }],
        ..RunOptions::default()
    };
    let c = fx.prepare(&options).unwrap();
    assert_eq!(c.cwd, "/mnt/data/sub");
    assert!(!c.rootfs.join("mnt").exists());

    let at = |dir: &str| RunOptions {
        workdir: Some(dir.to_string()),
        ..RunOptions::default()
    };
    let c = fx.prepare(&at("/ro/inner")).unwrap();
    assert!(c.rootfs.join("ro/inner").is_dir());
    assert_eq!(mode_of(&c.rootfs.join("ro")), 0o555);

    let c = fx.prepare(&at("/abs/x")).unwrap();
    assert_eq!(c.cwd, "/abs/x");

    let err = fx.prepare(&at("/etc/hostname")).unwrap_err();
    assert!(is_config(&err), "{err}");
    assert!(entries(&fx.store.tmp_dir()).is_empty());
}

// 11
#[test]
fn config_reloads_from_stored_manifest() {
    let fx = Fixture::build(
        json!({"config": {"Entrypoint": ["/init"], "Cmd": ["-v"], "Env": ["A=1"], "WorkingDir": "/srv"}}),
        default_tree,
    );
    let reopened = Store::open(fx.store.root()).unwrap();
    let config = load_image_config(&reopened, &fx.image.manifest_digest).unwrap();
    assert_eq!(
        config,
        ImageConfig {
            entrypoint: strings(&["/init"]),
            cmd: strings(&["-v"]),
            env: strings(&["A=1"]),
            working_dir: "/srv".to_string(),
        }
    );

    let missing = Digest::hash_bytes(b"absent config");
    let manifest = json!({"config": {"digest": missing.as_str()}, "layers": []});
    let manifest = put(&reopened, manifest.to_string().as_bytes());
    assert!(matches!(
        load_image_config(&reopened, &manifest),
        Err(Error::Store(_))
    ));

    let no_digest = put(&reopened, br#"{"layers": []}"#);
    assert!(is_config(
        &load_image_config(&reopened, &no_digest).unwrap_err()
    ));
}

// 12
#[test]
fn termux_dns_wins() {
    let mut fx = Fixture::new();
    let path = fx.base.join("termux-resolv.conf");
    fs::write(
        &path,
        "# comment\nnameserver 192.0.2.1\nnameserver bogus\nsearch example.test\nlookup file\n",
    )
    .unwrap();
    fx.host.termux_resolv_conf = Some(path);
    fx.host.android_dns = strings(&["192.0.2.9"]);
    assert_eq!(
        fx.resolv(&RunOptions::default()),
        "nameserver 192.0.2.1\nsearch example.test\n"
    );
}

// 13
#[test]
fn android_dns_is_second() {
    let mut fx = Fixture::new();
    fx.host.android_dns = strings(&["192.0.2.2", ""]);
    assert_eq!(fx.resolv(&RunOptions::default()), "nameserver 192.0.2.2\n");

    fx.host.termux_resolv_conf = Some(fx.base.join("missing"));
    fx.host.android_dns = strings(&[
        "192.0.2.2",
        "192.0.2.2",
        "2001:db8::1",
        "192.0.2.3",
        "192.0.2.4",
    ]);
    assert_eq!(
        fx.resolv(&RunOptions::default()),
        "nameserver 192.0.2.2\nnameserver 2001:db8::1\nnameserver 192.0.2.3\n"
    );
}

// 14
#[test]
fn fallback_dns_and_overrides() {
    let mut fx = Fixture::new();
    assert_eq!(
        fx.resolv(&RunOptions::default()),
        "nameserver 1.1.1.1\nnameserver 8.8.8.8\n"
    );

    fx.host.fallback_dns_env = Some("9.9.9.9, 2620:fe::fe".to_string());
    assert_eq!(
        fx.resolv(&RunOptions::default()),
        "nameserver 9.9.9.9\nnameserver 2620:fe::fe\n"
    );

    let options = RunOptions {
        fallback_dns: Some(strings(&["192.0.2.53"])),
        ..RunOptions::default()
    };
    assert_eq!(fx.resolv(&options), "nameserver 192.0.2.53\n");

    let bad = RunOptions {
        fallback_dns: Some(strings(&["dns.example"])),
        ..RunOptions::default()
    };
    assert!(is_config(&fx.prepare(&bad).unwrap_err()));
    let none = RunOptions {
        fallback_dns: Some(Vec::new()),
        ..RunOptions::default()
    };
    assert!(is_config(&fx.prepare(&none).unwrap_err()));

    fx.host.fallback_dns_env = Some(String::new());
    assert!(is_config(&fx.prepare(&RunOptions::default()).unwrap_err()));

    // The override only replaces the fallback.
    fx.host.android_dns = strings(&["192.0.2.2"]);
    assert_eq!(fx.resolv(&options), "nameserver 192.0.2.2\n");
}

// 15
#[test]
fn hosts_file_is_written() {
    let fx = Fixture::new();
    let c = fx.ok();
    assert_eq!(
        fs::read_to_string(c.rootfs.join("etc/hosts")).unwrap(),
        "127.0.0.1 localhost\n::1 localhost ip6-localhost ip6-loopback\n"
    );
}

// 16
#[test]
fn symlinked_resolv_conf_is_replaced() {
    let fx = Fixture::new();
    let outside = fx.base.join("outside");
    fs::write(&outside, b"outside\n").unwrap();
    let link = fx.image.rootfs.join("etc/resolv.conf");
    fs::remove_file(&link).unwrap();
    symlink(&outside, &link).unwrap();

    let c = fx.ok();
    let copied = c.rootfs.join("etc/resolv.conf");
    assert!(fs::symlink_metadata(&copied).unwrap().is_file());
    assert_eq!(mode_of(&copied), 0o644);
    assert_eq!(fs::read(&outside).unwrap(), b"outside\n");
    assert_eq!(fs::read_link(&link).unwrap(), outside);
}

// 17
#[test]
fn escaping_etc_fails_containment() {
    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        add_dir(b, "bin", 0o555);
    });
    let outside = fx.base.join("outside-etc");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, fx.image.rootfs.join("etc")).unwrap();

    let err = fx.prepare(&RunOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Containment { .. }), "{err}");
    assert!(entries(&outside).is_empty());
    fx.assert_nothing_left();

    fs::remove_file(fx.image.rootfs.join("etc")).unwrap();
    fs::write(fx.image.rootfs.join("etc"), b"file").unwrap();
    let err = fx.prepare(&RunOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Containment { .. }), "{err}");
    fx.assert_nothing_left();
}

// 18
#[test]
fn missing_and_read_only_etc() {
    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        add_dir(b, "bin", 0o755);
    });
    let c = fx.ok();
    assert_eq!(mode_of(&c.rootfs.join("etc")), 0o755);
    assert!(c.rootfs.join("etc/resolv.conf").is_file());
    assert!(read_sidecar(&c.meta_db)
        .unwrap()
        .contains(&inode("etc", 0o755)));

    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        add_dir(b, "etc", 0o555);
        add_file(b, "etc/hosts", b"old\n", 0o644);
    });
    let c = fx.ok();
    assert!(c.rootfs.join("etc/resolv.conf").is_file());
    assert!(fs::read_to_string(c.rootfs.join("etc/hosts"))
        .unwrap()
        .starts_with("127.0.0.1"));
    assert_eq!(mode_of(&c.rootfs.join("etc")), 0o555);
    assert_eq!(mode_of(&fx.image.rootfs.join("etc")), 0o555);
}

// 19
#[test]
fn image_tree_is_unchanged() {
    let fx = Fixture::new();
    let before = snapshot(&fx.image.rootfs);
    let meta_before = fs::read(&fx.image.meta_db).unwrap();
    let c = fx.ok();
    assert_eq!(snapshot(&fx.image.rootfs), before);
    assert_eq!(fs::read(&fx.image.meta_db).unwrap(), meta_before);

    let dir = fx.store.container_dir(&c.id);
    assert!(dir.is_absolute());
    assert_eq!(c.dir, dir);
    assert_eq!(c.rootfs, dir.join("rootfs"));
    assert_eq!(c.meta_db, dir.join("meta"));
    assert_eq!(c.manifest_digest, fx.image.manifest_digest);
    assert!(entries(&fx.store.tmp_dir()).is_empty());
}

fn overwrite(path: &Path) {
    let mut file = OpenOptions::new().write(true).open(path).unwrap();
    file.write_all(b"X").unwrap();
}

// 20
#[test]
fn copies_are_independent() {
    let fx = Fixture::new();
    let a = fx.ok();
    let b = fx.ok();
    assert_ne!(a.dir, b.dir);
    let image_meta = fs::read(&fx.image.meta_db).unwrap();
    let b_meta = fs::read(&b.meta_db).unwrap();

    overwrite(&a.rootfs.join("etc/hostname"));
    overwrite(&a.meta_db);

    assert_eq!(
        fs::read(fx.image.rootfs.join("etc/hostname")).unwrap(),
        b"graft\n"
    );
    assert_eq!(fs::read(b.rootfs.join("etc/hostname")).unwrap(), b"graft\n");
    assert_eq!(fs::read(&fx.image.meta_db).unwrap(), image_meta);
    assert_eq!(fs::read(&b.meta_db).unwrap(), b_meta);
}

// 21
#[test]
fn copy_preserves_modes_symlinks_and_hard_links() {
    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        default_tree(b);
        add_dir(b, "bin", 0o750);
        add_file(b, "bin/tool", b"tool", 0o4750);
        add_link(b, EntryType::Link, "root/tool-link", "bin/tool");
        add_link(b, EntryType::Symlink, "bin/sh", "/bin/tool");
        add_link(b, EntryType::Symlink, "dangling", "nowhere");
    });
    let c = fx.ok();
    let tool = fs::symlink_metadata(c.rootfs.join("bin/tool")).unwrap();
    let link = fs::symlink_metadata(c.rootfs.join("root/tool-link")).unwrap();
    let source = fs::symlink_metadata(fx.image.rootfs.join("bin/tool")).unwrap();
    assert_eq!(fs::read(c.rootfs.join("bin/tool")).unwrap(), b"tool");
    assert_eq!(fs::read(c.rootfs.join("root/tool-link")).unwrap(), b"tool");
    let probe = fx.base.join("link-probe");
    fs::write(&probe, b"probe").unwrap();
    if fs::hard_link(&probe, fx.base.join("link-probe-copy")).is_ok() {
        assert_eq!(tool.ino(), link.ino());
    }
    assert_ne!(tool.ino(), source.ino());
    assert_eq!(tool.mode(), source.mode());
    assert_eq!(link.mode(), source.mode());
    assert_eq!(mode_of(&c.rootfs.join("bin")), 0o750);
    assert_eq!(mode_of(&c.rootfs.join("root")), 0o700);
    assert_eq!(
        fs::read_link(c.rootfs.join("bin/sh")).unwrap(),
        Path::new("/bin/tool")
    );
    assert_eq!(
        fs::read_link(c.rootfs.join("dangling")).unwrap(),
        Path::new("nowhere")
    );
}

fn inode(path: &str, mode: u32) -> SidecarRecord {
    SidecarRecord::Inode {
        path: path.to_string(),
        uid: 0,
        gid: 0,
        mode,
    }
}

// 22
#[test]
fn sidecar_records_are_updated() {
    let fx = Fixture::new();
    let c = fx.ok();
    assert_eq!(fs::read(&c.meta_db).unwrap()[0], 1);
    let records = read_sidecar(&c.meta_db).unwrap();
    assert!(records.contains(&SidecarRecord::Inode {
        path: "etc/hostname".to_string(),
        uid: 1000,
        gid: 1000,
        mode: 0o644,
    }));
    for name in ["etc/resolv.conf", "etc/hosts"] {
        let matching: Vec<_> = records
            .iter()
            .filter(|r| matches!(r, SidecarRecord::Inode { path, .. } if path == name))
            .cloned()
            .collect();
        assert_eq!(matching, vec![inode(name, 0o644)]);
    }

    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        add_dir(b, "conf", 0o755);
        add_link(b, EntryType::Symlink, "etc", "conf");
    });
    let c = fx.ok();
    assert!(c.rootfs.join("conf/resolv.conf").is_file());
    let records = read_sidecar(&c.meta_db).unwrap();
    assert!(records.contains(&inode("conf/resolv.conf", 0o644)));
    assert!(records.contains(&inode("conf/hosts", 0o644)));
}

// 23
#[test]
fn default_binds_in_order() {
    let fx = Fixture::new();
    let c = fx.ok();
    assert_eq!(
        guests(&c),
        [
            "/dev/null",
            "/dev/zero",
            "/dev/urandom",
            "/dev/random",
            "/proc",
            "/sys"
        ]
    );
    assert_eq!(c.binds[0].host, fx.host.device_root.join("dev/null"));

    fs::remove_file(fx.host.device_root.join("dev/random")).unwrap();
    let c = fx.ok();
    assert_eq!(
        guests(&c),
        ["/dev/null", "/dev/zero", "/dev/urandom", "/proc", "/sys"]
    );
    assert!(!guests(&c).contains(&"/dev"));
}

// 24
#[test]
fn stdio_pts_is_bound_once() {
    let mut fx = Fixture::new();
    fx.host.stdio_ttys = ["/dev/pts/3", "/dev/pts/3", "pipe:[1]"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let c = fx.ok();
    assert_eq!(
        guests(&c),
        [
            "/dev/null",
            "/dev/zero",
            "/dev/urandom",
            "/dev/random",
            "/dev/pts/3",
            "/proc",
            "/sys"
        ]
    );
    assert_eq!(c.binds[4].host, Path::new("/dev/pts/3"));
}

// 25
#[test]
fn user_binds_append_and_replace() {
    let fx = Fixture::new();
    let host = fx.base.display().to_string();
    let options = RunOptions {
        binds: vec![
            parse_bind(&format!("{host}:/data/")).unwrap(),
            parse_bind(&format!("{host}:/proc")).unwrap(),
        ],
        ..RunOptions::default()
    };
    let c = fx.prepare(&options).unwrap();
    assert_eq!(c.binds.len(), 7);
    assert_eq!(c.binds[6].guest, "/data");
    assert_eq!(c.binds[4].guest, "/proc");
    assert_eq!(c.binds[4].host, fx.base);
    assert!(!c.rootfs.join("data").exists());

    for spec in [
        format!("{host}/missing:/data"),
        format!("{host}:data"),
        format!("{host}:/"),
    ] {
        let options = RunOptions {
            binds: vec![parse_bind(&spec).unwrap()],
            ..RunOptions::default()
        };
        assert!(is_config(&fx.prepare(&options).unwrap_err()), "{spec}");
    }
    for spec in ["host:guest:ro", "host", ":/x", "host:"] {
        assert!(is_config(&parse_bind(spec).unwrap_err()), "{spec}");
    }
}

// 26
#[test]
fn fake_root_and_meta_db() {
    let fx = Fixture::new();
    let c = fx.ok();
    assert!(c.fake_root);
    assert_eq!(c.meta_db, c.dir.join("meta"));

    let options = RunOptions {
        fake_root: false,
        ..RunOptions::default()
    };
    let c = fx.prepare(&options).unwrap();
    assert!(!c.fake_root);
    assert_eq!(c.meta_db, c.dir.join("meta"));
}

// 27
#[test]
fn remove_container_only_removes_that_container() {
    let fx = Fixture::build(json!({"config": {"Cmd": ["sh"]}}), |b| {
        default_tree(b);
        add_dir(b, "locked", 0o500);
        add_file(b, "locked/file", b"x", 0o400);
    });
    let outside = fx.base.join("keep");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), b"keep").unwrap();
    chmod(&outside, 0o500);
    symlink(&outside, fx.image.rootfs.join("out")).unwrap();
    let before = snapshot(&fx.image.rootfs);

    let c = fx.ok();
    let mut wrong = c.clone();
    wrong.dir = fx.store.image_dir(&fx.image.manifest_digest);
    assert!(matches!(
        remove_container(&fx.store, &wrong),
        Err(Error::Container { .. })
    ));
    wrong.dir = fx.store.containers_dir().join("..");
    assert!(matches!(
        remove_container(&fx.store, &wrong),
        Err(Error::Container { .. })
    ));

    remove_container(&fx.store, &c).unwrap();
    assert!(!c.dir.exists());
    assert_eq!(snapshot(&fx.image.rootfs), before);
    assert_eq!(mode_of(&outside), 0o500);
    assert_eq!(fs::read(outside.join("file")).unwrap(), b"keep");
}

#[test]
fn remove_container_id_accepts_only_one_component() {
    use oci_core::remove_container_id;
    let fx = Fixture::new();
    let c = fx.ok();
    let other = fx.ok();
    let outside = fx.store.root().join("keep");
    fs::create_dir(&outside).unwrap();

    let absolute = outside.to_str().unwrap();
    let nested = format!("{}/rootfs", c.id);
    let trailing = format!("{}/", c.id);
    for bad in ["", ".", "..", "../keep", absolute, &nested, &trailing] {
        assert!(
            matches!(
                remove_container_id(&fx.store, bad),
                Err(Error::Container { .. })
            ),
            "{bad:?} was accepted"
        );
    }
    symlink(&outside, fx.store.container_dir("link")).unwrap();
    assert!(remove_container_id(&fx.store, "link").is_err());
    assert!(remove_container_id(&fx.store, "missing").is_err());

    remove_container_id(&fx.store, &c.id).unwrap();
    assert!(!c.dir.exists());
    assert!(other.dir.is_dir());
    assert!(outside.is_dir());
}

#[test]
fn bad_image_inputs_fail_before_staging() {
    let fx = Fixture::new();
    let mut missing = fx.image.clone();
    missing.rootfs = fx.base.join("nope");
    let err = prepare_container(&fx.store, &missing, &RunOptions::default(), &fx.host);
    assert!(matches!(err, Err(Error::Container { .. })));

    fs::write(&fx.image.meta_db, [9u8]).unwrap();
    assert!(matches!(
        fx.prepare(&RunOptions::default()),
        Err(Error::Extract { .. })
    ));
    fx.assert_nothing_left();
}

#[test]
fn unreadable_source_names_the_guest_path() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let fx = Fixture::new();
    chmod(&fx.image.rootfs.join("etc/hostname"), 0o000);
    let err = fx.prepare(&RunOptions::default()).unwrap_err();
    assert!(matches!(err, Error::Container { .. }), "{err}");
    assert!(err.to_string().contains("/etc/hostname"), "{err}");
    fx.assert_nothing_left();
}

// 29
#[test]
fn oci_core_has_no_runtime_dependency() {
    let manifest = include_str!("../Cargo.toml");
    for name in ["runtime-api", "backend-proot", "backend-ptrace"] {
        assert!(!manifest.contains(name));
    }
    let runtime = include_str!("../../runtime-api/Cargo.toml");
    assert!(!runtime.contains("oci-core"));
}
