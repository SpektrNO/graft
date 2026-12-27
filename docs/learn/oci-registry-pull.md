# OCI registry pull

## What this feature is

Before Graft can run `alpine:latest`, it has to download that image. An OCI registry is an HTTPS server that stores images as JSON documents and binary blobs. The runner asks for a manifest, then downloads every blob the manifest names.

Docker Hub is the registry most people mean by `alpine:latest`. The same HTTP API, with small differences in media types, is the OCI distribution API. Graft’s first registry feature is an anonymous pull of `linux/arm64` only. Image build, push, and a daemon are out of scope.

`crates/oci-core/src/registry.rs` implements the pull, anonymous by default. [Registry credentials](registry-credentials.md) covers private images. The design is in plan Section 4.1 and Section 5 (HTTP with `ureq` + `rustls`, hash with `sha2`). Backlog id: `oci-registry-pull`. Product defaults are in [docs/decisions/001-oci-registry-pull.md](../decisions/001-oci-registry-pull.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `oci-core`, module `registry` |
| Plan | Section 4.1 Registry; Decision 5 (crates and Docker Hub bearer challenge) |
| Status | Implemented for `linux/arm64` pull. Host tests use a fake registry. |

Pulls from the runner itself run on the phone, because Android DNS and TLS are part of the supported host. The HTTP ideas below can be practiced on a normal Linux machine.

## Concepts

### An image is a graph of digests

A tag such as `alpine:latest` is a movable name. The registry returns a **manifest** (or an **index** of manifests). The manifest lists:

- a **config** blob: JSON with `Entrypoint`, `Cmd`, `Env`, `WorkingDir`, and the layer order
- one or more **layer** blobs: compressed tar archives

Each blob is named by a digest, usually `sha256:` plus 64 hex characters. The digest is the name. If the bytes change, the name changes.

An **index** (also called a manifest list) points at one manifest per platform. Graft must choose `os = linux`, `architecture = arm64`, preferring variant `v8` or an empty variant. It must not pull an `amd64` image and hope to run it. There is no qemu in this project.

### The bearer challenge

Many registries answer the first request with `401 Unauthorized` and a header:

```text
WWW-Authenticate: Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:library/alpine:pull"
```

The client then asks that realm for a token and retries with:

```text
Authorization: Bearer <token>
```

Anonymous pull still needs this round trip. A client that treats the first `401` as a hard failure cannot pull `alpine` from Docker Hub.

### Stream, hash, then accept

The plan downloads a blob to a temporary file, hashes the bytes while they arrive, and keeps the file only if the digest matches. A mismatch means the download is rejected. Trusting `Content-Length` or the tag name is not enough.

Compression of a layer is a property of the blob’s media type. Phase 1 accepts gzip and zstd. An unknown compression fails the pull. The pull path never compresses; zstd is decode-only (`ruzstd` in the plan).

### TLS and DNS on the supported host

On a Linux desktop, the system resolver and CA store usually work. On Termux, the runner should use `std::net` DNS (bionic goes through Android’s netd) and a CA bundle the process can read: Mozilla roots, or Termux’s `$PREFIX/etc/tls/cert.pem`. A resolver that only reads `/etc/resolv.conf` fails on Android. This is a host fact for the runner process. Guest DNS is a separate file written later; see [image config and runtime spec](image-config-and-runtime-spec.md).

## Example you can run on a Linux host

This uses the public registry API. It does not install Graft. It needs network access.

```bash
# 1. The first manifest request is often a challenge, not the manifest.
curl -sI "https://registry-1.docker.io/v2/library/alpine/manifests/latest" | tr -d '\r' | grep -iE 'HTTP/|WWW-Authenticate|Docker-Content-Digest'

# 2. Ask the realm for a pull token, then fetch the index.
TOKEN=$(curl -s "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/alpine:pull" | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])')
curl -s -H "Authorization: Bearer $TOKEN" \
  -H "Accept: application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json" \
  "https://registry-1.docker.io/v2/library/alpine/manifests/latest" \
  | python3 -c 'import json,sys; idx=json.load(sys.stdin);
print("mediaType", idx.get("mediaType"));
[print(m["digest"], m.get("platform")) for m in idx.get("manifests", []) if m.get("platform",{}).get("architecture")=="arm64" and m.get("platform",{}).get("os")=="linux"]'
```

You should see a `401` (or a redirect to the auth flow) on the bare request, then one or more `linux/arm64` digests in the index.

Fetch the arm64 manifest itself by replacing `latest` with the digest you printed:

```bash
ARM=$(curl -s -H "Authorization: Bearer $TOKEN" \
  -H "Accept: application/vnd.oci.image.index.v1+json,application/vnd.docker.distribution.manifest.list.v2+json" \
  "https://registry-1.docker.io/v2/library/alpine/manifests/latest" \
  | python3 -c 'import json,sys; idx=json.load(sys.stdin)
print(next(m["digest"] for m in idx["manifests"] if m.get("platform",{}).get("os")=="linux" and m.get("platform",{}).get("architecture")=="arm64" and m.get("platform",{}).get("variant","") in ("","v8")))')
curl -s -H "Authorization: Bearer $TOKEN" \
  -H "Accept: application/vnd.oci.image.manifest.v1+json,application/vnd.docker.distribution.manifest.v2+json" \
  "https://registry-1.docker.io/v2/library/alpine/manifests/$ARM" \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print("config", m["config"]["digest"]);
[print("layer", l["digest"], l["mediaType"], l["size"]) for l in m["layers"]]'
```

The layer media type tells you gzip versus zstd. The digest is what the store will use as the filename. See [content-addressable store](content-addressable-store.md).

**Needs an Android phone** for the real Graft pull: Termux DNS, the CA file, and writing blobs under app-private storage. A desktop pull of the same JSON is still the right way to learn the protocol.

## Exercises

### 1. Tag versus digest

Explain why Graft should remember the manifest digest after a pull of `alpine:latest`, even though the user typed a tag.

**Check.** A tag can move to a new manifest. The digest names one manifest. Later layers and the unpacked tree are tied to that digest.

### 2. Pick the platform

Given an index with `linux/amd64`, `linux/arm64` variant `v8`, and `linux/arm/v7`, which entry does Graft select, and why are the other two rejected?

**Check.** Select `linux/arm64` `v8`. The project runs aarch64 Android and does not emulate other CPUs. `amd64` and `arm/v7` are different machines.

### 3. Complete the challenge by hand

Using `curl`, perform the `401` → token → authorized manifest request for `library/alpine`. Save the response headers. Confirm the authorized response is not `401`.

**Check.** The second manifest response status is `200`. The body is JSON. If you send the token only as a query string on the registry URL, that is not what the `Authorization: Bearer` header does; the header is the retry the plan requires.

### 4. Reject a wrong digest

Download any small blob to `/tmp/blob`. Compute `sha256sum`. Compare it with a digest you invent by changing one hex character. Write the comparison in a few lines of Python or Rust that exits non-zero on mismatch.

**Check.** Equal digests exit 0. A one-character change exits non-zero. Graft’s pull must do this comparison before the blob is renamed into the store.

### 5. Read the pull client

Open `crates/oci-core/src/registry.rs`. What happens on the first `401` from a registry?

**Check.** The client parses `WWW-Authenticate: Bearer`, fetches a token from the realm, and retries with `Authorization: Bearer`. Host tests live in `crates/oci-core/tests/pull.rs` and run with `cargo test -p oci-core`.

## Safety note

These exercises read public registry metadata and public blobs. They do not need a registry password. Do not put tokens in the Graft repository.
