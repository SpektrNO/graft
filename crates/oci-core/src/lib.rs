//! OCI registry, content store, layer extract, image config, and guest path policy.
//!
//! This crate stays free of ptrace so it can be unit-tested on a Linux host.
//! The modules below are stubs until the matching backlog features land.

pub mod config;
pub mod extract;
pub mod registry;
pub mod store;
pub mod vfs_policy;
