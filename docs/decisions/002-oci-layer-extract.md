# 002 — Contained layer extract, store layout, and sidecar v1

## Context

`oci-layer-extract` unpacks gzip and zstd blobs already stored by pull. The plan locked containment, whiteout order, and a versioned sidecar, but left on-disk names and exact sidecar bytes open. Those paths and bytes are what later `cli-run` and fake-root `stat` will read, so they were locked at implement time.

## Decision

- Extract is a library API in `oci-core`: `oci_core::extract(store, manifest_digest, layers)`. Callers may reload `layers[]` from the stored manifest blob with `layers_from_manifest`. The `graft` CLI stays a scaffold; there is no `graft extract`.
- One unpacked tree per resolved **manifest** digest:
  ```text
  <store>/images/sha256/<manifest-hex>/
    rootfs/
    meta
  ```
  Compressed blobs stay in `blobs/sha256/`. Temp unpack work lives under `<store>/tmp/` so rename stays on one filesystem. A complete pair is published only after layers and sidecar succeed. If `rootfs` and `meta` already exist, extract returns those paths without re-unpacking.
- Containment is path policy for a compatibility shim, not isolation. Absolute parent symlink targets fail extract and are never opened as host paths. Relative in-root parents (`bin -> usr/bin`) are resolved inside the destination. Absolute symlink *entries* are stored unchanged and not followed.
- Sidecar v1 is a custom binary file written atomically (temp file, then rename):
  ```text
  byte 0:     version = 1
  then records until EOF:
    u32 LE    payload length
    payload:
      u32 LE  guest-path byte length
      UTF-8   guest path (relative, `/` separators, no leading slash; empty path = rootfs)
      u8      kind
      kind 1 inode:  u32 LE uid, gid, mode
      kind 2 device: u32 LE uid, gid, mode; u8 dev_type (`c` or `b`); u32 LE major, minor
  ```
- Extract always records inode uid/gid/mode for created files, directories, symlinks, hard links, and skipped FIFOs, even when host `chown` succeeds. Device nodes are not created; they are recorded as kind 2. FIFOs are created with `mkfifo` only when the host allows it. Sockets are skipped and not recorded.
- Host verification uses fixture tars. Live Alpine unpack and device execute are later Phase 1 work.

## Alternatives considered

- Key the tree by tag. Rejected: a tag can move; the manifest digest does not.
- Record inode metadata only when `chown` fails. Rejected: a rootful host test would then write a sidecar Phase 2 could not read the same way as Termux.
- Remap absolute parent links such as `bin -> /usr/bin` into the rootfs. Deferred: current `linux/arm64` merged-`/usr` images that use relative parents unpack; absolute parent links fail until a guest-root remap that still cannot write outside the destination is specified.
- SQLite or `bincode` for the sidecar. Rejected by the plan unless a format break is later accepted.

## Consequences

`images/sha256/<manifest-hex>/{rootfs,meta}` is the shared source for each container’s own copy, and `RuntimeSpec.rootfs` and `meta_db` point at that copy (see [003-oci-runtime-spec.md](003-oci-runtime-spec.md)). Phase 2 fake-root must read sidecar v1 as specified above. Runtime bind matching and guest `ELOOP` policy stay later `vfs_policy` work.

Graft remains a compatibility shim. Contained extract stops a tar from writing beside the rootfs during unpack. It does not isolate a running guest.
