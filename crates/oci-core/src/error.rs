/// Errors from registry pull and the content-addressable store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid image reference `{reference}`: {reason}")]
    InvalidReference { reference: String, reason: String },

    #[error("invalid digest `{digest}`: {reason}")]
    InvalidDigest { digest: String, reason: String },

    #[error("authentication failed for `{reference}`: {reason}")]
    Auth { reference: String, reason: String },

    #[error("`{reference}` was not found")]
    NotFound { reference: String },

    #[error("no linux/arm64 image for `{reference}`: {reason}")]
    Platform { reference: String, reason: String },

    #[error("digest mismatch for {expected}: computed {actual}")]
    DigestMismatch { expected: String, actual: String },

    #[error("unsupported layer media type `{media_type}`")]
    UnsupportedCompression { media_type: String },

    #[error("invalid manifest for `{reference}`: {reason}")]
    Manifest { reference: String, reason: String },

    #[error("transport error for `{reference}`: {reason}")]
    Transport { reference: String, reason: String },

    #[error("store error: {0}")]
    Store(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
