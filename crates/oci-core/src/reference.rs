use crate::digest::Digest;
use crate::error::{Error, Result};

pub const DOCKER_HUB_REGISTRY: &str = "registry-1.docker.io";

/// Parsed image reference: registry host, repository path, and tag or digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageRef {
    pub registry: String,
    pub repository: String,
    pub reference: String,
}

impl ImageRef {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        if input.is_empty() {
            return Err(invalid(input, "reference is empty"));
        }
        if input.contains("://") {
            return Err(invalid(
                input,
                "scheme prefixes are not part of an image reference",
            ));
        }

        let (name, digest) = match input.split_once('@') {
            Some((name, digest)) => {
                if name.contains('@') || digest.is_empty() {
                    return Err(invalid(input, "malformed digest pin"));
                }
                (name, Some(Digest::parse(digest)?.as_str()))
            }
            None => (input, None),
        };

        let (registry, remainder) = split_registry(name);
        let (repository, tag) = split_tag(&remainder, input)?;
        if repository.is_empty() || repository.starts_with('/') || repository.ends_with('/') {
            return Err(invalid(input, "repository name is empty or malformed"));
        }

        let docker_hub = is_docker_hub(&registry);
        let registry = if docker_hub {
            DOCKER_HUB_REGISTRY.to_string()
        } else {
            registry
        };
        let repository = if docker_hub && !repository.contains('/') {
            format!("library/{repository}")
        } else {
            repository
        };

        let reference = digest.unwrap_or(tag);
        Ok(Self {
            registry,
            repository,
            reference,
        })
    }

    pub fn display_name(&self) -> String {
        format!("{}/{}:{}", self.registry, self.repository, self.reference)
    }
}

fn split_registry(name: &str) -> (String, String) {
    match name.split_once('/') {
        Some((first, rest)) if is_registry_host(first) => (first.to_string(), rest.to_string()),
        _ => ("docker.io".to_string(), name.to_string()),
    }
}

/// Normalize a registry host the way [`ImageRef::parse`] does.
pub(crate) fn normalize_registry(host: &str) -> Option<String> {
    let malformed = host.is_empty()
        || !is_registry_host(host)
        || host
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#' | '\\'));
    if malformed {
        return None;
    }
    Some(if is_docker_hub(host) {
        DOCKER_HUB_REGISTRY.to_string()
    } else {
        host.to_string()
    })
}

fn is_registry_host(first: &str) -> bool {
    first == "localhost" || first.contains('.') || first.contains(':')
}

pub(crate) fn is_docker_hub(registry: &str) -> bool {
    matches!(
        registry,
        "docker.io" | "index.docker.io" | "registry-1.docker.io"
    )
}

fn split_tag(remainder: &str, original: &str) -> Result<(String, String)> {
    if let Some((repo, tag)) = remainder.rsplit_once(':') {
        if !tag.contains('/') {
            if repo.is_empty() || tag.is_empty() {
                return Err(invalid(original, "tag is empty"));
            }
            return Ok((repo.to_string(), tag.to_string()));
        }
    }
    Ok((remainder.to_string(), "latest".to_string()))
}

fn invalid(reference: &str, reason: &str) -> Error {
    Error::InvalidReference {
        reference: reference.to_string(),
        reason: reason.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_hub_shorthand() {
        let r = ImageRef::parse("alpine").unwrap();
        assert_eq!(r.registry, DOCKER_HUB_REGISTRY);
        assert_eq!(r.repository, "library/alpine");
        assert_eq!(r.reference, "latest");

        let r = ImageRef::parse("alpine:3.20").unwrap();
        assert_eq!(r.repository, "library/alpine");
        assert_eq!(r.reference, "3.20");
    }

    #[test]
    fn explicit_hub_and_generic() {
        let r = ImageRef::parse("docker.io/library/alpine:latest").unwrap();
        assert_eq!(r.registry, DOCKER_HUB_REGISTRY);
        assert_eq!(r.repository, "library/alpine");

        let r = ImageRef::parse("ghcr.io/org/app:v1").unwrap();
        assert_eq!(r.registry, "ghcr.io");
        assert_eq!(r.repository, "org/app");
        assert_eq!(r.reference, "v1");
    }

    #[test]
    fn digest_pin() {
        let hex = "b".repeat(64);
        let r = ImageRef::parse(&format!("alpine@sha256:{hex}")).unwrap();
        assert_eq!(r.repository, "library/alpine");
        assert_eq!(r.reference, format!("sha256:{hex}"));
    }
}
