//! Fixtures shared by the in-process and binary tests of `graft run`.

#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use flate2::write::GzEncoder;
use flate2::Compression;
use oci_core::Digest;

static IDS: AtomicU32 = AtomicU32::new(0);

/// Serializes writing and running fake scripts so no fork inherits a write handle.
static SCRIPT_LOCK: Mutex<()> = Mutex::new(());

pub fn script_lock() -> MutexGuard<'static, ()> {
    SCRIPT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Fixture {
    pub base: PathBuf,
}

impl Fixture {
    pub fn new() -> Self {
        let base = std::path::absolute(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "graft-cli-test-{}-{}",
                std::process::id(),
                IDS.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir(&base).unwrap();
        fs::create_dir_all(base.join("prefix/bin")).unwrap();
        Self { base }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.base.join(name)
    }

    pub fn store(&self) -> PathBuf {
        self.path("store")
    }

    pub fn prefix(&self) -> PathBuf {
        self.path("prefix")
    }

    /// Install a fake `proot` at `$PREFIX/bin/proot` that records its
    /// arguments and exits with `code`.
    pub fn fake_proot(&self, code: u8) -> PathBuf {
        let script = self.prefix().join("bin/proot");
        let body = format!(
            "#!{}\nprintf '%s\\n' \"$@\" > {}\nexit {code}\n",
            tool("sh").display(),
            quote(&self.path("args"))
        );
        fs::write(&script, body).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// Install a fake `proot` that also records its own environment.
    ///
    /// The script uses only shell builtins because `proot` starts without
    /// Termux's `LD_PRELOAD`.
    pub fn fake_proot_with_env(&self) -> PathBuf {
        let script = self.prefix().join("bin/proot");
        let body = format!(
            "#!{}\nprintf '%s\\n' \"$@\" > {}\nexport -p > {}\nexit 0\n",
            tool("sh").display(),
            quote(&self.path("args")),
            quote(&self.path("env"))
        );
        fs::write(&script, body).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// Install a fake `proot` that records its arguments and then runs `body`,
    /// which should use only shell builtins.
    pub fn fake_proot_body(&self, body: &str) -> PathBuf {
        let script = self.prefix().join("bin/proot");
        let script_text = format!(
            "#!{}\nprintf '%s\\n' \"$@\" > {}\n{body}\n",
            tool("sh").display(),
            quote(&self.path("args"))
        );
        fs::write(&script, script_text).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    pub fn recorded(&self) -> Vec<String> {
        fs::read_to_string(self.path("args"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub fn was_run(&self) -> bool {
        self.path("args").exists()
    }

    pub fn forget(&self) {
        let _ = fs::remove_file(self.path("args"));
    }

    pub fn containers(&self) -> usize {
        entries(&self.store().join("containers"))
    }

    pub fn images(&self) -> usize {
        entries(&self.store().join("images/sha256"))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir).map_or(0, |entries| entries.count())
}

/// Find a tool on the test process `PATH`, keeping its original name.
pub fn tool(name: &str) -> PathBuf {
    let path = std::env::var_os("PATH").expect("PATH is set");
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| panic!("{name} not found on PATH"))
}

/// Quote a path for use inside a shell script.
pub fn quote(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', r"'\''"))
}

/// Set by `termux-exec` when it starts programs through Android's system linker.
const LINKER_EXE: &str = "TERMUX_EXEC__PROC_SELF_EXE";
const SYSTEM_LINKER: &str = if cfg!(target_pointer_width = "64") {
    "/system/bin/linker64"
} else {
    "/system/bin/linker"
};

/// Shell command that starts `program` from a fake `proot`, which has no
/// `LD_PRELOAD`. In system-linker mode the child goes through the system
/// linker and names itself in `LINKER_EXE`, so `/proc/<pid>/exe` tells it apart.
pub fn launch(program: &Path) -> String {
    let path = quote(program);
    if std::env::var_os(LINKER_EXE).is_some() {
        format!("{LINKER_EXE}={path} {SYSTEM_LINKER} {path}")
    } else {
        path
    }
}

/// A private copy of `sleep`, so a fake guest's executable differs from the
/// fake `proot`'s even when `sh` and `sleep` are one multi-call binary.
pub fn own_sleep(f: &Fixture) -> PathBuf {
    let copy = f.path("sleep");
    if !copy.exists() {
        fs::copy(tool("sleep"), &copy).unwrap();
    }
    copy
}

pub fn fifo(path: &Path) {
    let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    // SAFETY: `c_path` is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
}

/// A one-layer `linux/arm64` image.
#[derive(Clone)]
pub struct Image {
    pub manifest: Vec<u8>,
    pub config: Vec<u8>,
    pub layer: Vec<u8>,
}

impl Image {
    /// An image with an executable `usr/bin/env` and `config.Cmd`.
    pub fn new() -> Self {
        Self::build("usr/bin/env", r#"{"Cmd":["sh","-c","true"]}"#)
    }

    /// An image whose layer holds only `file` and whose `config` is `config`.
    pub fn build(file: &str, config: &str) -> Self {
        let mut tar = tar::Builder::new(Vec::new());
        let data = b"fixture";
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, file, &data[..]).unwrap();
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&tar.into_inner().unwrap()).unwrap();
        let layer = gzip.finish().unwrap();

        let config =
            format!(r#"{{"os":"linux","architecture":"arm64","config":{config}}}"#).into_bytes();
        let manifest = format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{}","size":{}}}]}}"#,
            Digest::hash_bytes(&config),
            config.len(),
            Digest::hash_bytes(&layer),
            layer.len()
        )
        .into_bytes();
        Self {
            manifest,
            config,
            layer,
        }
    }

    pub fn digest(&self) -> Digest {
        Digest::hash_bytes(&self.manifest)
    }
}

/// A loopback registry that serves one image under any repository.
pub struct FakeRegistry {
    pub base_url: String,
    port: u16,
    image: Arc<Mutex<Option<Image>>>,
    requests: Arc<AtomicU32>,
    required: Arc<Mutex<Option<String>>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl FakeRegistry {
    pub fn start(image: Image) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let image = Arc::new(Mutex::new(Some(image)));
        let requests = Arc::new(AtomicU32::new(0));
        let required = Arc::new(Mutex::new(None));
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let image = image.clone();
            let requests = requests.clone();
            let required = required.clone();
            let shutdown = shutdown.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let current = image.lock().unwrap().clone();
                    let required: Option<String> = required.lock().unwrap().clone();
                    let _ = serve(stream, current.as_ref(), required.as_deref(), &requests);
                }
            })
        };
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            port,
            image,
            requests,
            required,
            shutdown,
            thread: Some(thread),
        }
    }

    /// Replace the served image. `None` answers every request with 404.
    pub fn serve(&self, image: Option<Image>) {
        *self.image.lock().unwrap() = image;
    }

    /// Require this `Authorization` value with a Basic challenge.
    pub fn require_basic(&self, authorization: &str) {
        *self.required.lock().unwrap() = Some(authorization.to_string());
    }

    pub fn requests(&self) -> u32 {
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for FakeRegistry {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn serve(
    mut stream: TcpStream,
    image: Option<&Image>,
    required: Option<&str>,
    requests: &AtomicU32,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    requests.fetch_add(1, Ordering::SeqCst);
    let request = String::from_utf8_lossy(&buf);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    if let Some(required) = required {
        let given = request.split("\r\n").find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("authorization")
                .then(|| value.trim())
        });
        if given != Some(required) {
            stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"fake\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return stream.flush();
        }
    }

    let found = image.and_then(|image| {
        if path.contains("/manifests/") {
            return Some((
                "application/vnd.oci.image.manifest.v1+json",
                &image.manifest,
            ));
        }
        let (_, digest) = path.rsplit_once("/blobs/")?;
        [&image.config, &image.layer]
            .into_iter()
            .find(|blob| Digest::hash_bytes(blob).as_str() == digest)
            .map(|blob| ("application/octet-stream", blob))
    });
    let (status, content_type, body): (&str, &str, &[u8]) = match found {
        Some((content_type, body)) => ("200 OK", content_type, body),
        None => ("404 Not Found", "text/plain", b"missing"),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}
