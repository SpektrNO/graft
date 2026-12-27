//! Image config loading and merge with run overrides.

use std::io::Read;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub use crate::container::{prepare_container, remove_container, HostContext, PreparedContainer};
use crate::digest::Digest;
use crate::error::{Error, Result};
use crate::store::Store;

const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const DEFAULT_HOME: &str = "/root";

/// Start-up fields from an OCI or Docker image config blob.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImageConfig {
    pub entrypoint: Vec<String>,
    pub cmd: Vec<String>,
    pub env: Vec<String>,
    pub working_dir: String,
}

/// Host path that appears in the guest at `guest`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bind {
    pub host: PathBuf,
    pub guest: String,
}

/// Caller overrides for one container.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunOptions {
    /// Trailing command. Replaces image `Cmd` and keeps `Entrypoint`.
    pub command: Option<Vec<String>>,
    /// `KEY=VALUE` overrides applied after image `Env`.
    pub env: Vec<String>,
    /// Absolute guest working directory.
    pub workdir: Option<String>,
    pub binds: Vec<Bind>,
    pub fake_root: bool,
    /// Replaces the fallback nameservers used when no host source has any.
    pub fallback_dns: Option<Vec<String>>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            command: None,
            env: Vec::new(),
            workdir: None,
            binds: Vec::new(),
            fake_root: true,
            fallback_dns: None,
        }
    }
}

/// Merged process start-up values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedConfig {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
}

/// Read the image config named by the stored manifest's `config.digest`.
pub fn load_image_config(store: &Store, manifest_digest: &Digest) -> Result<ImageConfig> {
    let manifest = read_json_blob(store, manifest_digest, "manifest")?;
    let config_digest = manifest
        .get("config")
        .and_then(|config| config.get("digest"))
        .and_then(Value::as_str)
        .ok_or_else(|| Error::config(format!("manifest {manifest_digest} has no config.digest")))?;
    let config_digest = Digest::parse(config_digest).map_err(|e| {
        Error::config(format!(
            "manifest {manifest_digest} has an invalid config.digest: {e}"
        ))
    })?;
    let blob = read_json_blob(store, &config_digest, "image config")?;
    parse_image_config(&blob)
        .map_err(|reason| Error::config(format!("image config {config_digest}: {reason}")))
}

fn read_json_blob(store: &Store, digest: &Digest, what: &str) -> Result<Value> {
    let mut file = store.open_blob(digest)?;
    let mut body = Vec::new();
    file.read_to_end(&mut body)?;
    serde_json::from_slice(&body)
        .map_err(|e| Error::config(format!("{what} {digest} is not valid JSON: {e}")))
}

fn parse_image_config(blob: &Value) -> std::result::Result<ImageConfig, String> {
    let top = blob
        .as_object()
        .ok_or_else(|| "expected a JSON object".to_string())?;
    let config = match top.get("config") {
        None | Some(Value::Null) => return Ok(ImageConfig::default()),
        Some(Value::Object(config)) => config,
        Some(other) => return Err(format!("`config` must be an object, got {other}")),
    };
    let working_dir = match config.get("WorkingDir") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(dir)) => dir.clone(),
        Some(other) => return Err(format!("`WorkingDir` must be a string, got {other}")),
    };
    Ok(ImageConfig {
        entrypoint: string_list(config, "Entrypoint")?,
        cmd: string_list(config, "Cmd")?,
        env: string_list(config, "Env")?,
        working_dir,
    })
}

fn string_list(
    config: &Map<String, Value>,
    field: &str,
) -> std::result::Result<Vec<String>, String> {
    match config.get(field) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("`{field}` entries must be strings, got {item}"))
            })
            .collect(),
        Some(other) => Err(format!(
            "`{field}` must be an array of strings, got {other}"
        )),
    }
}

/// Parse `host:guest`. Existence of the host path is checked by
/// [`prepare_container`].
pub fn parse_bind(spec: &str) -> Result<Bind> {
    let (host, guest) = spec
        .split_once(':')
        .ok_or_else(|| Error::config(format!("bind `{spec}` must be host:guest")))?;
    if host.is_empty() || guest.is_empty() {
        return Err(Error::config(format!(
            "bind `{spec}` needs both a host and a guest path"
        )));
    }
    if guest.contains(':') {
        return Err(Error::config(format!(
            "bind `{spec}` has an unsupported options suffix"
        )));
    }
    Ok(Bind {
        host: PathBuf::from(host),
        guest: guest.to_string(),
    })
}

/// Merge image defaults with caller overrides. Does not touch the filesystem
/// or read the host environment.
pub fn merge_config(image: &ImageConfig, options: &RunOptions) -> Result<MergedConfig> {
    Ok(MergedConfig {
        argv: merge_argv(image, options)?,
        env: merge_env(image, options)?,
        cwd: merge_cwd(image, options)?,
    })
}

fn merge_argv(image: &ImageConfig, options: &RunOptions) -> Result<Vec<String>> {
    let tail = match &options.command {
        Some(command) if !command.is_empty() => command,
        _ => &image.cmd,
    };
    let argv: Vec<String> = image.entrypoint.iter().chain(tail).cloned().collect();
    if argv.first().is_none_or(String::is_empty) {
        return Err(Error::config(
            "no command specified: the image has no Entrypoint or Cmd and no command was given",
        ));
    }
    if let Some(arg) = argv.iter().find(|arg| arg.contains('\0')) {
        return Err(Error::config(format!(
            "argument {arg:?} contains a NUL byte"
        )));
    }
    Ok(argv)
}

fn merge_env(image: &ImageConfig, options: &RunOptions) -> Result<Vec<(String, String)>> {
    let mut env: Vec<(String, String)> = Vec::new();
    for entry in &image.env {
        if let Some((key, value)) = split_env(entry) {
            set_env(&mut env, key, value)?;
        }
    }
    for entry in &options.env {
        let (key, value) = split_env(entry).ok_or_else(|| {
            Error::config(format!("environment override `{entry}` must be KEY=VALUE"))
        })?;
        set_env(&mut env, key, value)?;
    }
    for (key, value) in [("PATH", DEFAULT_PATH), ("HOME", DEFAULT_HOME)] {
        if !env.iter().any(|(k, _)| k == key) {
            env.push((key.to_string(), value.to_string()));
        }
    }
    Ok(env)
}

fn split_env(entry: &str) -> Option<(&str, &str)> {
    entry.split_once('=').filter(|(key, _)| !key.is_empty())
}

fn set_env(env: &mut Vec<(String, String)>, key: &str, value: &str) -> Result<()> {
    if key.contains('\0') || value.contains('\0') {
        return Err(Error::config(format!(
            "environment variable {key:?} contains a NUL byte"
        )));
    }
    match env.iter_mut().find(|(k, _)| k == key) {
        Some((_, existing)) => *existing = value.to_string(),
        None => env.push((key.to_string(), value.to_string())),
    }
    Ok(())
}

fn merge_cwd(image: &ImageConfig, options: &RunOptions) -> Result<String> {
    let chosen = match &options.workdir {
        Some(dir) => dir.as_str(),
        None if !image.working_dir.is_empty() => image.working_dir.as_str(),
        None => "/",
    };
    normalize_guest_path(chosen, "working directory")
}

/// Lexically normalize an absolute guest path to `/` or `/a/b`.
pub(crate) fn normalize_guest_path(path: &str, what: &str) -> Result<String> {
    if !path.starts_with('/') {
        return Err(Error::config(format!(
            "{what} `{path}` must be an absolute guest path"
        )));
    }
    if path.contains('\0') {
        return Err(Error::config(format!(
            "{what} {path:?} contains a NUL byte"
        )));
    }
    let mut stack: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(Error::config(format!(
                        "{what} `{path}` climbs above the guest root"
                    )));
                }
            }
            _ => stack.push(part),
        }
    }
    Ok(format!("/{}", stack.join("/")))
}
