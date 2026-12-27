//! Map an `oci-core` prepared container onto the backend contract.

use oci_core::PreparedContainer;
use runtime_api::{BindMount, RuntimeSpec};

/// Copy every runtime field of `container` into a [`RuntimeSpec`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn to_runtime_spec(container: PreparedContainer) -> RuntimeSpec {
    RuntimeSpec {
        rootfs: container.rootfs,
        entrypoint_argv: container.entrypoint_argv,
        env: container.env,
        cwd: container.cwd,
        binds: container
            .binds
            .into_iter()
            .map(|bind| BindMount {
                host: bind.host,
                guest: bind.guest,
            })
            .collect(),
        fake_root: container.fake_root,
        meta_db: Some(container.meta_db),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use oci_core::{Bind, Digest};

    use super::*;

    fn prepared(fake_root: bool) -> PreparedContainer {
        let dir = PathBuf::from("/store/containers/1-2-3");
        PreparedContainer {
            id: "1-2-3".to_string(),
            rootfs: dir.join("rootfs"),
            meta_db: dir.join("meta"),
            dir,
            manifest_digest: Digest::hash_bytes(b"manifest"),
            entrypoint_argv: vec!["/bin/sh".to_string(), "-l".to_string()],
            env: vec![("HOME".to_string(), "/root".to_string())],
            cwd: "/root".to_string(),
            binds: vec![Bind {
                host: PathBuf::from("/dev/null"),
                guest: "/dev/null".to_string(),
            }],
            fake_root,
        }
    }

    #[test]
    fn copies_every_field() {
        for fake_root in [true, false] {
            let container = prepared(fake_root);
            let spec = to_runtime_spec(container.clone());
            assert_eq!(spec.rootfs, container.rootfs);
            assert_eq!(spec.entrypoint_argv, container.entrypoint_argv);
            assert_eq!(spec.env, container.env);
            assert_eq!(spec.cwd, container.cwd);
            assert_eq!(spec.binds.len(), 1);
            assert_eq!(spec.binds[0].host, container.binds[0].host);
            assert_eq!(spec.binds[0].guest, container.binds[0].guest);
            assert_eq!(spec.fake_root, fake_root);
            assert_eq!(spec.meta_db, Some(container.meta_db));
        }
    }
}
