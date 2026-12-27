# Handoff: Unpack gzip and zstd layers with contained paths, whiteouts, and sidecar metadata

**Status:** done  
**Created:** 2026-12-26  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `extract.rs` and extract-time `vfs_policy.rs` now unpack gzip/zstd layers. `config.rs` remains a stub.

The six open decisions were locked to the recommended defaults before implementation. See **Open decisions** and [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md).

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `oci-layer-extract` |
| Parent issue | #16 — https://github.com/SpektrNO/graft/issues/16 |
| Open tasks | Implementation complete. Tasks #17–#23 closed. Parent #16 stays open until the PR merges. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #17. Close only that task when this handoff is accepted. Never close parent #16.

`create-feature-issues.sh` always emits `runtime`, `backend`, and `cli` tasks. This feature’s real code belongs in `oci-core`. See **Layer ownership** below.

## Intent

After this feature, `oci-core` can read compressed layer blobs already stored by pull, decompress gzip or zstd, and merge those layers into one contained rootfs plus a sidecar that records ownership and device nodes the app UID cannot apply. Runtime fake-root, `graft run`, and guest execution stay later features.

## Goal

Give Graft the second Phase 1 slice: turn digest-checked gzip/zstd layer blobs into one unpacked tree per image digest, with whiteouts applied in layer order, every write and delete kept inside the destination root, and metadata the filesystem cannot store written beside that tree.

## Scope

In scope for this feature:

- Library extract in `oci-core`. Read layer blobs from the existing content-addressable store (`Store::open_blob` / `blobs/sha256/<hex>`). Do not re-download. Do not unpack during pull.
- Decompress gzip and zstd, then read tar entries. Planned crates: `tar`, `flate2` with the `rust_backend`, `ruzstd` (decode only). No C zlib, no C zstd.
- Apply layers bottom to top. For each layer: apply that layer’s whiteouts to the tree built so far, then unpack that layer’s files on top.
- Contained paths: resolve every tar name inside the destination root. Reject `..` after normalization when the result leaves the root. Do not rely on string prefix checks alone.
- Create parent directories without traversing a symlink that leaves the root. The sequence `usr -> /data/...` then write `usr/passwd` must fail the extract.
- Whiteouts use the same containment rule. `.wh.<name>` removes `<name>` inside the root only. `.wh..wh..opq` clears prior children of that directory only. A whiteout must not follow a symlink out of the tree. Whiteout marker files are not left in the guest tree.
- Hard-link targets in the tar must name a file that already exists inside the root. A hard link that would escape the root fails the extract.
- Absolute symlink *targets* may be stored (`/bin/sh` → `/bin/busybox`). Extract must not open or traverse those targets as host paths.
- Metadata: apply mode bits the app UID is allowed to set. Attempt `chown`; when it fails, record uid, gid, and mode in the sidecar. Skip device nodes and record them. Skip xattrs that fail.
- Sidecar: custom length-prefixed binary, version byte, written atomically (temp file, then rename). Not SQLite. Not `bincode` unless a format break is later accepted.
- Materialize one unpacked tree per image (resolved manifest) digest under the same store root as blobs. `/sdcard` is not a rootfs location.
- Host-testable `oci-core`: no ptrace. Extract-time containment helpers may live in `vfs_policy`. Runtime bind matching and guest `ELOOP` resolution stay later features.
- Library errors: `thiserror` in `oci-core`.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) row `oci-layer-extract`
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) — Decision 5 (tar/gzip/zstd/sidecar), Section 2 (store location), Section 4.2, Phase 1 unit tests, Section 7 non-goals
- [docs/learn/layer-extract-and-whiteouts.md](../learn/layer-extract-and-whiteouts.md)
- [docs/learn/fake-root-and-sidecar-metadata.md](../learn/fake-root-and-sidecar-metadata.md) — extract records metadata; runtime fake-root is `ptrace-fake-root`
- [docs/learn/content-addressable-store.md](../learn/content-addressable-store.md) — store keeps compressed layers; extract reads blobs
- [docs/decisions/001-oci-registry-pull.md](../decisions/001-oci-registry-pull.md) and [docs/handoffs/archive/2026-12-25-oci-registry-pull.md](archive/2026-12-25-oci-registry-pull.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)

## Non-goals

- Registry pull, digest re-check of already-stored blobs as a store fsck, or changing pull media-type policy (already locked: gzip/zstd stored compressed; uncompressed fails the pull).
- Merging image `Entrypoint` / `Cmd` / `Env` / `WorkingDir`, writing guest `resolv.conf` / `hosts`, or default binds (`oci-runtime-spec`).
- Running a container (`proot-backend`, `cli-run`).
- Runtime fake-root, sidecar `stat` patch, `chown` / `mknod` emulation (`ptrace-fake-root`). Extract only records.
- Full guest path policy: bind longest-prefix match, dirfd resolution, follow vs nofollow last component (`ptrace-path-slice`, `ptrace-vfs`).
- Writable container copy and hard-link clone of an unpacked tree onto a per-container directory. Plan Section 4.2 mentions clone-after-probe; that belongs with prepare/run, not this unpack slice. Do not hard-link onto shared storage.
- `linux/amd64`, qemu, binfmt.
- Describing Graft as a security sandbox. Contained extract is path policy for a compatibility shim, not isolation.
- Putting ptrace, `RuntimeSpec` execution, or backend selection in this feature.
- A `graft extract` CLI command. Pull was library-only; `cli-run` later pulls if needed and prepares a rootfs.
- Marking the backlog ✅ or `oci-layer-extract` implemented during spec.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller asks `oci-core` to unpack one already-pulled image into the store. Host tests call the library with fixture tars (plain, gzip, or zstd) and a temp store/destination. This feature is library-only: the `graft` CLI stays a scaffold. |
| Inputs | Store root (`PathBuf`). Ordered layer list: digest + media type, as in `PullResult.layers` (manifest order, bottom to top). Image digest used as the unpacked-tree key: the resolved manifest digest from pull. Optional explicit destination for tests. Process identity is the current UID/GID (Termux app user on device). |
| Outputs | On success: one rootfs directory for that image digest, plus a sidecar file recording uid/gid/mode and skipped device nodes. Whiteout names absent. On failure: a typed error; no published complete tree for that digest; no writes or deletes outside the destination root. |
| Acceptance | See **Acceptance criteria**. Host tests with fixture archives are required and sufficient for `verify`. |

### Locked extract sequence

Implement this order. Do not unpack layers in reverse, and do not apply every whiteout after every layer has been unpacked.

1. **Resolve inputs.** Open the store. Require every layer blob to exist at `blobs/sha256/<hex>`. Missing blob fails extract. Media type must be one of the gzip or zstd types accepted by pull; any other type fails extract (unknown compression). Do not treat uncompressed tar as success.
2. **Prepare destination.** Create an empty destination root for this image digest (see **Store layout**). Tests may pass a temp destination. Do not unpack onto `/sdcard`.
3. **For each layer, bottom to top:**
   1. Open the blob and wrap a streaming decoder: gzip (`flate2` rust backend) or zstd (`ruzstd`). Do not buffer a whole uncompressed layer in memory if the tar reader can stream.
   2. Read tar entries. Collect this layer’s whiteout markers and apply them to the **current** tree before creating this layer’s non-whiteout files. Whiteout application uses the containment rules below.
   3. Unpack this layer’s remaining entries (files, directories, symlinks, hard links, metadata) on top of the tree.
   4. Do not leave `.wh.*` or `.wh..wh..opq` names in the destination.
4. **Sidecar.** After all layers succeed, write the sidecar atomically beside the tree. A crash must not leave a truncated sidecar at the final path.
5. **Publish.** The unpacked tree for that image digest is complete only after layers and sidecar succeed. Prefer unpacking into a temp directory under the store and renaming into place so a failed extract does not look like a finished rootfs.

A file added in layer 1, whiteout’d in layer 2, and added again in layer 3 must be present after the merge. A file whiteout’d in the last layer must be absent.

### Layer media types (extract)

Accept and decompress:

- gzip: `application/vnd.oci.image.layer.v1.tar+gzip`, `application/vnd.docker.image.rootfs.diff.tar.gzip`
- zstd: `application/vnd.oci.image.layer.v1.tar+zstd`

Fail extract for uncompressed tar types and any other `mediaType`, matching pull.

### Tar names and containment

For each entry name (and each hard-link `linkname`, and each whiteout target):

1. Treat the name as relative to the archive / destination root. Leading `./` is normal and must be accepted after normalization.
2. Reject a name that is absolute (`/etc/passwd`) or that normalizes outside the destination root (`../outside`, `etc/../../outside`).
3. `.` and an internal `..` that stays inside the root are allowed (`etc/./hostname`, `foo/../etc/hostname`).
4. Join to the destination root only after the relative name is known to stay inside.
5. When creating parents or writing a child, do not use a host `open`/`create` that follows a symlink out of the tree.
6. A string prefix check (`path.starts_with(root)`) is not sufficient.

**Parent symlinks (extract rule, matching plan Section 4.2):**

- Never follow a symlink target as a host path. Absolute targets such as `/bin/busybox` or `/data/...` must not be opened on the host during extract.
- If a parent component is a symlink whose traversal would leave the destination root, fail the extract. The plan’s case: layer plants `usr -> /data/...`, then writes `usr/passwd` → extract fails; nothing is written to host `/data/...`.
- Relative symlink parents that stay inside the root (typical merged-`/usr`: `bin -> usr/bin`) must be resolvable inside the destination so common `linux/arm64` images unpack. Resolve those parents component-wise inside the root; do not call host APIs that interpret the target as an absolute host path.
- If `etc` is a symlink to somewhere outside the root, applying `.wh.passwd` or `.wh..wh..opq` under `etc` must fail the extract.
- Cap symlink follows during this extract-time walk so a loop cannot hang the unpacker. Exact `ELOOP` number is not specified; a small fixed cap (for example 40) is enough. Runtime guest `ELOOP` policy stays with later `vfs_policy` work.

**Absolute symlink entries:** create the symlink node with the tar target bytes unchanged. Do not `stat` or `open` the target on the host to “verify” it.

**Directories vs files:** if a later layer replaces a path, follow normal overlay behavior: unpacking a file over a directory (or the reverse) replaces the previous node inside the root. Containment still applies.

### Whiteouts

OCI / AUFS-style markers in the layer tar:

| Marker | Effect |
|--------|--------|
| `<dir>/.wh.<name>` | Remove `<dir>/<name>` from the tree built by **lower** layers, inside the root only. If the name is absent, the whiteout is a no-op. |
| `<dir>/.wh..wh..opq` | Opaque directory: remove every child of `<dir>` that came from lower layers. Keep `<dir>` itself. Children unpacked later from **this same layer** remain. |

Rules:

- Apply whiteouts of layer N to the tree as it exists **before** unpacking layer N’s non-whiteout entries.
- A whiteout in the same layer as a replacement file: whiteout first, then unpack, so the same-layer file wins.
- Whiteout files and opaque markers are not guest-visible names after extract.
- Removing a directory whiteout removes that directory tree inside the root only.
- Whiteout paths use the same containment and parent-symlink rules as ordinary entries.

### Hard links

- Tar type hard link: create a hard link at the contained destination to the contained `linkname` target.
- The target must already exist inside the destination root as a regular file (or another hard-linkable non-directory node the tar names). 
- Reject absolute `linkname`, `linkname` that normalizes outside the root, and any target path whose parent walk would follow a symlink out of the tree.
- Do not create a hard link to a host path outside the destination.

### Entry types

| Tar type | Extract action |
|----------|----------------|
| Regular file | Create parents under containment; write bytes; apply allowed mode bits. |
| Directory | Create under containment; apply allowed mode bits. |
| Symlink | Create the link; store target unchanged; do not follow. |
| Hard link | Contained hard link as above. |
| Character / block device | Do not `mknod`. Record type, major, minor, uid, gid, mode, and guest path in the sidecar. |
| FIFO | Skip creating the node if the host cannot; record in the sidecar if skipped. If the host allows `mkfifo` as the app user, creating it is allowed. |
| Socket | Do not create a host socket in the rootfs; skip. Recording is optional; Phase 1 guests do not need extract-time sockets. |
| PAX / GNU metadata headers | Consume as tar metadata; do not create guest files from header entries. |

Unknown or unsupported entry types fail the extract rather than silently dropping a file the guest needs. Device nodes are the explicit skip-and-record case from the plan.

### Metadata and sidecar

The unpacking process runs as the current user (Termux app UID on device). It is not root.

- Apply permission bits the process is allowed to set (`chmod` / create mode).
- Attempt `chown` to the tar uid/gid. On success, a sidecar record is still allowed but not required for that path. On failure (`EPERM` or equivalent), record uid, gid, and mode for that guest path.
- Always record enough for a later fake-root `stat` to recover image uid/gid/mode for files extract created. Recommended: record uid, gid, and mode for every created file, directory, symlink, and hard link, even when `chown` succeeds on a privileged host. That keeps host tests and device behavior aligned.
- Skip xattrs that fail to apply (`ENOTSUP`, `EPERM`, `EOPNOTSUPP`). Do not fail the extract solely because an xattr cannot be stored. Successful xattr apply is allowed; this feature does not require xattr round-trip tests.
- Guest paths in the sidecar are relative to the rootfs, using `/` separators, no leading slash (example: `etc/hostname`). The empty path may denote the rootfs directory itself if its metadata is recorded.

Sidecar encoding (plan Decision 5; exact bytes are a **recommended default**, see Open decisions):

```text
byte 0:     version = 1
then records until EOF:
  u32 LE    payload length
  payload:  length-prefixed UTF-8 guest path, then kind-specific fields
```

Recommended record kinds for version 1:

- kind `1` inode: `u32 uid`, `u32 gid`, `u32 mode` (tar mode bits)
- kind `2` device: `u32 uid`, `u32 gid`, `u32 mode`, `u8 dev_type` (`c` or `b`), `u32 major`, `u32 minor`

Write to a temp file in the same directory as the final sidecar, then `rename`. Readers of a later feature must see either no sidecar or a complete version-1 file.

Phase 1 `proot -0` and Phase 2 sidecar `stat` patch consume this file later. This feature only writes it. `RuntimeSpec.meta_db` already exists; populating it is `oci-runtime-spec` / `cli-run`.

### Store layout

Pull already created:

```text
<store>/
  blobs/sha256/<64-hex>
  tmp/
```

Extract adds unpacked images under the same store root. **Recommended default** (confirm if the user wants different names):

```text
<store>/
  blobs/sha256/<hex>
  tmp/
  images/sha256/<manifest-hex>/
    rootfs/          # merged tree
    meta             # sidecar, versioned binary
```

- Key the tree by the resolved **manifest** digest, not by tag. A tag can move; the digest does not.
- Extract reads layers from `blobs/sha256/`. It does not copy compressed blobs into `images/`.
- Temp unpack directories live under `<store>/tmp/` so rename stays on one filesystem.
- Default store root remains `~/.local/share/graft`, override `GRAFT_STORE`. Callers may pass an explicit store root. Host tests use a temp directory.
- Idempotent extract: if `images/sha256/<manifest-hex>/rootfs` and `meta` already exist as a complete pair, returning those paths without re-unpacking is allowed. Re-hashing every blob on extract is not required.

### How extract obtains the layer list

Pull already returns `PullResult { manifest_digest, config_digest, layers }`. Extract must also work after process restart, when only the store remains.

Recommended library shape:

- `extract` takes the store, the manifest digest, and the ordered `LayerDescriptor` list (digest + media type).
- A helper may reload the stored manifest blob (`blobs/sha256/<manifest-hex>`) and parse `layers[]` so callers need not keep `PullResult` in memory. Parsing `Entrypoint` / `Cmd` stays out of scope (`config.rs` remains a stub except if a tiny layers-only parse is required to reload the list).

Do not contact the registry from extract.

## Errors

Library errors use `thiserror` in `oci-core`. Do not use `anyhow` in this crate. Extend `Error`; keep existing pull/store variants.

Every failure below is observable in host tests. Messages should name the digest or tar path when known.

| Condition | Expected result |
|-----------|-----------------|
| Layer blob missing from the store | Store / not-found error; no published rootfs |
| Media type not gzip or zstd | Unsupported compression; extract fails |
| gzip/zstd stream corrupt or truncated | Extract error; no published rootfs |
| Tar name or hard-link target escapes the root after normalization | Containment error; nothing written outside the destination |
| Parent symlink leaves the root, or whiteout applied through such a symlink | Containment error; extract fails |
| Hard-link target missing or outside the root | Containment error |
| Absolute tar entry name | Containment error |
| Sidecar or destination I/O failure | Store / I/O error |
| Unsupported tar entry type that is not an explicit skip | Extract error |

On any extract failure: do not publish a complete `rootfs` + `meta` pair for that digest. Remove or leave incomplete work only under `<store>/tmp/`.

## Crate contract

`oci-core` stays free of ptrace. `runtime-api` does not grow extract types in this feature. `RuntimeSpec.rootfs` and `RuntimeSpec.meta_db` stay as they are until `oci-runtime-spec` fills them.

Exact Rust names may vary; the fields below must exist so `cli-run` can prepare a rootfs without reading tar internals.

### `oci_core::extract`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| extract request | store + manifest digest + ordered layers | caller / tests | Layers are bottom to top, same order as `PullResult.layers`. |
| destination override | optional `PathBuf` | tests | Production uses the store layout above. |
| extract result | `rootfs: PathBuf`, `meta_db: PathBuf`, `manifest_digest` | extract | Paths a later runtime spec can copy into `RuntimeSpec`. |
| decompress | gzip / zstd by media type | layer descriptor | Streaming; no whole-layer requirement. |
| whiteout apply | internal | tar names | Not a public CLI flag. |

### `oci_core::vfs_policy`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| contained join / normalize | root + relative tar name → path inside root or error | extract | Reject escape after `.` / `..` normalization. Not a string-prefix check alone. |
| parent walk | destination root + relative path | extract | Resolve relative in-root symlink parents; fail if traversal would leave the root; never follow absolute symlink targets as host paths. |
| runtime bind resolver | — | later features | Do **not** implement bind matching, dirfd rules, or ptrace scratch paths in this feature. Leave those for `ptrace-path-slice` / `ptrace-vfs`. A stub remainder is acceptable if extract helpers are real. |

### `oci_core::store`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `open_blob` | existing | pull feature | Extract reads compressed layers here. |
| unpacked image paths | recommended `images/sha256/<manifest-hex>/` | this feature | Add helpers if useful; do not change blob ingest semantics. |

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change. Leave `RuntimeSpec` / `RuntimeBackend` as they are. |
| `backend-proot` | No change. Stub `exec` stays. |
| `backend-ptrace` | No change. |
| `cli` (`graft`) | Library-only. Leave the scaffold (`--help` works; `run` stub stays). `cli-run` owns prepare + exec. |
| `config.rs` | Stays a stub. Do not merge image config in this feature. |

## Acceptance criteria

Host (`cargo test -p oci-core` and `cargo test --workspace`) must cover at least:

1. **Gzip layer:** a gzip-compressed tar blob unpacks a regular file into the destination; contents match.
2. **Zstd layer:** a zstd-compressed tar blob unpacks the same way.
3. **Unknown compression:** a layer whose media type is uncompressed tar (or any non-gzip/zstd type) fails extract.
4. **Whiteout order:** layer A adds `etc/motd`; layer B contains `etc/.wh.motd`; layer C adds `etc/motd` again. After merge, `etc/motd` exists with C’s contents. After A then B only, `etc/motd` is absent. `.wh.motd` is not present in the rootfs.
5. **Opaque directory:** lower layers create `var/cache/a` and `var/cache/b`. Next layer contains `var/cache/.wh..wh..opq` and `var/cache/c`. After merge, `var/cache` contains `c` and does not contain `a`, `b`, or `.wh..wh..opq`.
6. **Whiteout of missing name:** `.wh.absent` for a name that does not exist is success and creates no guest file named `.wh.absent`.
7. **Normalization accept:** `etc/./hostname` and `foo/../etc/hostname` unpack to `etc/hostname` inside the root.
8. **Normalization reject:** `../outside`, `etc/../../outside`, and `/etc/passwd` fail extract; a sibling directory outside the destination gains no new file.
9. **Symlink escape:** a layer creates `usr` as a symlink to a directory **outside** the destination (absolute host path such as the plan’s `/data/...` stand-in under the test temp dir), then writes `usr/passwd`. Extract fails. The outside directory does not contain `passwd`.
10. **Whiteout through escaping symlink:** `etc` is a symlink outside the root; the layer contains `etc/.wh.passwd` or `etc/.wh..wh..opq`. Extract fails. Files outside the root are not deleted.
11. **Absolute symlink stored, not followed:** tar contains `bin/sh` → `/bin/busybox`. After extract, `bin/sh` is a symlink with that target. Extract does not require host `/bin/busybox` to exist and does not replace the symlink with a copy of a host file.
12. **Relative in-root symlink parent:** lower layer creates directory `usr/bin` and symlink `bin -> usr/bin`. Upper layer writes `bin/tool`. Extract succeeds and `usr/bin/tool` exists. This keeps merged-`/usr` images unpackable.
13. **Hard-link inside root:** tar hard-links `b` to existing `a` inside the archive; both names exist in the rootfs and share content.
14. **Hard-link escape:** tar hard-link `linkname` is `../outside` or an absolute path outside the root. Extract fails. No hard link is created to a file outside the destination.
15. **Sidecar recorded:** after unpacking a file whose tar header has uid 0 / gid 0, the sidecar exists, starts with version byte `1`, and a test reader (or documented decode) can recover that path’s uid, gid, and mode. Device-node entries in the tar do not appear as host device files; they appear in the sidecar.
16. **Mode bits:** a tar file with mode `0755` is executable by the current user after extract when the filesystem allows that chmod.
17. **Missing blob:** extract of a digest that is not in `blobs/sha256/` fails.
18. **No ptrace:** `oci-core` still builds and tests on the Linux host with no `backend-ptrace` dependency.
19. **Workspace:** `cargo build --workspace` and `cargo test --workspace` succeed. CLI stub behavior stays (`graft --help` works; existing `run` stub unchanged).
20. **Pull still green:** existing `cargo test -p oci-core` pull/store tests continue to pass. Extract does not decompress during pull.

Phase 1 exit on a device (pull `alpine:latest`, run `sh`, `apk add`, DNS, TLS fetch, `-v` bind) is **not** this feature’s exit. This feature only has to make the unpack half of that story possible.

Live unpack of a Docker Hub `alpine` image is **not** required for `verify`. Fixture tars on the host are required and sufficient. A phone check that the tree can live on Termux private storage remains Phase 1 device territory unless verify is told to require it.

## How this fits Phase 1

Wave P1 order: `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run`.

This feature consumes compressed blobs and layer media types from pull. Runtime-spec later points `RuntimeSpec.rootfs` at the unpacked tree and `meta_db` at the sidecar. `cli-run` later pulls if needed, extracts, merges config, and execs.

Plan Section 4.2 is this feature, except the last sentences about a **container writable copy** and hard-link clone, which wait for prepare/run. Plan Section 4.1 stays in pull: unknown compression already fails the pull; extract still decompresses and still rejects a bad media type if asked. Phase 1 unit tests named in the plan: whiteout order, opaque directories, symlink-escape extract, and hard-link escape belong here. Config and env merge belong to `oci-runtime-spec`. Digest mismatch belonged to pull.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #18 | **Implement.** Real extract and extract-time `vfs_policy` live in `crates/oci-core`. Add workspace deps as needed: `tar`, `flate2` (`rust_backend`), `ruzstd`. Host tests in `oci-core`. |
| `runtime` | #19 | **Likely skip.** Extract does not change `RuntimeSpec`. Close as skipped unless extract truly requires a runtime-api change (it should not). Do not invent `RuntimeSpec` work. |
| `backend` | #20 | **Likely skip.** Extract does not exec `proot` or ptrace. |
| `cli` | #21 | **Likely skip.** Library-only; leave the `graft` scaffold. Do not invent a `graft extract` command. |
| `verify` | #22 | **Run** workspace build/test and the acceptance list, especially whiteout order, opaque dirs, symlink-escape, and hard-link escape. |
| `docs` | #23 | **Update** README/learn/`docs/` as needed (test commands, extract entrypoint, store layout). Point lasting decisions at a short ADR if on-disk layout or sidecar bytes are locked at implement time. Do not mark the backlog ✅ during spec. Do not describe Graft as a sandbox. Learn notes already exist; update them only if implementation would otherwise make the lesson wrong. |

## Teaching (spec-level)

Instructional material for this feature already lives in the repo. Implementation should preserve these ideas so a later reader can match code to the notes. Do not add a new lesson file during spec.

**Layers (tar, compression, order).** An image is a stack of compressed tar archives. Graft decompresses gzip or zstd, then applies layers bottom to top. Whiteouts hide names from lower layers; they are not a rewrite of the lower tar. Order is the feature: whiteout then unpack, per layer.

**Containment (paths, symlinks, hard links).** A layer is untrusted input. Normalize `.` and `..`, keep the result inside the destination root, and do not follow a parent symlink out of the tree. Absolute symlink targets are guest data: store them, do not open them as host paths. Hard-link targets must already live inside the root.

**Sidecar (Android app UID).** The process can usually set mode bits and often cannot `chown` to uid 0 or `mknod`. Record what the filesystem cannot store. Runtime fake-root is a later feature; extract only writes the record. Graft is a compatibility shim, not a sandbox and not a root exploit.

**What not to teach as security.** Contained extract stops a tar from writing beside the rootfs during unpack. It does not isolate a running guest.

Exercises already written: whiteout order, opaque directory, reject escape by normalization, symlink parent, stub vs planned tests. Keep implementation behavior aligned with those checks. The learn note’s Python prefix check is the first half of the rule; parent-symlink refusal is the second half.

## Touchpoints

- Likely edits: `crates/oci-core/Cargo.toml`, `crates/oci-core/src/lib.rs`, `crates/oci-core/src/extract.rs`, `crates/oci-core/src/vfs_policy.rs`, `crates/oci-core/src/error.rs`, `crates/oci-core/src/store.rs` (layout helpers only), `Cargo.lock`, host tests under `crates/oci-core`.
- `config.rs` stays a stub.
- Host tests vs device tests: whiteouts, containment, hard links, gzip/zstd, and sidecar run on the Linux host with fixture archives. Termux private-storage unpack and later execute-from-rootfs need a phone; that is Phase 1 exit unless verify is told otherwise. Do not unpack onto `/sdcard`.
- Must not contradict README workspace boundaries: `oci-core` stays free of ptrace.

Current stubs (do not pretend they work):

- `crates/oci-core/src/extract.rs` — comment only
- `crates/oci-core/src/vfs_policy.rs` — comment only
- `crates/oci-core/src/config.rs` — comment only
- `crates/cli` — scaffold; runner not implemented
- Pull and store **are** implemented: `pull`, `Store::open_blob`, `PullResult.layers`

## Out of scope

- Runtime spec merge, guest `resolv.conf` / `hosts`, default binds
- `proot` invocation and native ptrace
- `graft run`, `--backend`, `selftest`
- Fake-root credential presentation and sidecar `stat` patch
- Container writable copy / hard-link clone probe
- Cross-compile / 16 KB linker flags (`ops-android-build`)
- Marking `oci-layer-extract` implemented or ✅ in the backlog
- Authenticated pulls, store fsck, re-download

## Open decisions

These are not fully specified by the backlog, README, plan, or learn notes. Recommended defaults are in the behavior spec so implementation can proceed. Change them only with user confirmation, because Phase 2 and `cli-run` will read the paths and sidecar bytes.

1. **Unpacked tree path under the store.** Plan: one unpacked tree per image digest, under private storage. Recommended: `<store>/images/sha256/<manifest-hex>/{rootfs,meta}`.
2. **Sidecar v1 record layout.** Plan: length-prefixed binary, version byte, atomic write. Recommended encoding is in **Metadata and sidecar**. Lock the bytes in an ADR during `docs` if implementation keeps that layout.
3. **Absolute parent symlink.** Plan example requires fail for `usr -> /data/...` then `usr/passwd`. Recommended: fail when a parent symlink target is absolute (do not remap `/data` into the rootfs; do not follow it as a host path). Relative in-root parents (`bin -> usr/bin`) are resolved inside the root. If a real `linux/arm64` image uses absolute intra-image parent links (`bin -> /usr/bin`), revisit toward guest-root remapping that still cannot write outside the destination.
4. **Always record inode metadata vs only on failed `chown`.** Plan: record when `chown` fails. Recommended: record uid/gid/mode for every created node so host tests on a rootful CI user still produce a sidecar Phase 2 can read.
5. **Reload layers from the stored manifest.** Recommended: yes, so extract works after restart without a live pull.
6. **FIFO / socket tar entries.** Plan names device nodes. Recommended: record devices; create FIFOs only if the host allows; skip sockets.

Library-only (no `graft extract`) follows the pull ADR and `cli-run` ownership; treat that as locked unless the user asks for a CLI.

---

## Implementation result

### Changes

- `oci_core::extract` / `extract_with_destination` decompress gzip (`flate2` rust backend) and zstd (`ruzstd`), apply layers bottom to top (whiteouts, then unpack), and publish `<store>/images/sha256/<manifest-hex>/{rootfs,meta}`.
- `layers_from_manifest` reloads `layers[]` from the stored manifest blob. Pull still stores compressed layers and does not unpack.
- Extract-time `vfs_policy` normalizes tar names, walks parents without following absolute symlink targets as host paths, resolves relative in-root parents, and caps symlink follows at 40.
- Sidecar v1 is written atomically. Inode uid/gid/mode are always recorded. Device nodes are recorded and not created. FIFOs are created only if `mkfifo` succeeds. Sockets are skipped.
- Host tests live in `crates/oci-core/tests/extract.rs`. `runtime-api`, backends, and the `graft` CLI were not changed.

### Verification

- [x] How tested: `cargo test -p oci-core` (extract fixtures plus existing pull/store tests); `cargo build --workspace`; `cargo test --workspace`; `cargo run -p graft -- --help`. Acceptance covered gzip, zstd, unknown compression, whiteout order, opaque dirs, missing whiteout, normalization accept/reject, symlink escape, whiteout through escaping symlink, absolute symlink stored, relative in-root parent, hard-link inside/escape, sidecar + devices, mode bits, missing blob.
- [x] What remains manual: Termux private-storage unpack and later execute-from-rootfs (Phase 1 device exit). Live Alpine unpack is not required.

### Deviations from spec

- Xattrs are not applied. The spec allows skipping failed xattrs and does not require round-trip tests.
- Socket entries are skipped without a sidecar record (recording was optional).
- Directory permission bits from tar are applied after all layers so a restrictive mode cannot block later unpack writes.

### Follow-ups

- `oci-runtime-spec` should copy extract `rootfs` / `meta_db` into `RuntimeSpec`.
- If a real `linux/arm64` image uses absolute intra-image parent links (`bin -> /usr/bin`), revisit guest-root remapping that still cannot write outside the destination.
- Runtime fake-root (`ptrace-fake-root`) consumes sidecar v1.

---

## Handoff summary

- Implement contained gzip/zstd layer extract in `oci-core` only: read compressed blobs from the store, apply layers bottom to top (whiteouts, then unpack), keep every write/delete inside the destination root, store absolute symlink targets without following them as host paths.
- Record sidecar metadata (uid/gid/mode, skipped device nodes) as a versioned length-prefixed binary written atomically. Runtime fake-root is a later feature. `oci-core` stays free of ptrace. Contained extract is path policy, not a sandbox.
- `oci` #18 owns the code. `runtime` #19 / `backend` #20 / `cli` #21 are likely skips. `verify` #22 must host-test whiteout order, opaque dirs, symlink-escape, and hard-link escape. `docs` #23 updates README/learn as needed and must not mark the backlog ✅ during spec.
- Host fixture tests are mandatory; live Alpine unpack and device execute are not this feature’s exit.
- Confirm open decisions on store paths, sidecar bytes, and absolute parent-symlink policy if the recommended defaults should change before `oci` publishes those layouts.
