//! Termux `proot` backend. Stub — does not invoke `proot`.

use runtime_api::{RuntimeBackend, RuntimeSpec};

/// Phase 1 backend that will exec Termux `proot`.
#[derive(Debug, Default)]
pub struct ProotBackend;

impl RuntimeBackend for ProotBackend {
    fn exec(&self, _spec: &RuntimeSpec) -> Result<i32, String> {
        Err("backend-proot is a scaffold stub".into())
    }
}
