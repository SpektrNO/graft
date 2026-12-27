//! OCI / Docker registry pull for linux/arm64, anonymous unless credentials are given.

use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use ureq::config::RedirectAuthHeaders;
use ureq::http::{HeaderValue, Uri};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport,
};
use ureq::{Agent, ResponseExt};

use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::reference::{is_docker_hub, normalize_registry, ImageRef};
use crate::store::Store;

const DOCKER_HUB_TOKEN_REALM: &str = "https://auth.docker.io/token";

const USER_AGENT: &str = "graft/0.1.0";
/// Limit for name resolution and for opening a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Limit for each wait for more bytes from the server.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const ACCEPT_INDEX_AND_MANIFEST: &str = concat!(
    "application/vnd.oci.image.index.v1+json,",
    "application/vnd.docker.distribution.manifest.list.v2+json,",
    "application/vnd.oci.image.manifest.v1+json,",
    "application/vnd.docker.distribution.manifest.v2+json"
);
const ACCEPT_MANIFEST: &str = concat!(
    "application/vnd.oci.image.manifest.v1+json,",
    "application/vnd.docker.distribution.manifest.v2+json"
);

const MEDIA_GZIP: &[&str] = &[
    "application/vnd.oci.image.layer.v1.tar+gzip",
    "application/vnd.docker.image.rootfs.diff.tar.gzip",
];
const MEDIA_ZSTD: &[&str] = &["application/vnd.oci.image.layer.v1.tar+zstd"];

/// Inputs for one pull.
#[derive(Clone, Debug)]
pub struct PullOptions {
    pub store_root: PathBuf,
    /// When set, HTTP(S) requests go here instead of `https://{registry}`.
    /// Host tests point this at a loopback fake registry.
    pub registry_base_url: Option<String>,
    /// Credentials for the image's registry. `None` pulls anonymously.
    pub credentials: Option<RegistryCredentials>,
}

/// A username and password that belong to one registry host.
#[derive(Clone)]
pub struct RegistryCredentials {
    registry: String,
    username: String,
    password: String,
}

impl RegistryCredentials {
    /// Bind `username` and `password` to the registry `host`.
    ///
    /// Docker Hub aliases normalize to `registry-1.docker.io`.
    pub fn new(
        host: &str,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<Self> {
        let registry = normalize_registry(host).ok_or_else(|| {
            Error::config("registry credentials need a host such as `docker.io` or `ghcr.io`")
        })?;
        let username = username.into();
        if username.contains(':') {
            return Err(Error::config("registry username cannot contain `:`"));
        }
        Ok(Self {
            registry,
            username,
            password: password.into(),
        })
    }

    /// Whether these credentials belong to the registry of `image`.
    pub fn applies_to(&self, image: &ImageRef) -> bool {
        self.registry == image.registry
    }

    fn basic_header(&self) -> String {
        let pair = format!("{}:{}", self.username, self.password);
        format!("Basic {}", STANDARD.encode(pair))
    }
}

impl fmt::Debug for RegistryCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryCredentials")
            .field("registry", &self.registry)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// One layer as named by the resolved image manifest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayerDescriptor {
    pub digest: Digest,
    pub media_type: String,
    pub size: u64,
}

/// Digests recorded after a successful pull.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullResult {
    pub manifest_digest: Digest,
    pub config_digest: Digest,
    pub layers: Vec<LayerDescriptor>,
}

/// Pull one image reference into `options.store_root`.
pub fn pull(reference: &str, options: &PullOptions) -> Result<PullResult> {
    let image = ImageRef::parse(reference)?;
    let mut client = RegistryClient::new(&image, options)?;
    let store = Store::open(&options.store_root)?;
    client.pull(&store)
}

/// Pull one image reference and record which manifest it resolved to.
///
/// A failed pull leaves any earlier mapping unchanged.
pub fn pull_and_record(reference: &str, options: &PullOptions) -> Result<PullResult> {
    let pulled = pull(reference, options)?;
    let image = ImageRef::parse(reference)?;
    let store = Store::open(&options.store_root)?;
    store.write_ref(&ref_key(&image), &pulled.manifest_digest)?;
    Ok(pulled)
}

/// Look up the image last recorded for `reference` without network access.
///
/// Returns `None` unless the mapping and every blob it names are stored.
pub fn cached_image(store: &Store, reference: &str) -> Result<Option<PullResult>> {
    let image = ImageRef::parse(reference)?;
    Ok(read_recorded(store, &ref_key(&image)))
}

fn ref_key(image: &ImageRef) -> Digest {
    let text = format!(
        "{}\n{}\n{}",
        image.registry, image.repository, image.reference
    );
    Digest::hash_bytes(text.as_bytes())
}

fn read_recorded(store: &Store, key: &Digest) -> Option<PullResult> {
    let mapping = std::fs::read_to_string(store.ref_path(key)).ok()?;
    let manifest_digest = Digest::parse(mapping.trim()).ok()?;
    let body = std::fs::read(store.blob_path(&manifest_digest)).ok()?;
    let manifest: ImageManifest = serde_json::from_slice(&body).ok()?;
    if manifest.layers.is_empty() {
        return None;
    }
    let config_digest = Digest::parse(&manifest.config.digest).ok()?;
    if !store.contains(&config_digest) {
        return None;
    }
    let mut layers = Vec::with_capacity(manifest.layers.len());
    for layer in manifest.layers {
        let digest = Digest::parse(&layer.digest).ok()?;
        if !store.contains(&digest) {
            return None;
        }
        layers.push(LayerDescriptor {
            digest,
            media_type: layer.media_type,
            size: layer.size,
        });
    }
    Some(PullResult {
        manifest_digest,
        config_digest,
        layers,
    })
}

struct RegistryClient {
    image: ImageRef,
    base_url: String,
    agent: Agent,
    /// Full `Authorization` value sent to the registry.
    authorization: Option<String>,
    credentials: Option<RegistryCredentials>,
    /// True when the test-only `registry_base_url` replaces the registry.
    test_registry: bool,
}

impl RegistryClient {
    fn new(image: &ImageRef, options: &PullOptions) -> Result<Self> {
        if let Some(credentials) = &options.credentials {
            if !credentials.applies_to(image) {
                return Err(Error::Auth {
                    reference: image.display_name(),
                    reason: format!("credentials belong to registry `{}`", credentials.registry),
                });
            }
        }
        let base_url = match &options.registry_base_url {
            Some(url) => url.trim_end_matches('/').to_string(),
            None => format!("https://{}", image.registry),
        };
        if options.registry_base_url.is_none() && !base_url.starts_with("https://") {
            return Err(Error::Transport {
                reference: image.display_name(),
                reason: "production pulls require HTTPS".to_string(),
            });
        }
        let test_registry = options.registry_base_url.is_some();
        let https_only = options.credentials.is_some() && !test_registry;
        Ok(Self {
            image: image.clone(),
            base_url,
            agent: build_agent(https_only)?,
            authorization: None,
            credentials: options.credentials.clone(),
            test_registry,
        })
    }

    fn auth_error(&self, reason: impl Into<String>) -> Error {
        Error::Auth {
            reference: self.image.display_name(),
            reason: reason.into(),
        }
    }

    fn check_status(&self, status: u16, url: &str) -> Result<()> {
        match status {
            200..=299 => Ok(()),
            403 => Err(self.auth_error(format!("HTTP 403 for {url}"))),
            404 => Err(Error::NotFound {
                reference: self.image.display_name(),
            }),
            _ => Err(Error::Transport {
                reference: self.image.display_name(),
                reason: format!("HTTP {status} for {url}"),
            }),
        }
    }

    fn pull(&mut self, store: &Store) -> Result<PullResult> {
        let manifest_url = format!(
            "{}/v2/{}/manifests/{}",
            self.base_url, self.image.repository, self.image.reference
        );
        let first = self.get_authorized(&manifest_url, ACCEPT_INDEX_AND_MANIFEST)?;
        let first_digest_header = first.docker_content_digest.clone();
        let body = first.body;

        let (manifest_bytes, manifest_digest, manifest_headers_digest) =
            if looks_like_index(&body, first.content_type.as_deref()) {
                let selected = select_arm64_manifest(&self.image, &body)?;
                let selected_ref = selected.as_str();
                let url = format!(
                    "{}/v2/{}/manifests/{}",
                    self.base_url, self.image.repository, selected_ref
                );
                let resolved = self.get_authorized(&url, ACCEPT_MANIFEST)?;
                let digest = store_manifest(
                    store,
                    &self.image,
                    &resolved.body,
                    Some(&selected_ref),
                    resolved.docker_content_digest.as_deref(),
                )?;
                (resolved.body, digest, resolved.docker_content_digest)
            } else {
                let digest = store_manifest(
                    store,
                    &self.image,
                    &body,
                    digest_reference(&self.image.reference),
                    first_digest_header.as_deref(),
                )?;
                (body, digest, first_digest_header)
            };
        let _ = manifest_headers_digest;

        let manifest: ImageManifest =
            serde_json::from_slice(&manifest_bytes).map_err(|e| Error::Manifest {
                reference: self.image.display_name(),
                reason: format!("manifest JSON: {e}"),
            })?;
        if manifest.config.digest.is_empty() {
            return Err(Error::Manifest {
                reference: self.image.display_name(),
                reason: "missing config".to_string(),
            });
        }
        if manifest.layers.is_empty() {
            return Err(Error::Manifest {
                reference: self.image.display_name(),
                reason: "missing layers".to_string(),
            });
        }

        let config_digest = Digest::parse(&manifest.config.digest)?;
        self.fetch_blob(store, &config_digest)?;
        let config = read_config(store, &config_digest, &self.image)?;
        if config.os != "linux" || config.architecture != "arm64" {
            return Err(Error::Platform {
                reference: self.image.display_name(),
                reason: format!("config platform is {}/{}", config.os, config.architecture),
            });
        }

        let mut layers = Vec::with_capacity(manifest.layers.len());
        for layer in manifest.layers {
            if !is_supported_layer_media_type(&layer.media_type) {
                return Err(Error::UnsupportedCompression {
                    media_type: layer.media_type,
                });
            }
            let digest = Digest::parse(&layer.digest)?;
            self.fetch_blob(store, &digest)?;
            layers.push(LayerDescriptor {
                digest,
                media_type: layer.media_type,
                size: layer.size,
            });
        }

        Ok(PullResult {
            manifest_digest,
            config_digest,
            layers,
        })
    }

    fn fetch_blob(&mut self, store: &Store, digest: &Digest) -> Result<()> {
        if store.contains(digest) {
            return Ok(());
        }
        let url = format!(
            "{}/v2/{}/blobs/{}",
            self.base_url,
            self.image.repository,
            digest.as_str()
        );
        let mut response = self.get_authorized_raw(&url, "application/octet-stream")?;
        self.check_status(response.status().as_u16(), &url)?;
        let reader = response.body_mut().as_reader();
        store.ingest(digest, reader)?;
        Ok(())
    }

    fn get_authorized(&mut self, url: &str, accept: &str) -> Result<BufferedResponse> {
        let mut response = self.get_authorized_raw(url, accept)?;
        self.check_status(response.status().as_u16(), url)?;
        let content_type = header_value(&response, "content-type");
        let docker_content_digest = header_value(&response, "docker-content-digest");
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .read_to_end(&mut body)
            .map_err(|e| Error::Transport {
                reference: self.image.display_name(),
                reason: e.to_string(),
            })?;
        Ok(BufferedResponse {
            body,
            content_type,
            docker_content_digest,
        })
    }

    fn get_authorized_raw(
        &mut self,
        url: &str,
        accept: &str,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let response = self.send(url, accept)?;
        if response.status().as_u16() != 401 {
            return Ok(response);
        }
        let challenge = header_value(&response, "www-authenticate").ok_or_else(|| Error::Auth {
            reference: self.image.display_name(),
            reason: "401 without WWW-Authenticate".to_string(),
        })?;
        if self.credentials.is_some() && !same_origin(&self.base_url, response.get_uri()) {
            return Err(self.auth_error("refusing an authentication challenge after a redirect"));
        }
        let authorization = match (&self.credentials, is_basic_challenge(&challenge)) {
            (Some(credentials), true) => {
                if !self.test_registry && names_docker_hub(&self.image.registry) {
                    return Err(self.auth_error("refusing a Basic challenge from Docker Hub"));
                }
                let basic = credentials.basic_header();
                if self.authorization.as_deref() == Some(basic.as_str()) {
                    return Err(self.auth_error("registry rejected the credentials"));
                }
                basic
            }
            _ => {
                let bearer = parse_bearer_challenge(&challenge).ok_or_else(|| Error::Auth {
                    reference: self.image.display_name(),
                    reason: "WWW-Authenticate is not a usable Bearer challenge".to_string(),
                })?;
                format!("Bearer {}", self.fetch_token(&bearer)?)
            }
        };
        self.authorization = Some(authorization);
        let retry = self.send(url, accept)?;
        if retry.status().as_u16() == 401 {
            if self.credentials.is_some() {
                return Err(self.auth_error("registry rejected the credentials"));
            }
            return Err(Error::Auth {
                reference: self.image.display_name(),
                reason: "registry rejected the bearer token".to_string(),
            });
        }
        Ok(retry)
    }

    fn send(&self, url: &str, accept: &str) -> Result<ureq::http::Response<ureq::Body>> {
        let mut req = self
            .agent
            .get(url)
            .header("Accept", accept)
            .header("User-Agent", USER_AGENT);
        if let Some(value) = &self.authorization {
            req = req.header("Authorization", self.secret_header(value)?);
        }
        req.call().map_err(|e| Error::Transport {
            reference: self.image.display_name(),
            reason: e.to_string(),
        })
    }

    fn secret_header(&self, value: &str) -> Result<HeaderValue> {
        let mut header = HeaderValue::from_str(value)
            .map_err(|_| self.auth_error("authorization value is not a valid HTTP header"))?;
        header.set_sensitive(true);
        Ok(header)
    }

    fn fetch_token(&self, challenge: &BearerChallenge) -> Result<String> {
        if self.credentials.is_some() && !self.test_registry {
            check_credential_realm(&self.image.registry, &challenge.realm)
                .map_err(|reason| self.auth_error(reason))?;
        }
        let scope = challenge
            .scope
            .clone()
            .unwrap_or_else(|| format!("repository:{}:pull", self.image.repository));
        let mut url = challenge.realm.clone();
        url.push(if url.contains('?') { '&' } else { '?' });
        if let Some(service) = &challenge.service {
            url.push_str("service=");
            url.push_str(&urlencoding(service));
            url.push('&');
        }
        url.push_str("scope=");
        url.push_str(&urlencoding(&scope));

        let mut req = self.agent.get(&url).header("User-Agent", USER_AGENT);
        if let Some(credentials) = &self.credentials {
            req = req.header(
                "Authorization",
                self.secret_header(&credentials.basic_header())?,
            );
        }
        let mut response = req.call().map_err(|e| Error::Auth {
            reference: self.image.display_name(),
            reason: format!("token realm request failed: {e}"),
        })?;
        let status = response.status().as_u16();
        if self.credentials.is_some() && matches!(status, 401 | 403) {
            return Err(self.auth_error(format!(
                "token service rejected the credentials (HTTP {status})"
            )));
        }
        if !(200..300).contains(&status) {
            return Err(Error::Auth {
                reference: self.image.display_name(),
                reason: format!("token realm HTTP {}", response.status().as_u16()),
            });
        }
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .read_to_end(&mut body)
            .map_err(|e| Error::Auth {
                reference: self.image.display_name(),
                reason: e.to_string(),
            })?;
        let parsed: TokenResponse = serde_json::from_slice(&body)
            .map_err(|_| self.auth_error("token response is not valid JSON"))?;
        parsed
            .token
            .or(parsed.access_token)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::Auth {
                reference: self.image.display_name(),
                reason: "token JSON missing token field".to_string(),
            })
    }
}

struct BufferedResponse {
    body: Vec<u8>,
    content_type: Option<String>,
    docker_content_digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ImageManifest {
    config: Descriptor,
    layers: Vec<LayerJson>,
}

#[derive(Debug, Deserialize)]
struct Descriptor {
    digest: String,
}

#[derive(Debug, Deserialize)]
struct LayerJson {
    digest: String,
    #[serde(rename = "mediaType")]
    media_type: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
struct ImageIndex {
    manifests: Vec<IndexEntry>,
}

#[derive(Debug, Deserialize)]
struct IndexEntry {
    digest: String,
    platform: Option<Platform>,
}

#[derive(Debug, Deserialize)]
struct Platform {
    os: Option<String>,
    architecture: Option<String>,
    variant: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ImageConfig {
    os: String,
    architecture: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    token: Option<String>,
    access_token: Option<String>,
}

struct BearerChallenge {
    realm: String,
    service: Option<String>,
    scope: Option<String>,
}

fn build_agent(https_only: bool) -> Result<Agent> {
    build_agent_with(https_only, CONNECT_TIMEOUT, READ_TIMEOUT)
}

fn build_agent_with(https_only: bool, connect: Duration, read: Duration) -> Result<Agent> {
    let tls = TlsConfig::builder().root_certs(root_certs()?).build();
    let config = Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .https_only(https_only)
        .redirect_auth_headers(RedirectAuthHeaders::Never)
        .timeout_resolve(Some(connect))
        .timeout_connect(Some(connect))
        .build();
    let connector = DefaultConnector::default().chain(ReadTimeout(read));
    Ok(Agent::with_parts(
        config,
        connector,
        DefaultResolver::default(),
    ))
}

/// Caps every wait for input. `ureq`'s own `timeout_recv_response` would also
/// cap the whole body download, which fails large layers on slow networks.
#[derive(Debug)]
struct ReadTimeout(Duration);

impl<T: Transport> Connector<T> for ReadTimeout {
    type Out = ReadTimeoutTransport<T>;

    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<T>,
    ) -> std::result::Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| ReadTimeoutTransport {
            inner,
            limit: self.0,
        }))
    }
}

#[derive(Debug)]
struct ReadTimeoutTransport<T> {
    inner: T,
    limit: Duration,
}

impl<T: Transport> Transport for ReadTimeoutTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(
        &mut self,
        amount: usize,
        timeout: NextTimeout,
    ) -> std::result::Result<(), ureq::Error> {
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, mut timeout: NextTimeout) -> std::result::Result<bool, ureq::Error> {
        if *timeout.after > self.limit {
            timeout.after = self.limit.into();
            timeout.reason = ureq::Timeout::RecvBody;
        }
        self.inner.await_input(timeout)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

fn root_certs() -> Result<RootCerts> {
    let mut certs: Vec<Certificate<'static>> = webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .map(|der| Certificate::from_der(der).to_owned())
        .collect();

    if let Some(prefix) = std::env::var_os("PREFIX") {
        let path = PathBuf::from(prefix).join("etc/tls/cert.pem");
        if path.is_file() {
            let pem = std::fs::read(&path)?;
            for item in ureq::tls::parse_pem(&pem) {
                match item {
                    Ok(ureq::tls::PemItem::Certificate(cert)) => certs.push(cert),
                    Ok(_) => {}
                    Err(e) => {
                        return Err(Error::Transport {
                            reference: path.display().to_string(),
                            reason: format!("Termux CA bundle: {e}"),
                        });
                    }
                }
            }
        }
    }

    Ok(RootCerts::new_with_certs(&certs))
}

fn looks_like_index(body: &[u8], content_type: Option<&str>) -> bool {
    if let Some(ct) = content_type {
        let ct = ct.split(';').next().unwrap_or(ct).trim();
        if ct == "application/vnd.oci.image.index.v1+json"
            || ct == "application/vnd.docker.distribution.manifest.list.v2+json"
        {
            return true;
        }
        if ct == "application/vnd.oci.image.manifest.v1+json"
            || ct == "application/vnd.docker.distribution.manifest.v2+json"
        {
            return false;
        }
    }
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("manifests").cloned())
        .is_some()
}

fn select_arm64_manifest(image: &ImageRef, body: &[u8]) -> Result<Digest> {
    let index: ImageIndex = serde_json::from_slice(body).map_err(|e| Error::Manifest {
        reference: image.display_name(),
        reason: format!("index JSON: {e}"),
    })?;
    let mut empty_variant = None;
    for entry in index.manifests {
        let Some(platform) = entry.platform else {
            continue;
        };
        if platform.os.as_deref() != Some("linux")
            || platform.architecture.as_deref() != Some("arm64")
        {
            continue;
        }
        match platform.variant.as_deref() {
            Some("v8") => return Digest::parse(&entry.digest),
            None | Some("") => {
                if empty_variant.is_none() {
                    empty_variant = Some(entry.digest);
                }
            }
            Some(_) => {}
        }
    }
    match empty_variant {
        Some(digest) => Digest::parse(&digest),
        None => Err(Error::Platform {
            reference: image.display_name(),
            reason: "index has no linux/arm64 manifest with variant v8 or empty".to_string(),
        }),
    }
}

fn store_manifest(
    store: &Store,
    image: &ImageRef,
    body: &[u8],
    expected_ref: Option<&str>,
    header_digest: Option<&str>,
) -> Result<Digest> {
    let computed = Digest::hash_bytes(body);
    if let Some(expected) = expected_ref {
        let expected = Digest::parse(expected)?;
        if expected != computed {
            return Err(Error::DigestMismatch {
                expected: expected.as_str(),
                actual: computed.as_str(),
            });
        }
    }
    if let Some(header) = header_digest {
        let header = Digest::parse(header)?;
        if header != computed {
            return Err(Error::DigestMismatch {
                expected: header.as_str(),
                actual: computed.as_str(),
            });
        }
    }
    store.ingest_bytes(&computed, body).map_err(|e| match e {
        Error::DigestMismatch { .. } | Error::Store(_) | Error::Io(_) => e,
        other => Error::Manifest {
            reference: image.display_name(),
            reason: other.to_string(),
        },
    })?;
    Ok(computed)
}

fn read_config(store: &Store, digest: &Digest, image: &ImageRef) -> Result<ImageConfig> {
    let mut file = store.open_blob(digest)?;
    let mut body = Vec::new();
    file.read_to_end(&mut body)?;
    serde_json::from_slice(&body).map_err(|e| Error::Manifest {
        reference: image.display_name(),
        reason: format!("config JSON: {e}"),
    })
}

fn is_supported_layer_media_type(media_type: &str) -> bool {
    layer_compression(media_type).is_some()
}

/// Gzip or zstd layer media types accepted by pull and extract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LayerCompression {
    Gzip,
    Zstd,
}

pub(crate) fn layer_compression(media_type: &str) -> Option<LayerCompression> {
    if MEDIA_GZIP.contains(&media_type) {
        Some(LayerCompression::Gzip)
    } else if MEDIA_ZSTD.contains(&media_type) {
        Some(LayerCompression::Zstd)
    } else {
        None
    }
}

fn digest_reference(reference: &str) -> Option<&str> {
    reference.starts_with("sha256:").then_some(reference)
}

fn header_value(response: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

fn is_basic_challenge(header: &str) -> bool {
    header
        .split_whitespace()
        .next()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("Basic"))
}

/// Whether `registry` names Docker Hub, ignoring case, a trailing dot, and a port.
fn names_docker_hub(registry: &str) -> bool {
    let host = registry.split(':').next().unwrap_or(registry);
    is_docker_hub(&host.trim_end_matches('.').to_ascii_lowercase())
}

/// Production rules for where credentials may be sent to obtain a token.
fn check_credential_realm(registry: &str, realm: &str) -> std::result::Result<(), &'static str> {
    let uri = realm
        .parse::<Uri>()
        .map_err(|_| "token realm is not a valid URL")?;
    let authority = uri
        .authority()
        .ok_or("token realm is not a valid URL")?
        .as_str();
    if !realm.starts_with("https://") || uri.scheme_str() != Some("https") {
        return Err("refusing to send credentials to a token realm without HTTPS");
    }
    if authority.contains('@') {
        return Err("refusing a token realm that contains user information");
    }
    if names_docker_hub(registry) && realm != DOCKER_HUB_TOKEN_REALM {
        return Err("refusing to send Docker Hub credentials to an unexpected token realm");
    }
    Ok(())
}

fn same_origin(base_url: &str, other: &Uri) -> bool {
    let Ok(base) = base_url.parse::<Uri>() else {
        return false;
    };
    let origin = |uri: &Uri| {
        let scheme = uri.scheme_str()?.to_string();
        let authority = uri.authority()?;
        let default_port = if scheme == "https" { 443 } else { 80 };
        Some((
            authority.host().to_ascii_lowercase(),
            authority.port_u16().unwrap_or(default_port),
            scheme,
        ))
    };
    matches!((origin(&base), origin(other)), (Some(a), Some(b)) if a == b)
}

fn parse_bearer_challenge(header: &str) -> Option<BearerChallenge> {
    let header = header.trim();
    let rest = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))?;
    let mut realm = None;
    let mut service = None;
    let mut scope = None;
    for part in split_challenge_params(rest) {
        let (key, value) = part.split_once('=')?;
        let value = unquote(value.trim());
        match key.trim() {
            "realm" => realm = Some(value),
            "service" => service = Some(value),
            "scope" => scope = Some(value),
            _ => {}
        }
    }
    Some(BearerChallenge {
        realm: realm?,
        service,
        scope,
    })
}

fn split_challenge_params(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            ',' if !in_quotes => {
                if !current.trim().is_empty() {
                    parts.push(current.trim().to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn urlencoding(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_need_an_https_realm() {
        assert!(
            check_credential_realm("registry.gitlab.com", "https://gitlab.com/jwt/auth").is_ok()
        );
        for realm in [
            "http://ghcr.io/token",
            "HTTP://ghcr.io/token",
            "//ghcr.io/token",
            "/token",
            "https://user:pass@ghcr.io/token",
            "not a url",
        ] {
            assert!(check_credential_realm("ghcr.io", realm).is_err(), "{realm}");
        }
    }

    #[test]
    fn docker_hub_credentials_go_only_to_its_token_service() {
        assert!(check_credential_realm("registry-1.docker.io", DOCKER_HUB_TOKEN_REALM).is_ok());
        for registry in ["registry-1.docker.io", "Registry-1.docker.io:443"] {
            for realm in [
                "https://example.com/token",
                "https://auth.docker.io.example.com/token",
                "https://auth.docker.io/other",
                "https://auth.docker.io:8443/token",
                "https://auth.docker.io/token?x=1",
            ] {
                assert!(check_credential_realm(registry, realm).is_err(), "{realm}");
            }
        }
    }

    #[test]
    fn production_credentials_force_https() {
        let image = ImageRef::parse("alpine").unwrap();
        let mut options = PullOptions {
            store_root: PathBuf::new(),
            registry_base_url: None,
            credentials: None,
        };
        let anonymous = RegistryClient::new(&image, &options).unwrap();
        assert!(!anonymous.agent.config().https_only());

        options.credentials = Some(RegistryCredentials::new("docker.io", "u", "p").unwrap());
        let client = RegistryClient::new(&image, &options).unwrap();
        assert!(client.agent.config().https_only());
        assert_eq!(
            client.agent.config().redirect_auth_headers(),
            RedirectAuthHeaders::Never
        );
        let challenge = BearerChallenge {
            realm: "http://127.0.0.1:9/token".into(),
            service: None,
            scope: None,
        };
        let err = client.fetch_token(&challenge).unwrap_err().to_string();
        assert!(err.contains("without HTTPS"), "{err}");
    }

    /// Serve one response on loopback and return its URL.
    fn serve_once(script: impl FnOnce(&mut std::net::TcpStream) + Send + 'static) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            script(&mut stream);
        });
        url
    }

    #[test]
    fn stalled_responses_time_out() {
        use std::io::Write;
        let agent = build_agent_with(false, CONNECT_TIMEOUT, Duration::from_millis(200)).unwrap();
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let silent = serve_once(move |_| {
            let _ = hold.recv();
        });
        let err = agent.get(&silent).call().unwrap_err();
        assert!(matches!(err, ureq::Error::Timeout(_)), "{err}");
        drop(release);

        let (release, hold) = std::sync::mpsc::channel::<()>();
        let partial = serve_once(move |stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nab")
                .unwrap();
            let _ = hold.recv();
        });
        let mut response = agent.get(&partial).call().unwrap();
        let mut body = Vec::new();
        let err = response.body_mut().as_reader().read_to_end(&mut body);
        assert!(err.is_err());
        drop(release);
    }

    #[test]
    fn slow_but_steady_bodies_finish() {
        use std::io::Write;
        let agent = build_agent_with(false, CONNECT_TIMEOUT, Duration::from_millis(500)).unwrap();
        let url = serve_once(|stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n")
                .unwrap();
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(100));
                stream.write_all(b"x").unwrap();
            }
        });
        let mut response = agent.get(&url).call().unwrap();
        let mut body = Vec::new();
        response
            .body_mut()
            .as_reader()
            .read_to_end(&mut body)
            .unwrap();
        assert_eq!(body, b"xxxxxxxx");
    }

    #[test]
    fn pulls_have_connect_timeouts() {
        let timeouts = build_agent(false).unwrap().config().timeouts();
        assert_eq!(timeouts.connect, Some(CONNECT_TIMEOUT));
        assert_eq!(timeouts.resolve, Some(CONNECT_TIMEOUT));
        assert_eq!(timeouts.global, None);
    }

    #[test]
    fn origins_compare_scheme_host_and_port() {
        let uri = |s: &str| s.parse::<Uri>().unwrap();
        assert!(same_origin(
            "https://ghcr.io",
            &uri("https://GHCR.io:443/v2/")
        ));
        assert!(!same_origin("https://ghcr.io", &uri("http://ghcr.io/v2/")));
        assert!(!same_origin(
            "https://ghcr.io",
            &uri("https://cdn.example.com/x")
        ));
        assert!(!same_origin(
            "http://127.0.0.1:1",
            &uri("http://127.0.0.1:2/")
        ));
    }
}
