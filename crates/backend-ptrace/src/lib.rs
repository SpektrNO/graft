//! Native aarch64 ptrace backend. Stub — does not trace a child.
//!
//! Unsafe ptrace wrappers belong in [`sys`] only. The other modules are empty
//! placeholders matching the design-plan layout.

pub mod elf;
pub mod mem;
pub mod procfs;
pub mod scratch;
pub mod seccomp;
pub mod sys;
pub mod syscalls;
pub mod tracer;

use runtime_api::{RuntimeBackend, RuntimeSpec};

/// Phase 2 backend that will rewrite guest syscalls with ptrace.
#[derive(Debug, Default)]
pub struct PtraceBackend;

impl RuntimeBackend for PtraceBackend {
    fn exec(&self, _spec: &RuntimeSpec) -> Result<i32, String> {
        Err("backend-ptrace is a scaffold stub".into())
    }
}
