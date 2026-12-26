//! OCI registry, content store, layer extract, image config, and guest path policy.
//!
//! This crate stays free of ptrace so it can be unit-tested on a Linux host.

pub mod config;
pub mod digest;
pub mod error;
pub mod extract;
pub mod reference;
pub mod registry;
pub mod store;
pub mod vfs_policy;

pub use digest::Digest;
pub use error::Error;
pub use extract::{
    extract, extract_with_destination, layers_from_manifest, read_sidecar, ExtractResult,
    SidecarRecord,
};
pub use reference::ImageRef;
pub use registry::{pull, LayerDescriptor, PullOptions, PullResult};
pub use store::{default_store_root, Store};
