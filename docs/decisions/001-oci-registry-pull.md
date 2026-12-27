# 001 — Anonymous linux/arm64 registry pull

## Context

`oci-registry-pull` is the first Phase 1 slice. The design plan locked the protocol (bearer challenge, `linux/arm64`, stream-hash-rename) but left product policy open: store path, image-reference grammar, CLI surface, auth, retries, verify network, CA choice, digest algorithms, arm64 variant tie-break, and uncompressed layers.

Those questions were answered on 2026-12-25 so the library could land without guessing.

## Decision

- Pull is a library API in `oci-core`: `oci_core::pull(reference, &PullOptions)`. This slice left the `graft` CLI a scaffold. `cli-run` later added pull-if-needed; see [ADR 005](005-cli-run.md).
- Default store root is `~/.local/share/graft`, overridden by `GRAFT_STORE`. Callers may still pass an explicit path. `/sdcard` is not a store root.
- Image references follow Docker-style grammar, including Hub shorthand (`alpine` → `registry-1.docker.io/library/alpine:latest`) and `name@sha256:…` pins.
- Authentication is anonymous bearer only. [ADR 006](006-registry-credentials.md) later added optional credentials.
- HTTP uses `ureq` 3.2.1 + rustls, one attempt, `ureq` timeouts. Digest algorithm is SHA-256 only.
- TLS trusts the union of Mozilla roots (`webpki-root-certs`) and Termux `$PREFIX/etc/tls/cert.pem` when that file exists. `rustls-platform-verifier` and `/etc/ssl/certs` are not used.
- If an index lists both `linux/arm64` `v8` and an empty variant, `v8` wins.
- Uncompressed layer media types fail the pull. gzip and zstd layers are stored compressed.
- Host verification is a fake registry. Live Docker Hub is not required for this feature’s exit.

## Alternatives considered

- Ship `graft pull` in this slice. Rejected so `cli-run` remains the user-facing pull path.
- Mozilla roots only, or Termux `cert.pem` only. Union keeps desktop HTTPS working and still honors Termux’s CA file when present.
- Accept uncompressed layers for later extract. Rejected: unknown compression fails the pull.

## Consequences

Extract reads `blobs/sha256/<hex>` from the same store. Callers use `default_store_root()` or pass a path. `graft run` uses `default_store_root()` ([ADR 005](005-cli-run.md)). Device pulls still need a phone for Termux DNS and CA files; host tests do not contact Docker Hub.

Graft remains a compatibility shim. Matching a digest checks downloaded bytes; it is not isolation.
