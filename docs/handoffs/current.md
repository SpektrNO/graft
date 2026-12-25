# Handoff: Pull OCI / Docker Hub images for linux/arm64

**Status:** spec  
**Created:** 2026-12-25  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. This scaffold still has stub `registry.rs` and `store.rs`. Specs describe intended behavior; they do not claim those stubs already pull.

**Implementation is blocked** until the user answers the open questions in the last spec section. Do not guess product policy for store path, image-reference grammar, CLI surface, auth, retries, live-network verify, CA selection, or digest algorithms.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `oci-registry-pull` |
| Parent issue | #8 — https://github.com/SpektrNO/graft/issues/8 |
| Open tasks | `oci` (#10), `runtime` (#11), `backend` (#12), `cli` (#13), `verify` (#14), `docs` (#15) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #9. Close only that task when this handoff is accepted. Never close parent #8.

`create-feature-issues.sh` always emits `runtime`, `backend`, and `cli` tasks. This feature’s real code belongs in `oci-core`. See **Layer ownership** below.

## Intent

After this feature, `oci-core` can anonymously pull a `linux/arm64` image from Docker Hub or a generic OCI distribution registry, complete the bearer `WWW-Authenticate` challenge, and store digest-checked blobs (config, layers, and the resolved manifest) in a content-addressable directory. Unpack, run, and guest DNS stay later features.

## Goal

Give Graft the first Phase 1 slice: download the image graph that `alpine:latest` (and other public `linux/arm64` images) actually is — index or manifest, config blob, compressed layer blobs — and keep only bytes whose SHA-256 matches the digest that named them.

## Scope

In scope for this feature:

- Anonymous pull of `linux/arm64` only.
- Docker Hub (`registry-1.docker.io`, auth realm `https://auth.docker.io/token`) and a generic OCI distribution registry that speaks the same `/v2/` manifest and blob API.
- Bearer challenge from `WWW-Authenticate` **before** any other registry feature (no skip-auth “just fetch the manifest”).
- Resolve an image index / manifest list to `os=linux`, `architecture=arm64`, preferring `variant` `v8` or empty.
- Stream each blob to a temp file, hash while streaming, rename into `blobs/sha256/<hex>`.
- Reject a blob whose computed digest does not match the expected digest.
- Fail the pull when a layer media type names a compression other than gzip or zstd.
- Pull never compresses and never unpacks.
- Sync HTTP: `ureq` + `rustls`. Hash: `sha2`. JSON: `serde` + `serde_json`. Library errors: `thiserror`.
- TLS roots: Mozilla (`webpki-roots`) and/or Termux `$PREFIX/etc/tls/cert.pem`. Not `rustls-platform-verifier`. Not `/etc/ssl/certs`.
- DNS: `std::net` / bionic `getaddrinfo`. Do not hardcode `/etc/resolv.conf`.
- Host-testable `oci-core`: no ptrace, no Android-only syscalls in this crate.
- Content-addressable store layout used later by extract. The store is part of this feature; there is no separate backlog row for it.

Design sources:

- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) — Decisions 1 and 5, Section 3, Section 4.1, Phase 1 exit, Section 7 non-goals
- [docs/learn/oci-registry-pull.md](../learn/oci-registry-pull.md)
- [docs/learn/content-addressable-store.md](../learn/content-addressable-store.md)
- [docs/feature-backlog.md](../feature-backlog.md) row `oci-registry-pull`
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)

## Non-goals

- Image build, push, tag, delete, or a registry server.
- `dockerd`, Compose, CNI, or the Docker Engine API.
- Unpacking layers, whiteouts, sidecar metadata, or materializing a rootfs (`oci-layer-extract`).
- Merging image config with CLI flags, writing guest `resolv.conf` / `hosts` (`oci-runtime-spec`).
- Running a container (`proot-backend`, `cli-run`).
- `linux/amd64`, `linux/arm/v7`, qemu, or binfmt.
- Describing Graft as a security sandbox. Digest check is integrity of downloaded bytes, not isolation.
- Putting ptrace, `RuntimeSpec` execution, or backend selection in this feature.
- A new `docs/learn/` lesson file during spec. The two learn notes above already teach this slice. The `docs` task may refresh those notes if implementation details diverge; it must not invent a third lesson unless the user asks.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller asks `oci-core` to pull one image reference into a store root. Host tests call the library. A live CLI trigger exists only if the user answers the CLI open question with “ship `graft pull`”. |
| Inputs | Image reference (grammar is an **open question**). Store root path (`PathBuf`; default location and env override are an **open question**). Optional registry base URL for tests / generic OCI (see crate contract). Process environment that affects TLS (`PREFIX` on Termux) and DNS (`std::net`). |
| Outputs | On success: blobs under `<store>/blobs/sha256/<hex>` for the resolved manifest, the config, and every layer; a structured pull result naming the resolved manifest digest, config digest, layer digests, and layer media types. On failure: a typed error; no new blob renamed into `blobs/sha256/` for the failed object; temp file removed or left only under `<store>/tmp`. |
| Acceptance | See **Acceptance criteria**. Host tests with a fake registry are required. Whether verify also requires a live Docker Hub pull is an **open question**. |

### Locked pull sequence

Implement this order. Do not invent a parallel “fast path” that skips the challenge.

1. **Parse the reference** into registry host, repository name, and tag or digest. Grammar is unspecified in the plan — **open question**. Until that answer exists, host tests may pass an already-split `{registry, repository, reference}` so protocol tests do not depend on Docker Hub shorthand. A production parser still needs the user’s grammar.
2. **GET** `{scheme}://{registry}/v2/{repository}/manifests/{reference}` with `Accept` covering OCI and Docker schema 2 indexes and manifests:
   - `application/vnd.oci.image.index.v1+json`
   - `application/vnd.docker.distribution.manifest.list.v2+json`
   - `application/vnd.oci.image.manifest.v1+json`
   - `application/vnd.docker.distribution.manifest.v2+json`
3. **If the response is `401` with `WWW-Authenticate: Bearer`:** parse `realm`, `service`, and `scope`. `GET` the realm with those query parameters (anonymous: no username/password). Read JSON `token` (accept `access_token` if `token` is absent — Docker Hub returns `token`). Retry the original request with `Authorization: Bearer <token>`. A client that treats the first `401` as fatal cannot pull `library/alpine` from Docker Hub. Implement this challenge **before** blob download, index walking, or any other registry feature.
4. **If the authorized body is an index / manifest list:** select the descriptor whose `platform.os` is `linux` and `platform.architecture` is `arm64`, and whose `platform.variant` is `v8` or missing/empty. Reject `amd64`, `arm`, and any other pair. If no matching descriptor exists, fail. Then **GET** `/v2/{repository}/manifests/{selected-digest}` with manifest `Accept` types (not the index types only).
5. **If the authorized body is already an image manifest:** use it. Platform is confirmed from the config blob (`os` / `architecture`) after the config is stored; if that config is not `linux`/`arm64`, fail the pull. Do not keep a non-arm64 image “to try later”.
6. **Manifest bytes are content.** Hash the manifest response body. If the request used a digest reference, or the registry sent `Docker-Content-Digest`, the computed `sha256:…` must match; mismatch fails. Store the manifest blob at `blobs/sha256/<hex>` with the same temp-hash-rename path as any other blob. Remember the manifest digest even when the user asked for a tag (a tag moves; the digest does not).
7. **Config blob:** `GET /v2/{repository}/blobs/{config.digest}`, stream-hash-rename, reject mismatch. Parse JSON only after the digest matches. Require `os=linux` and `architecture=arm64`.
8. **Each layer blob, in manifest order:** inspect `mediaType` **before** treating the bytes as a usable layer. Accept gzip and zstd types listed under **Layer media types**. Unknown compression fails the pull. Then download with the same stream-hash-rename and digest check. Do not decompress during pull. Do not compress.
9. **Idempotent store:** if `blobs/sha256/<hex>` already exists, skip the download for that digest. Still require that a later extract can open that path. Re-hashing an existing blob on every pull is **not** required by the plan; do not add a full-store fsck in this feature.
10. **Success result** returns the resolved manifest digest, config digest, and the ordered layer list (`digest`, `mediaType`, `size` as given by the manifest).

Scheme: live Docker Hub and public registries use `https`. Host tests against a fake registry may use `http` on loopback so tests do not need TLS. Production pulls must not silently fall back from HTTPS to HTTP.

Blob and manifest `GET`s must follow HTTP redirects (`307`/`302` and similar). Docker Hub and many OCI registries redirect blob downloads to a CDN; a client that stops at the first redirect cannot finish the pull. Stay on HTTPS for production redirects. Do not log `Authorization` or bearer tokens when following a redirect. The exact hop limit may follow `ureq` defaults unless a later verify pull fails.

Docker Hub repository mapping (`alpine` → `library/alpine`, host `docker.io` → `registry-1.docker.io`) is part of image-reference grammar and stays an **open question**. Tests that talk to a fake registry pass the repository path the fake expects.

### Layer media types

Accept (gzip):

- `application/vnd.oci.image.layer.v1.tar+gzip`
- `application/vnd.docker.image.rootfs.diff.tar.gzip`

Accept (zstd):

- `application/vnd.oci.image.layer.v1.tar+zstd`

Fail the pull (unknown compression), including uncompressed tar and any other `+…` suffix:

- `application/vnd.oci.image.layer.v1.tar`
- `application/vnd.docker.image.rootfs.diff.tar`
- anything else

Nondistributable / foreign layer types fail the pull in this feature. The plan does not describe fetching layer URLs outside the registry blob API.

### Store layout

Under the caller-supplied store root:

```text
<store>/
  blobs/sha256/<64-hex>    # complete blobs only
  tmp/                     # in-progress downloads; same filesystem as blobs/
```

Rules from the store lesson and plan Section 4.1:

- Create the temp file under `<store>/tmp`, not under the process `/tmp`, so `rename` stays on one filesystem.
- Hash with `sha2::Sha256` while copying chunks from the HTTP body to the temp file. Do not buffer a whole layer in memory.
- Compare the full digest. A one-character difference is a mismatch.
- Rename into `blobs/sha256/<hex>` only after the digest matches. The filename is the hex only; the directory names the algorithm.
- On mismatch: do not rename; do not leave a file at the final blob path; return a digest-mismatch error.
- On other I/O or HTTP failure mid-stream: do not rename a partial file into `blobs/sha256/`.
- The store keeps compressed layers and config/manifest JSON. It does not unpack.

`fsync` before rename is not specified in the plan. Default for this feature: `rename` after a successful hash is enough; do not add an `fsync` policy unless the user asks. Temp cleanup on error is required so a failed pull does not accumulate unbounded junk; leftover files may remain under `tmp/` only if the process is killed.

Default store root on device (plan example: Termux private storage such as `~/.local/share/<tool>/`) and any env override are **open questions**. `/sdcard` is the wrong place (often `noexec`, not app-private) — that negative is locked; the positive default path is not.

### TLS and DNS (runner process)

- HTTP client: `ureq` with `rustls`. No `reqwest`, no Tokio, no `openssl` / `native-tls`.
- CA material the process can read: Mozilla roots via `webpki-roots`, and/or Termux `$PREFIX/etc/tls/cert.pem`. Which source wins when both exist is an **open question**.
- Do not use `rustls-platform-verifier`. Do not look for `/etc/ssl/certs`.
- Name resolution uses `std::net` (bionic `getaddrinfo` on Android). Do not ship a resolver that only reads `/etc/resolv.conf`.
- Guest DNS files are out of scope (`oci-runtime-spec`).

### Platform selection details

When walking an index:

| Entry | Result |
|-------|--------|
| `linux` / `arm64` / variant `v8` | candidate |
| `linux` / `arm64` / variant missing or `""` | candidate |
| `linux` / `arm64` / any other variant (`v7`, `v6`, …) | ignore |
| any other `os` or `architecture` | ignore |

If both a `v8` entry and an empty-variant entry exist, which one wins is **not** stated in the plan. Flag as an **open question**. If exactly one candidate exists, select it. If zero candidates exist, fail with a platform error.

Do not select by manifest list order alone when a platform object is present. If a descriptor has no `platform` object, ignore it for selection (cannot prove it is `linux/arm64`).

### Auth scope of this feature

Locked: anonymous bearer challenge. Private / authenticated pulls (username, password, `docker login` files, PATs) are an **open question**. Until answered, a `401` whose challenge is not a usable Bearer realm, or a token request that fails, is a pull error. Do not add a credential store in this feature unless the user expands scope.

## Errors

Library errors use `thiserror` in `oci-core`. Do not use `anyhow` in this crate.

Every failure below is observable in host tests. Messages should name the reference or digest when known. Do not log bearer tokens.

| Condition | Expected result |
|-----------|-----------------|
| First response `401` without a Bearer `WWW-Authenticate` the client can parse | Auth error; no blob stored |
| Token realm HTTP failure or JSON without a token field | Auth error |
| Authorized manifest `404` | Not-found error |
| Index has no `linux/arm64` (`v8` or empty variant) | Platform error |
| Config `os`/`architecture` is not `linux`/`arm64` | Platform error |
| Computed SHA-256 ≠ expected digest | Digest mismatch; temp not renamed |
| Layer media type not gzip or zstd | Unsupported compression; pull fails |
| Manifest JSON missing `config` or `layers` | Manifest error |
| HTTP / DNS / TLS failure | Transport error |
| Blob or manifest `GET` redirected and the redirect cannot be followed | Transport error; no partial blob renamed into `blobs/sha256/` |
| Store I/O failure | Store error |
| Unknown digest algorithm (not `sha256`) | See digest-algorithm **open question**; until answered, fail rather than invent `sha512` support |

Retry and timeout policy (counts, backoff, connect/read timeouts) is unspecified — **open question**. Until answered, a single attempt with `ureq` defaults is acceptable for the first implementation **only after** the user confirms that, or the implementer records the chosen defaults in the handoff Deviations section after asking. Prefer asking first.

## Crate contract

`oci-core` stays free of ptrace. `runtime-api` does not grow pull types in this feature: `RuntimeSpec` is the prepared rootfs invocation, which does not exist until extract and config merge.

Exact Rust names may vary; the fields below must exist so later features can pull without reading HTTP details.

### `oci_core::store`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| Store root | `PathBuf` | caller | Required argument. Default path is an open question and must not be hard-coded as the only way to construct a store. |
| `blobs/sha256/<hex>` | file path | digest | Hex is lowercase `[0-9a-f]{64}` if the algorithm question is answered “sha256 only”. |
| `tmp/` | directory | store | Same filesystem as `blobs/`. |
| open blob by digest | read path or `File` | extract later | Extract will read layers from this store. |
| digest newtype | `sha256:` + hex, or algorithm + hex | manifest / blob name | Parse and compare full digest strings. |

### `oci_core::registry`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| pull request | reference + store + optional registry base URL | caller / tests | Fake registry injects base URL. Live Docker Hub uses the well-known host once grammar is decided. |
| pull result | manifest digest, config digest, `Vec` of `{digest, mediaType, size}` | registry + store | Ordered as in the manifest. |
| bearer challenge | internal | `WWW-Authenticate` | Not a public CLI flag. |
| TLS / DNS | process-wide client setup | Decision 1 | One place to load CA roots; tests may disable TLS on loopback HTTP. |

`config.rs`, `extract.rs`, and `vfs_policy.rs` stay stubs. Do not parse `Entrypoint` / `Cmd` here beyond reading `os` and `architecture` from the config blob for the platform check.

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change. Leave `RuntimeSpec` / `RuntimeBackend` as they are. |
| `backend-proot` | No change. Stub `exec` stays. |
| `backend-ptrace` | No change. |
| `cli` (`graft`) | Open question. If the user says this feature is library-only, leave the scaffold (`--help` works; other invocations exit 1). If the user says ship `graft pull`, the CLI parses a reference, calls `oci-core`, prints the manifest digest, and exits 0/1. `cli-run` still owns `graft run` and “pull if needed”. |

## Acceptance criteria

Host (`cargo test -p oci-core` and `cargo test --workspace`) must cover at least:

1. **Bearer challenge:** fake registry returns `401` + `WWW-Authenticate: Bearer realm=…,service=…,scope=…` on the first manifest GET. Client fetches the realm, retries with `Authorization: Bearer`, then succeeds. A client that stops at the first `401` fails this test.
2. **Index selection:** index with `linux/amd64`, `linux/arm64` variant `v8`, and `linux/arm/v7` selects the `arm64` `v8` manifest and downloads that manifest’s blobs only.
3. **Empty variant:** index whose only arm64 entry has missing or empty `variant` is accepted.
4. **No arm64:** index with only `amd64` fails; store gains no layer blobs for that pull.
5. **Digest match:** blob body hashes to the manifest digest; file appears at `blobs/sha256/<hex>`; temp name is gone.
6. **Digest mismatch:** body hash differs by one hex character from the expected digest; pull fails; `blobs/sha256/` has no new file for that digest.
7. **Stream path:** download writes through a temp file under the store, not by renaming an unchecked HTTP body onto the final path. (Test by mismatch + absence of the final path, as in the store lesson exercise 3.)
8. **Unknown compression:** manifest layer `mediaType` that is neither gzip nor zstd fails the pull.
9. **Gzip and zstd accepted:** manifests whose layers use the accepted gzip and zstd media types succeed at the pull layer (bytes stored compressed; no unpack).
9a. **Redirect follow:** fake registry answers a blob `GET` with `307` (or `302`) to another URL that serves the bytes. The client follows the redirect, hashes the final body, and stores the blob.
10. **Existing blob skip:** second pull of the same digest does not require the fake registry to serve that blob body again if the file is already present (optional optimization the lesson describes; if implemented, test it).
11. **No ptrace:** `oci-core` still builds and tests on the Linux host with no `backend-ptrace` dependency.
12. **Workspace:** `cargo build --workspace` and `cargo test --workspace` succeed. CLI stub behavior stays unless the CLI open question adds `graft pull`.

Phase 1 exit on a device (pull `alpine:latest`, run `sh`, `apk add`, DNS, TLS fetch, `-v` bind) is **not** this feature’s exit. This feature only has to make the pull half of that story possible.

Live Docker Hub `library/alpine` from the host or phone: **open question** for the `verify` task. Host tests with a fake registry are required either way, so CI does not depend on Docker Hub availability unless the user says otherwise.

## How this fits Phase 1

Wave P1 order: `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run`.

This feature produces digest-checked compressed blobs and a resolved manifest digest. Extract later reads those layer blobs, decompresses gzip/zstd, and unpacks. Runtime-spec later reads the config blob (`Entrypoint`, `Cmd`, `Env`, `WorkingDir`). `cli-run` later pulls if the image is missing, then prepares a rootfs.

Plan Section 4.1 is fully this feature. Plan Section 4.2’s sentence “Unknown compression fails the pull” is enforced here at media-type check time; actual decompress stays in extract. Phase 1 exit unit tests named in the plan (whiteout order, symlink-escape extract, config merge) belong to later features. The digest-mismatch unit test belongs here.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #10 | **Implement.** `crates/oci-core` registry + store + host tests. Add workspace deps: `ureq`, `rustls`, `webpki-roots` (if that CA path is chosen), `sha2`, `serde`, `serde_json`, `thiserror`. |
| `runtime` | #11 | **No code.** Close as skipped: pull does not change `RuntimeSpec`. |
| `backend` | #12 | **No code.** Close as skipped: pull does not exec `proot` or ptrace. |
| `cli` | #13 | **Depends on open question.** Library-only → skip and leave the scaffold. `graft pull` → implement a thin CLI over `oci-core`. |
| `verify` | #14 | **Run** workspace build/test and the acceptance list. Live network pull only if the user requires it. |
| `docs` | #15 | **Update** README if new commands or test instructions appear; point the backlog Spec column at this handoff when the feature later completes. Do not mark the backlog ✅ during spec. Do not describe Graft as a sandbox. Learn notes already exist; update them only if the implemented protocol lesson would otherwise be wrong. |

## Teaching (spec-level)

Instructional material for this feature already lives in the repo. Implementation should preserve these ideas so a later reader can match code to the notes. Do not add a new lesson file during spec.

**OCI registry (Rust, HTTP, OS).** An image is a graph of digests, not a tarball with a tag. Tags move. Manifests name config and layers by digest. Docker Hub’s first response is often `401` plus `WWW-Authenticate: Bearer realm=…`; anonymous pull still does that round trip, then retries with `Authorization: Bearer`. In Rust this is a synchronous state machine (`ureq`), not an async runtime. On Android the process must resolve names through `std::net` (bionic / netd) and trust a CA bundle the app can read.

**Content-addressable store (hashing, filesystems).** SHA-256 names the bytes. Stream the body: read a chunk, `Sha256::update`, write the chunk. `rename` from `<store>/tmp` to `blobs/sha256/<hex>` publishes a complete file; writing the final path in place would let a crash look like a finished blob. Same digest, same path: a second pull can reuse the file. The store does not unpack.

**What not to teach as security.** Matching a digest means the bytes are the bytes that were named. It does not make a guest image trustworthy, and Graft is not a sandbox.

Exercises already written: tag vs digest, platform pick, hand-run bearer challenge, reject a wrong digest, same bytes same name, reject before rename, temp file on the same filesystem. Keep implementation behavior aligned with those checks.

## Touchpoints

- Likely edits: `crates/oci-core/Cargo.toml`, `crates/oci-core/src/lib.rs`, `crates/oci-core/src/registry.rs`, `crates/oci-core/src/store.rs`, new modules under `oci-core` if the implementer splits HTTP vs digest vs manifest parse, `Cargo.lock`, host tests under `crates/oci-core`.
- CLI / README only if `graft pull` is approved.
- Host tests vs device tests: protocol, digest, store, platform, and compression tests run on the Linux host against a fake registry. Termux DNS and CA files matter for a real device pull; that device check is Phase 1 exit territory unless verify is told to require a phone pull now.
- Must not contradict README workspace boundaries: `oci-core` stays free of ptrace.

Current stubs (do not pretend they work):

- `crates/oci-core/src/registry.rs` — comment only
- `crates/oci-core/src/store.rs` — comment only
- `crates/cli` — scaffold; runner not implemented

## Out of scope

- Layer extract, whiteouts, contained paths, sidecar, hard-link clone
- Runtime spec merge, guest `resolv.conf` / `hosts`, default binds
- `proot` invocation and native ptrace
- `graft run`, `--backend`, `selftest`
- Authenticated pulls, unless the user expands scope in the open questions
- Cross-compile / 16 KB linker flags (`ops-android-build`)
- Marking `oci-registry-pull` implemented or ✅ in the backlog

## Open questions (answer before implementation)

Do not silently decide these. Implementation waits on the user.

1. **Store root default path and env override.** Plan example is Termux private storage such as `~/.local/share/<tool>/`. What exact default directory name? Which env var overrides it (`GRAFT_STORE` or other)? Host-test default vs phone default?
2. **Image-reference grammar.** Accepted forms: `alpine`, `alpine:latest`, `library/alpine:latest`, `docker.io/library/alpine:latest`, `registry.example.com/repo:tag`, digest pins `name@sha256:…`, explicit `--registry`? Map `docker.io` to `registry-1.docker.io`? Map a single-segment name to `library/<name>` on Docker Hub only?
3. **CLI surface.** Does this feature ship `graft pull <ref>`, or only the `oci-core` library, with `cli-run` pulling later if needed?
4. **Authenticated / private pulls.** Anonymous only for this slice, or username/password / token flags now?
5. **Retry / timeout policy.** Retry counts, backoff, connect timeout, read timeout, and whether `429` / `5xx` retry.
6. **Verify network.** Is a live Docker Hub (or other public registry) pull required for this feature’s `verify` task, or are host tests with a fake registry sufficient until Phase 1 device exit?
7. **CA bundle when both exist.** If Mozilla `webpki-roots` and Termux `$PREFIX/etc/tls/cert.pem` are both available, use one, the other, or the union?
8. **Digest-algorithm scope.** SHA-256 only (fail on `sha512:`), or accept other OCI algorithms?
9. **Arm64 variant tie-break.** If an index lists both `linux/arm64` `v8` and `linux/arm64` with empty variant, which descriptor wins?
10. **Uncompressed layers.** Plan says gzip and zstd; unknown compression fails the pull. Confirm that uncompressed `…tar` media types fail here (this spec’s default reading) rather than being stored for extract.

Also unspecified, lower risk if the user wants implementer defaults recorded as deviations: `User-Agent` string; HTTP redirect limit for blob GETs (registries often `307` to a CDN); whether to send `Docker Hub` `scope=repository:…:pull` when the `401` omits `scope`.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

-

### Verification

- [ ] How tested
- [ ] What remains manual (including device checks)

### Deviations from spec

- None / list with rationale

### Follow-ups

-

---

## Handoff summary

- Implement anonymous `linux/arm64` pull in `oci-core` only: bearer challenge first, index → arm64 (`v8` or empty), stream-hash-rename into `blobs/sha256/<hex>`, reject digest mismatch and unknown layer compression.
- Locked stack: `ureq` + `rustls`, `sha2`, `serde`/`serde_json`; TLS Mozilla roots or Termux `cert.pem`; DNS via `std::net`; no ptrace in `oci-core`; Graft is not a sandbox.
- `runtime` and `backend` tasks are skips. `cli` depends on whether `graft pull` ships. Extract, unpack, and `graft run` stay later features.
- Host tests with a fake registry are mandatory, including following blob redirects; live Docker Hub verify is an open question.
- **Do not implement until the open questions above are answered** (store path, reference grammar, CLI, auth, retries, live verify, CA choice, digest algorithms, variant tie-break, uncompressed layers).
