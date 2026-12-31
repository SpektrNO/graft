//! OCI registry, content store, layer extract, image config, and guest path policy.
//!
//! This crate stays free of ptrace so it can be unit-tested on a Linux host.

pub mod config;
pub mod container;
pub mod digest;
pub mod error;
pub mod extract;
pub mod reference;
pub mod registry;
pub mod runtime_path;
pub mod sidecar;
pub mod store;
pub mod vfs_policy;

pub use config::{
    load_image_config, merge_config, parse_bind, prepare_container, remove_container, Bind,
    HostContext, ImageConfig, MergedConfig, PreparedContainer, RunOptions,
};
pub use container::remove_container_id;
pub use digest::Digest;
pub use error::Error;
pub use extract::{
    extract, extract_with_destination, layers_from_manifest, read_sidecar, ExtractResult,
    SidecarRecord,
};
pub use reference::ImageRef;
pub use registry::{
    cached_image, pull, pull_and_record, LayerDescriptor, PullOptions, PullResult,
    RegistryCredentials,
};
pub use runtime_path::{BindSpec, Follow, ResolvedPath, RuntimePath};
pub use sidecar::{sidecar_key, SidecarIndex};
pub use store::{default_store_root, Store};
