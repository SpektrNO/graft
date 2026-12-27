/// Errors from registry pull, the content-addressable store, layer extract,
/// image config merge, and container preparation.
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

    #[error("layer blob {digest} is missing from the store")]
    MissingBlob { digest: String },

    #[error("containment error for `{path}`: {reason}")]
    Containment { path: String, reason: String },

    #[error("extract error: {reason}")]
    Extract { reason: String },

    #[error("config error: {reason}")]
    Config { reason: String },

    #[error("container error: {reason}")]
    Container { reason: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    pub(crate) fn containment(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Containment {
            path: path.into(),
            reason: reason.into(),
        }
    }

    pub(crate) fn extract(reason: impl Into<String>) -> Self {
        Self::Extract {
            reason: reason.into(),
        }
    }

    pub(crate) fn config(reason: impl Into<String>) -> Self {
        Self::Config {
            reason: reason.into(),
        }
    }

    pub(crate) fn container(reason: impl Into<String>) -> Self {
        Self::Container {
            reason: reason.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
