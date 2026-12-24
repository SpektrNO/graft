//! Contract between the CLI and a runtime backend.
//!
//! Types match the Graft design plan. Backends are not implemented in this scaffold.

use std::path::PathBuf;

/// Host path bound into the guest at `guest`.
#[derive(Debug, Clone)]
pub struct BindMount {
    pub host: PathBuf,
    pub guest: String,
}

/// Prepared container invocation.
#[derive(Debug, Clone)]
pub struct RuntimeSpec {
    pub rootfs: PathBuf,
    pub entrypoint_argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub binds: Vec<BindMount>,
    pub fake_root: bool,
    pub meta_db: Option<PathBuf>,
}

/// Executes a prepared [`RuntimeSpec`].
pub trait RuntimeBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String>;
}
