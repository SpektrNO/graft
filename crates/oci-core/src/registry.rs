//! Anonymous OCI / Docker registry pull for linux/arm64.

use std::io::Read;
use std::path::PathBuf;

use serde::Deserialize;
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::Agent;

use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::reference::ImageRef;
use crate::store::Store;

const USER_AGENT: &str = "graft/0.1.0";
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

/// Inputs for one anonymous pull.
#[derive(Clone, Debug)]
pub struct PullOptions {
    pub store_root: PathBuf,
    /// When set, HTTP(S) requests go here instead of `https://{registry}`.
    /// Host tests point this at a loopback fake registry.
    pub registry_base_url: Option<String>,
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
    let store = Store::open(&options.store_root)?;
    let mut client = RegistryClient::new(&image, options)?;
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
    token: Option<String>,
}

impl RegistryClient {
    fn new(image: &ImageRef, options: &PullOptions) -> Result<Self> {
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
        Ok(Self {
            image: image.clone(),
            base_url,
            agent: build_agent()?,
            token: None,
        })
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
        let reader = response.body_mut().as_reader();
        store.ingest(digest, reader)?;
        Ok(())
    }

    fn get_authorized(&mut self, url: &str, accept: &str) -> Result<BufferedResponse> {
        let mut response = self.get_authorized_raw(url, accept)?;
        let status = response.status().as_u16();
        if status == 404 {
            return Err(Error::NotFound {
                reference: self.image.display_name(),
            });
        }
        if !(200..300).contains(&status) {
            return Err(Error::Transport {
                reference: self.image.display_name(),
                reason: format!("HTTP {status} for {url}"),
            });
        }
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
        let bearer = parse_bearer_challenge(&challenge).ok_or_else(|| Error::Auth {
            reference: self.image.display_name(),
            reason: "WWW-Authenticate is not a usable Bearer challenge".to_string(),
        })?;
        self.token = Some(self.fetch_token(&bearer)?);
        let retry = self.send(url, accept)?;
        if retry.status().as_u16() == 401 {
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
        if let Some(token) = &self.token {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }
        req.call().map_err(|e| Error::Transport {
            reference: self.image.display_name(),
            reason: e.to_string(),
        })
    }

    fn fetch_token(&self, challenge: &BearerChallenge) -> Result<String> {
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

        let mut response = self
            .agent
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| Error::Auth {
                reference: self.image.display_name(),
                reason: format!("token realm request failed: {e}"),
            })?;
        if !(200..300).contains(&response.status().as_u16()) {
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
        let parsed: TokenResponse = serde_json::from_slice(&body).map_err(|e| Error::Auth {
            reference: self.image.display_name(),
            reason: format!("token JSON: {e}"),
        })?;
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

#[derive(Debug, Deserialize)]
struct TokenResponse {
    token: Option<String>,
    access_token: Option<String>,
}

struct BearerChallenge {
    realm: String,
    service: Option<String>,
    scope: Option<String>,
}

fn build_agent() -> Result<Agent> {
    let tls = TlsConfig::builder().root_certs(root_certs()?).build();
    let config = Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .https_only(false)
        .build();
    Ok(config.into())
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
