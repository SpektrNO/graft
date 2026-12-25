use sha2::{Digest as _, Sha256};

use crate::error::{Error, Result};

/// SHA-256 content digest (`sha256:` + 64 lowercase hex characters).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Digest {
    hex: String,
}

impl Digest {
    pub fn parse(input: &str) -> Result<Self> {
        let Some(hex) = input.strip_prefix("sha256:") else {
            return Err(Error::InvalidDigest {
                digest: input.to_string(),
                reason: "only sha256 digests are supported".to_string(),
            });
        };
        if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(Error::InvalidDigest {
                digest: input.to_string(),
                reason: "expected sha256: followed by 64 lowercase hex characters".to_string(),
            });
        }
        Ok(Self {
            hex: hex.to_string(),
        })
    }

    pub fn from_sha256_bytes(bytes: [u8; 32]) -> Self {
        Self {
            hex: hex_encode(&bytes),
        }
    }

    pub fn hash_bytes(bytes: &[u8]) -> Self {
        let digest = Sha256::digest(bytes);
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&digest);
        Self::from_sha256_bytes(arr)
    }

    pub fn hex(&self) -> &str {
        &self.hex
    }

    pub fn as_str(&self) -> String {
        format!("sha256:{}", self.hex)
    }
}

impl std::fmt::Display for Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sha256:{}", self.hex)
    }
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hasher() -> Sha256 {
    Sha256::new()
}

pub fn finish(hasher: Sha256) -> Digest {
    let digest = hasher.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&digest);
    Digest::from_sha256_bytes(arr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sha256() {
        let hex = "a".repeat(64);
        let d = Digest::parse(&format!("sha256:{hex}")).unwrap();
        assert_eq!(d.hex(), hex);
    }

    #[test]
    fn rejects_sha512_and_uppercase() {
        assert!(Digest::parse("sha512:abcd").is_err());
        let upper = format!("sha256:{}", "A".repeat(64));
        assert!(Digest::parse(&upper).is_err());
    }
}
