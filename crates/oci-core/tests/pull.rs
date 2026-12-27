use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use oci_core::{Digest, Error, PullOptions};

static TEST_IDS: AtomicU64 = AtomicU64::new(0);

struct ImageGraph {
    index: Vec<u8>,
    manifests: HashMap<String, Vec<u8>>,
    blobs: HashMap<String, Vec<u8>>,
    layer_digest: Digest,
}

struct FakeRegistry {
    base_url: String,
    blob_gets: Arc<Mutex<HashMap<String, u32>>>,
    authorized_gets: Arc<AtomicU64>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    port: u16,
    thread: Option<thread::JoinHandle<()>>,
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

struct ServerConfig {
    graph: ImageGraph,
    require_auth: bool,
    redirect_blobs: bool,
    fail_blob_gets: bool,
    blob_override: Option<(String, Vec<u8>)>,
}

impl FakeRegistry {
    fn start(config: ServerConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(false).unwrap();
        let addr = listener.local_addr().unwrap();
        let blob_gets = Arc::new(Mutex::new(HashMap::new()));
        let authorized_gets = Arc::new(AtomicU64::new(0));
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let blob_gets_thread = blob_gets.clone();
        let authorized_thread = authorized_gets.clone();
        let shutdown_thread = shutdown.clone();
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if shutdown_thread.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                if shutdown_thread.load(Ordering::SeqCst) {
                    break;
                }
                let _ = handle_client(
                    stream,
                    &config,
                    &blob_gets_thread,
                    &authorized_thread,
                    addr.port(),
                );
            }
        });
        thread::sleep(Duration::from_millis(20));
        Self {
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            blob_gets,
            authorized_gets,
            shutdown,
            port: addr.port(),
            thread: Some(handle),
        }
    }

    fn blob_get_count(&self, digest: &Digest) -> u32 {
        *self
            .blob_gets
            .lock()
            .unwrap()
            .get(&digest.as_str())
            .unwrap_or(&0)
    }
}

fn handle_client(
    mut stream: TcpStream,
    config: &ServerConfig,
    blob_gets: &Mutex<HashMap<String, u32>>,
    authorized_gets: &AtomicU64,
    port: u16,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let req = String::from_utf8_lossy(&buf);
    let mut lines = req.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if path.starts_with("/token") {
        return write_response(
            &mut stream,
            200,
            &[("Content-Type", "application/json")],
            br#"{"token":"test-token"}"#,
        );
    }

    if path.starts_with("/cdn/") {
        let digest = path.trim_start_matches("/cdn/");
        if let Some(body) = blob_body(config, digest) {
            return write_response(
                &mut stream,
                200,
                &[("Content-Type", "application/octet-stream")],
                &body,
            );
        }
        return write_response(&mut stream, 404, &[], b"missing");
    }

    let has_auth = headers
        .get("authorization")
        .map(|v| v == "Bearer test-token")
        .unwrap_or(false);
    if config.require_auth && !has_auth {
        let challenge = format!(
            "Bearer realm=\"http://127.0.0.1:{port}/token\",service=\"fake\",scope=\"repository:test/app:pull\""
        );
        return write_response(
            &mut stream,
            401,
            &[("WWW-Authenticate", &challenge)],
            b"auth required",
        );
    }
    if has_auth {
        authorized_gets.fetch_add(1, Ordering::SeqCst);
    }

    if let Some(reference) = path.strip_prefix("/v2/test/app/manifests/") {
        if reference == "latest" {
            return write_response(
                &mut stream,
                200,
                &[("Content-Type", "application/vnd.oci.image.index.v1+json")],
                &config.graph.index,
            );
        }
        if let Some(body) = config.graph.manifests.get(reference) {
            return write_response(
                &mut stream,
                200,
                &[("Content-Type", "application/vnd.oci.image.manifest.v1+json")],
                body,
            );
        }
        return write_response(&mut stream, 404, &[], b"missing manifest");
    }

    if let Some(digest) = path.strip_prefix("/v2/test/app/blobs/") {
        *blob_gets
            .lock()
            .unwrap()
            .entry(digest.to_string())
            .or_insert(0) += 1;
        if config.fail_blob_gets {
            return write_response(&mut stream, 500, &[], b"should have reused store");
        }
        if config.redirect_blobs {
            let location = format!("http://127.0.0.1:{port}/cdn/{digest}");
            return write_response(&mut stream, 307, &[("Location", &location)], b"");
        }
        if let Some(body) = blob_body(config, digest) {
            return write_response(
                &mut stream,
                200,
                &[("Content-Type", "application/octet-stream")],
                &body,
            );
        }
        return write_response(&mut stream, 404, &[], b"missing blob");
    }

    write_response(&mut stream, 404, &[], b"not found")
}

fn blob_body(config: &ServerConfig, digest: &str) -> Option<Vec<u8>> {
    if let Some((override_digest, body)) = &config.blob_override {
        if override_digest == digest {
            return Some(body.clone());
        }
    }
    config.graph.blobs.get(digest).cloned()
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        307 => "Temporary Redirect",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn sample_graph(layer_media_type: &str, variant: Option<&str>, include_arm64: bool) -> ImageGraph {
    let layer_bytes = b"layer-bytes-v1".to_vec();
    let layer_digest = Digest::hash_bytes(&layer_bytes);
    let config_json = br#"{"os":"linux","architecture":"arm64"}"#.to_vec();
    let config_digest = Digest::hash_bytes(&config_json);
    let manifest = format!(
        r#"{{
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {{
                "mediaType": "application/vnd.oci.image.config.v1+json",
                "digest": "{}",
                "size": {}
            }},
            "layers": [{{
                "mediaType": "{}",
                "digest": "{}",
                "size": {}
            }}]
        }}"#,
        config_digest,
        config_json.len(),
        layer_media_type,
        layer_digest,
        layer_bytes.len()
    )
    .into_bytes();
    let manifest_digest = Digest::hash_bytes(&manifest);

    let amd64_manifest = br#"{"schemaVersion":2,"config":{"digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":1},"layers":[]}"#.to_vec();
    let amd64_digest = Digest::hash_bytes(&amd64_manifest);

    let mut manifests_json = Vec::new();
    manifests_json.push(format!(
        r#"{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{}","size":{},"platform":{{"os":"linux","architecture":"amd64"}}}}"#,
        amd64_digest,
        amd64_manifest.len()
    ));
    if include_arm64 {
        let variant_field = match variant {
            Some(v) => format!(r#","variant":"{v}""#),
            None => String::new(),
        };
        manifests_json.push(format!(
            r#"{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{}","size":{},"platform":{{"os":"linux","architecture":"arm64"{variant_field}}}}}"#,
            manifest_digest,
            manifest.len()
        ));
        manifests_json.push(format!(
            r#"{{"mediaType":"application/vnd.oci.image.manifest.v1+json","digest":"{}","size":1,"platform":{{"os":"linux","architecture":"arm","variant":"v7"}}}}"#,
            "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        ));
    }
    let index = format!(
        r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[{}]}}"#,
        manifests_json.join(",")
    )
    .into_bytes();

    let mut manifests = HashMap::new();
    manifests.insert(manifest_digest.as_str(), manifest);
    manifests.insert(amd64_digest.as_str(), amd64_manifest);

    let mut blobs = HashMap::new();
    blobs.insert(config_digest.as_str(), config_json);
    blobs.insert(layer_digest.as_str(), layer_bytes);

    ImageGraph {
        index,
        manifests,
        blobs,
        layer_digest,
    }
}

fn temp_store() -> PathBuf {
    let id = TEST_IDS.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("graft-pull-{}-{}", std::process::id(), id));
    let _ = std::fs::remove_dir_all(&path);
    path
}

fn pull(server: &FakeRegistry, store: &PathBuf) -> Result<oci_core::PullResult, Error> {
    oci_core::pull(
        "example.com/test/app:latest",
        &PullOptions {
            store_root: store.clone(),
            registry_base_url: Some(server.base_url.clone()),
            credentials: None,
        },
    )
}

#[test]
fn bearer_challenge_then_pull() {
    let graph = sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        true,
    );
    let layer = graph.layer_digest.clone();
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    let result = pull(&server, &store).expect("pull");
    assert!(server.authorized_gets.load(Ordering::SeqCst) > 0);
    assert!(store
        .join("blobs/sha256")
        .join(result.manifest_digest.hex())
        .is_file());
    assert!(store
        .join("blobs/sha256")
        .join(result.config_digest.hex())
        .is_file());
    assert!(store.join("blobs/sha256").join(layer.hex()).is_file());
    let tmp = store.join("tmp");
    if tmp.exists() {
        assert!(std::fs::read_dir(tmp).unwrap().next().is_none());
    }
}

#[test]
fn selects_arm64_v8_only() {
    let graph = sample_graph(
        "application/vnd.docker.image.rootfs.diff.tar.gzip",
        Some("v8"),
        true,
    );
    let layer = graph.layer_digest.clone();
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    let result = pull(&server, &store).expect("pull");
    assert_eq!(result.layers.len(), 1);
    assert_eq!(result.layers[0].digest, layer);
    assert_eq!(
        result.layers[0].media_type,
        "application/vnd.docker.image.rootfs.diff.tar.gzip"
    );
}

#[test]
fn accepts_empty_arm64_variant() {
    let graph = sample_graph("application/vnd.oci.image.layer.v1.tar+zstd", None, true);
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: false,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    pull(&server, &store).expect("empty variant");
}

#[test]
fn rejects_index_without_arm64() {
    let graph = sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        false,
    );
    let layer = graph.layer_digest.clone();
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    let err = pull(&server, &store).unwrap_err();
    assert!(matches!(err, Error::Platform { .. }));
    assert!(!store.join("blobs/sha256").join(layer.hex()).exists());
}

#[test]
fn digest_mismatch_does_not_publish_blob() {
    let graph = sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        true,
    );
    let layer = graph.layer_digest.clone();
    let mut wrong = b"layer-bytes-v1".to_vec();
    wrong[0] ^= 0xff;
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: Some((layer.as_str(), wrong)),
    });
    let store = temp_store();
    let err = pull(&server, &store).unwrap_err();
    assert!(matches!(err, Error::DigestMismatch { .. }));
    assert!(!store.join("blobs/sha256").join(layer.hex()).exists());
}

#[test]
fn rejects_unknown_and_uncompressed_layers() {
    for media in [
        "application/vnd.oci.image.layer.v1.tar",
        "application/vnd.docker.image.rootfs.diff.tar",
        "application/vnd.oci.image.layer.v1.tar+xz",
    ] {
        let graph = sample_graph(media, Some("v8"), true);
        let server = FakeRegistry::start(ServerConfig {
            graph,
            require_auth: false,
            redirect_blobs: false,
            fail_blob_gets: false,
            blob_override: None,
        });
        let store = temp_store();
        let err = pull(&server, &store).unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedCompression { .. }),
            "media {media}: {err:?}"
        );
    }
}

#[test]
fn follows_blob_redirect() {
    let graph = sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        true,
    );
    let layer = graph.layer_digest.clone();
    let server = FakeRegistry::start(ServerConfig {
        graph,
        require_auth: true,
        redirect_blobs: true,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    pull(&server, &store).expect("redirect pull");
    assert!(store.join("blobs/sha256").join(layer.hex()).is_file());
}

#[test]
fn second_pull_skips_existing_blobs() {
    let graph = sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        true,
    );
    let layer = graph.layer_digest.clone();
    let config_digest = Digest::hash_bytes(br#"{"os":"linux","architecture":"arm64"}"#);

    let server = FakeRegistry::start(ServerConfig {
        graph: sample_graph(
            "application/vnd.oci.image.layer.v1.tar+gzip",
            Some("v8"),
            true,
        ),
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    pull(&server, &store).expect("first pull");
    assert_eq!(server.blob_get_count(&layer), 1);
    assert_eq!(server.blob_get_count(&config_digest), 1);

    let server2 = FakeRegistry::start(ServerConfig {
        graph: sample_graph(
            "application/vnd.oci.image.layer.v1.tar+gzip",
            Some("v8"),
            true,
        ),
        require_auth: true,
        redirect_blobs: false,
        fail_blob_gets: true,
        blob_override: None,
    });
    pull(&server2, &store).expect("second pull reuses store");
    assert_eq!(server2.blob_get_count(&layer), 0);
}

#[test]
fn prefers_v8_over_empty_variant() {
    let layer_bytes = b"layer-bytes-v1".to_vec();
    let layer_digest = Digest::hash_bytes(&layer_bytes);
    let config_json = br#"{"os":"linux","architecture":"arm64"}"#.to_vec();
    let config_digest = Digest::hash_bytes(&config_json);

    let make_manifest = |marker: &str| {
        format!(
            r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{config_digest}","size":{}}},"layers":[{{"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip","digest":"{layer_digest}","size":{}}}],"annotations":{{"marker":"{marker}"}}}}"#,
            config_json.len(),
            layer_bytes.len()
        )
        .into_bytes()
    };
    let empty_manifest = make_manifest("empty");
    let v8_manifest = make_manifest("v8");
    let empty_digest = Digest::hash_bytes(&empty_manifest);
    let v8_digest = Digest::hash_bytes(&v8_manifest);
    let index = format!(
        r#"{{"schemaVersion":2,"mediaType":"application/vnd.oci.image.index.v1+json","manifests":[
            {{"digest":"{empty_digest}","size":{},"platform":{{"os":"linux","architecture":"arm64"}}}},
            {{"digest":"{v8_digest}","size":{},"platform":{{"os":"linux","architecture":"arm64","variant":"v8"}}}}
        ]}}"#,
        empty_manifest.len(),
        v8_manifest.len()
    )
    .into_bytes();

    let mut manifests = HashMap::new();
    manifests.insert(empty_digest.as_str(), empty_manifest);
    manifests.insert(v8_digest.as_str(), v8_manifest);
    let mut blobs = HashMap::new();
    blobs.insert(config_digest.as_str(), config_json);
    blobs.insert(layer_digest.as_str(), layer_bytes);

    let server = FakeRegistry::start(ServerConfig {
        graph: ImageGraph {
            index,
            manifests,
            blobs,
            layer_digest,
        },
        require_auth: false,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    });
    let store = temp_store();
    let result = pull(&server, &store).unwrap();
    assert_eq!(result.manifest_digest, v8_digest);
}

#[test]
fn default_store_honors_graft_store_env() {
    let path = temp_store();
    std::env::set_var("GRAFT_STORE", &path);
    let got = oci_core::default_store_root().unwrap();
    assert_eq!(got, path);
    std::env::remove_var("GRAFT_STORE");
}

const APP: &str = "example.com/test/app:latest";

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let root = std::path::absolute(temp_store()).unwrap();
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn options(&self, server: &FakeRegistry) -> PullOptions {
        PullOptions {
            store_root: self.0.clone(),
            registry_base_url: Some(server.base_url.clone()),
            credentials: None,
        }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plain_registry(graph: ImageGraph) -> FakeRegistry {
    FakeRegistry::start(ServerConfig {
        graph,
        require_auth: false,
        redirect_blobs: false,
        fail_blob_gets: false,
        blob_override: None,
    })
}

fn app_graph() -> ImageGraph {
    sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        Some("v8"),
        true,
    )
}

fn mapping_path(store: &oci_core::Store, key: &str) -> PathBuf {
    store
        .refs_dir()
        .join(Digest::hash_bytes(key.as_bytes()).hex())
}

#[test]
fn recorded_pull_is_found_again() {
    let server = plain_registry(app_graph());
    let root = TempRoot::new();
    let store = oci_core::Store::open(&root.0).unwrap();
    assert_eq!(store.refs_dir(), root.0.join("refs/sha256"));

    pull(&server, &root.0).unwrap();
    assert!(!store.refs_dir().exists());
    assert_eq!(oci_core::cached_image(&store, APP).unwrap(), None);

    let pulled = oci_core::pull_and_record(APP, &root.options(&server)).unwrap();
    let mapping = mapping_path(&store, "example.com\ntest/app\nlatest");
    assert_eq!(
        std::fs::read_to_string(&mapping).unwrap(),
        format!("{}\n", pulled.manifest_digest)
    );
    assert!(std::fs::read_dir(store.tmp_dir()).unwrap().next().is_none());
    for spelling in [APP, "example.com/test/app"] {
        assert_eq!(
            oci_core::cached_image(&store, spelling).unwrap(),
            Some(pulled.clone())
        );
    }
    assert_eq!(
        oci_core::cached_image(&store, "example.com/test/app:other").unwrap(),
        None
    );
    assert!(oci_core::cached_image(&store, "https://example.com/app").is_err());
}

#[test]
fn docker_hub_spellings_share_a_mapping() {
    let server = plain_registry(app_graph());
    let root = TempRoot::new();
    let pulled = pull(&server, &root.0).unwrap();
    let store = oci_core::Store::open(&root.0).unwrap();
    std::fs::create_dir_all(store.refs_dir()).unwrap();
    std::fs::write(
        mapping_path(&store, "registry-1.docker.io\nlibrary/alpine\nlatest"),
        format!("{}\n", pulled.manifest_digest),
    )
    .unwrap();
    for spelling in ["alpine", "alpine:latest", "docker.io/library/alpine:latest"] {
        assert_eq!(
            oci_core::cached_image(&store, spelling).unwrap(),
            Some(pulled.clone())
        );
    }
}

#[test]
fn incomplete_records_are_misses() {
    let server = plain_registry(app_graph());
    let root = TempRoot::new();
    let pulled = oci_core::pull_and_record(APP, &root.options(&server)).unwrap();
    let store = oci_core::Store::open(&root.0).unwrap();
    let mapping = mapping_path(&store, "example.com\ntest/app\nlatest");
    let cached = || oci_core::cached_image(&store, APP).unwrap();

    for content in [&b"not a digest\n"[..], b"", b"\xff\xfe"] {
        std::fs::write(&mapping, content).unwrap();
        assert_eq!(cached(), None);
    }
    std::fs::remove_file(&mapping).unwrap();
    assert_eq!(cached(), None);

    let empty = br#"{"config":{"digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"layers":[]}"#;
    let empty_digest = Digest::hash_bytes(empty);
    store.ingest_bytes(&empty_digest, empty).unwrap();
    for manifest in [&empty_digest, &pulled.config_digest] {
        std::fs::write(&mapping, format!("{manifest}\n")).unwrap();
        assert_eq!(cached(), None);
    }

    std::fs::write(&mapping, format!("{}\n", pulled.manifest_digest)).unwrap();
    for blob in [
        &pulled.manifest_digest,
        &pulled.config_digest,
        &pulled.layers[0].digest,
    ] {
        std::fs::remove_file(store.blob_path(blob)).unwrap();
        assert_eq!(cached(), None);
        oci_core::pull_and_record(APP, &root.options(&server)).unwrap();
        assert_eq!(cached(), Some(pulled.clone()));
    }
}

#[test]
fn failed_pull_keeps_the_earlier_mapping() {
    let server = plain_registry(app_graph());
    let root = TempRoot::new();
    let pulled = oci_core::pull_and_record(APP, &root.options(&server)).unwrap();
    let store = oci_core::Store::open(&root.0).unwrap();

    let broken = plain_registry(sample_graph(
        "application/vnd.oci.image.layer.v1.tar+gzip",
        None,
        false,
    ));
    assert!(oci_core::pull_and_record(APP, &root.options(&broken)).is_err());
    assert_eq!(
        oci_core::cached_image(&store, APP).unwrap(),
        Some(pulled.clone())
    );

    let mut graph = app_graph();
    let old = pulled.manifest_digest.as_str();
    let mut manifest = graph.manifests.remove(&old).unwrap();
    manifest.push(b'\n');
    let new = Digest::hash_bytes(&manifest);
    graph.manifests.insert(new.as_str(), manifest);
    graph.index = String::from_utf8(graph.index)
        .unwrap()
        .replace(&old, &new.as_str())
        .into_bytes();
    let updated = plain_registry(graph);
    let again = oci_core::pull_and_record(APP, &root.options(&updated)).unwrap();
    assert_eq!(again.manifest_digest, new);
    assert_eq!(oci_core::cached_image(&store, APP).unwrap(), Some(again));
}

const USER: &str = "alice";
const PASSWORD: &str = "s3cret-pass";
const BASIC: &str = "Basic YWxpY2U6czNjcmV0LXBhc3M=";
const BEARER: &str = "Bearer private-token";

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn reply(status: u16, body: &[u8]) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.to_vec(),
    }
}

impl Reply {
    fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// A loopback server that records each request path and `Authorization` header.
struct AuthServer {
    base_url: String,
    port: u16,
    seen: Arc<Mutex<Vec<(String, Option<String>)>>>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl AuthServer {
    fn start(handler: impl Fn(&str, Option<&str>, &str) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = {
            let seen = seen.clone();
            let shutdown = shutdown.clone();
            let base = base_url.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    if buf.is_empty() {
                        continue;
                    }
                    let request = String::from_utf8_lossy(&buf).into_owned();
                    let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                    let auth = request.split("\r\n").find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("authorization")
                            .then(|| value.trim().to_string())
                    });
                    seen.lock().unwrap().push((path.clone(), auth.clone()));
                    let answer = handler(&path, auth.as_deref(), &base);
                    let headers: Vec<(&str, &str)> = answer
                        .headers
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    let _ = write_response(&mut stream, answer.status, &headers, &answer.body);
                }
            })
        };
        Self {
            base_url,
            port,
            seen,
            shutdown,
            thread: Some(thread),
        }
    }

    fn seen(&self) -> Vec<(String, Option<String>)> {
        self.seen.lock().unwrap().clone()
    }

    fn options(&self, root: &TempRoot, password: Option<&str>) -> PullOptions {
        PullOptions {
            store_root: root.0.clone(),
            registry_base_url: Some(self.base_url.clone()),
            credentials: password.map(|password| {
                oci_core::RegistryCredentials::new("example.com", USER, password).unwrap()
            }),
        }
    }
}

impl Drop for AuthServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn content(graph: &ImageGraph, path: &str) -> Reply {
    if let Some(reference) = path.strip_prefix("/v2/test/app/manifests/") {
        if reference == "latest" {
            return reply(200, &graph.index)
                .with("Content-Type", "application/vnd.oci.image.index.v1+json");
        }
        if let Some(body) = graph.manifests.get(reference) {
            return reply(200, body)
                .with("Content-Type", "application/vnd.oci.image.manifest.v1+json");
        }
    }
    let digest = path.rsplit('/').next().unwrap_or("");
    match graph.blobs.get(digest) {
        Some(body) => reply(200, body),
        None => reply(404, b"missing"),
    }
}

fn bearer_challenge(realm: &str) -> Reply {
    reply(401, b"auth required").with(
        "WWW-Authenticate",
        format!("Bearer realm=\"{realm}\",service=\"fake\""),
    )
}

fn basic_challenge() -> Reply {
    reply(401, b"auth required").with("WWW-Authenticate", "Basic realm=\"fake\"")
}

fn token_reply(auth: Option<&str>, rejected: u16) -> Reply {
    if auth == Some(BASIC) {
        reply(200, br#"{"token":"private-token"}"#)
    } else {
        reply(rejected, PASSWORD.as_bytes())
    }
}

fn assert_no_secrets(text: &str) {
    for secret in [PASSWORD, "wrong-pass", &BASIC[6..], "private-token"] {
        assert!(!text.contains(secret), "secret leaked in {text}");
    }
}

fn assert_store_has_no_secrets(dir: &std::path::Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_store_has_no_secrets(&path);
        } else {
            assert_no_secrets(&String::from_utf8_lossy(&std::fs::read(path).unwrap()));
        }
    }
}

fn auth_failure(server: &AuthServer, password: Option<&str>) -> String {
    let root = TempRoot::new();
    let err = oci_core::pull(APP, &server.options(&root, password)).unwrap_err();
    assert!(matches!(err, Error::Auth { .. }), "{err:?}");
    assert_no_secrets(&format!("{err} {err:?}"));
    err.to_string()
}

#[test]
fn bearer_login_sends_credentials_only_to_the_token_service() {
    let tokens = AuthServer::start(|_, auth, _| token_reply(auth, 401));
    let realm = format!("{}/token", tokens.base_url);
    let graph = app_graph();
    let server = AuthServer::start(move |path, auth, base| {
        if path.starts_with("/cdn/") {
            return content(&graph, path);
        }
        if auth != Some(BEARER) {
            return bearer_challenge(&realm);
        }
        if let Some(digest) = path.strip_prefix("/v2/test/app/blobs/") {
            return reply(307, b"").with("Location", format!("{base}/cdn/{digest}"));
        }
        content(&graph, path)
    });
    let root = TempRoot::new();
    oci_core::pull_and_record(APP, &server.options(&root, Some(PASSWORD))).unwrap();

    let token_requests = tokens.seen();
    assert_eq!(token_requests.len(), 1);
    assert_eq!(token_requests[0].1.as_deref(), Some(BASIC));
    let seen = server.seen();
    assert_eq!(seen[0].1, None);
    for (path, auth) in &seen[1..] {
        if path.starts_with("/cdn/") {
            assert_eq!(auth, &None, "{path}");
        } else {
            assert_eq!(auth.as_deref(), Some(BEARER), "{path}");
        }
    }
    assert_store_has_no_secrets(&root.0);

    let store = oci_core::Store::open(&root.0).unwrap();
    assert!(oci_core::cached_image(&store, APP).unwrap().is_some());
}

#[test]
fn expired_tokens_are_refreshed_with_the_same_credentials() {
    let graph = app_graph();
    let issued = Arc::new(AtomicU64::new(0));
    let counter = issued.clone();
    let server = AuthServer::start(move |path, auth, base| {
        if path.starts_with("/token") {
            counter.fetch_add(1, Ordering::SeqCst);
            return token_reply(auth, 401);
        }
        let expired = path.contains("/blobs/") && counter.load(Ordering::SeqCst) < 2;
        if auth != Some(BEARER) || expired {
            return bearer_challenge(&format!("{base}/token"));
        }
        content(&graph, path)
    });
    let root = TempRoot::new();
    oci_core::pull(APP, &server.options(&root, Some(PASSWORD))).unwrap();
    assert_eq!(issued.load(Ordering::SeqCst), 2);
    for (path, auth) in server.seen() {
        if path.starts_with("/token") {
            assert_eq!(auth.as_deref(), Some(BASIC));
        }
    }
}

#[test]
fn rejected_bearer_credentials_fail_without_an_anonymous_retry() {
    for status in [401, 403] {
        let server = AuthServer::start(move |path, auth, base| {
            if path.starts_with("/token") {
                return token_reply(auth, status);
            }
            bearer_challenge(&format!("{base}/token"))
        });
        let err = auth_failure(&server, Some("wrong-pass"));
        assert!(err.contains("rejected the credentials"), "{err}");
        let seen = server.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].1.as_deref(), Some("Basic YWxpY2U6d3JvbmctcGFzcw=="));
    }
}

#[test]
fn token_service_redirects_drop_credentials() {
    let other = AuthServer::start(|_, _, _| reply(401, b"no"));
    let target = format!("{}/elsewhere", other.base_url);
    let server = AuthServer::start(move |path, _, base| {
        if path.starts_with("/token") {
            return reply(307, b"").with("Location", target.clone());
        }
        bearer_challenge(&format!("{base}/token"))
    });
    auth_failure(&server, Some(PASSWORD));
    assert_eq!(other.seen(), [("/elsewhere".to_string(), None)]);
}

#[test]
fn challenges_from_a_redirect_target_get_no_credentials() {
    let other = AuthServer::start(|path, auth, base| {
        if path.starts_with("/token") {
            return token_reply(auth, 401);
        }
        bearer_challenge(&format!("{base}/token"))
    });
    let target = format!("{}/v2/test/app/manifests/latest", other.base_url);
    let server = AuthServer::start(move |_, _, _| reply(307, b"").with("Location", target.clone()));
    let err = auth_failure(&server, Some(PASSWORD));
    assert!(err.contains("redirect"), "{err}");
    assert_eq!(other.seen().len(), 1);
    assert_eq!(other.seen()[0].1, None);
}

#[test]
fn basic_login_keeps_sending_the_header_to_the_registry() {
    let graph = app_graph();
    let server = AuthServer::start(move |path, auth, base| {
        if path.starts_with("/cdn/") {
            return content(&graph, path);
        }
        if auth != Some(BASIC) {
            return basic_challenge();
        }
        if let Some(digest) = path.strip_prefix("/v2/test/app/blobs/") {
            return reply(307, b"").with("Location", format!("{base}/cdn/{digest}"));
        }
        content(&graph, path)
    });
    let root = TempRoot::new();
    oci_core::pull(APP, &server.options(&root, Some(PASSWORD))).unwrap();
    let seen = server.seen();
    assert_eq!(seen[0].1, None);
    for (path, auth) in &seen[1..] {
        let expected = (!path.starts_with("/cdn/")).then_some(BASIC);
        assert_eq!(auth.as_deref(), expected, "{path}");
    }
    assert_store_has_no_secrets(&root.0);
}

#[test]
fn basic_challenges_fail_without_valid_credentials() {
    let server = AuthServer::start(|_, _, _| basic_challenge());
    auth_failure(&server, None);
    assert_eq!(server.seen().len(), 1);

    let server = AuthServer::start(|_, _, _| basic_challenge());
    let err = auth_failure(&server, Some(PASSWORD));
    assert!(err.contains("rejected the credentials"), "{err}");
    assert_eq!(server.seen().len(), 2);
}

#[test]
fn anonymous_pulls_send_no_credentials_to_the_token_service() {
    let graph = app_graph();
    let server = AuthServer::start(move |path, auth, base| {
        if path.starts_with("/token") {
            return reply(200, br#"{"access_token":"private-token"}"#);
        }
        if auth != Some(BEARER) {
            return bearer_challenge(&format!("{base}/token"));
        }
        content(&graph, path)
    });
    let root = TempRoot::new();
    oci_core::pull(APP, &server.options(&root, None)).unwrap();
    let seen = server.seen();
    assert!(seen[1].0.starts_with("/token"));
    assert_eq!(seen[1].1, None);
}

#[test]
fn malformed_token_responses_are_not_quoted() {
    for body in [
        r#"{"token":"private-token","access_token":["private-token"]}"#,
        r#""private-token""#,
        r#"{"token":"private-token\n"}"#,
    ] {
        let server = AuthServer::start(move |path, _, base| {
            if path.starts_with("/token") {
                return reply(200, body.as_bytes());
            }
            bearer_challenge(&format!("{base}/token"))
        });
        auth_failure(&server, Some(PASSWORD));
        auth_failure(&server, None);
    }
}

#[test]
fn forbidden_manifests_and_failed_blobs_are_reported() {
    let server = AuthServer::start(|_, _, _| reply(403, b"denied"));
    assert!(auth_failure(&server, Some(PASSWORD)).contains("403"));

    for status in [403, 404, 500] {
        let graph = app_graph();
        let server = AuthServer::start(move |path, _, _| {
            if path.contains("/blobs/") {
                return reply(status, b"failed");
            }
            content(&graph, path)
        });
        let root = TempRoot::new();
        let err = oci_core::pull(APP, &server.options(&root, None)).unwrap_err();
        match status {
            403 => assert!(matches!(err, Error::Auth { .. }), "{err:?}"),
            404 => assert!(matches!(err, Error::NotFound { .. }), "{err:?}"),
            _ => assert!(matches!(err, Error::Transport { .. }), "{err:?}"),
        }
    }
}

#[test]
fn credentials_are_validated_and_redacted() {
    use oci_core::{ImageRef, RegistryCredentials};

    for host in ["docker.io", "index.docker.io", "registry-1.docker.io"] {
        let credentials = RegistryCredentials::new(host, USER, PASSWORD).unwrap();
        assert!(credentials.applies_to(&ImageRef::parse("alpine").unwrap()));
        assert!(!credentials.applies_to(&ImageRef::parse(APP).unwrap()));
    }
    for host in ["", "https://ghcr.io", "ghcr.io/org", "registry"] {
        assert!(
            RegistryCredentials::new(host, USER, PASSWORD).is_err(),
            "{host}"
        );
    }
    let err = RegistryCredentials::new("ghcr.io", "a:b", PASSWORD).unwrap_err();
    assert_no_secrets(&err.to_string());

    let server = AuthServer::start(|_, _, _| reply(500, b""));
    let root = TempRoot::new();
    let mut options = server.options(&root, Some(PASSWORD));
    let debug = format!("{options:?}");
    assert!(debug.contains(USER));
    assert_no_secrets(&debug);

    options.credentials = Some(RegistryCredentials::new("docker.io", USER, PASSWORD).unwrap());
    let err = oci_core::pull(APP, &options).unwrap_err();
    assert!(matches!(err, Error::Auth { .. }), "{err:?}");
    assert!(server.seen().is_empty());
}
