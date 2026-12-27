# Graft

Userspace OCI container runner for unrooted Android (Termux, aarch64). Graft pulls `linux/arm64` images, unpacks them under Termux private storage, and runs them without root.

`oci-core` can anonymously pull a `linux/arm64` image into a content-addressable store, unpack gzip or zstd layers into one contained rootfs plus a sidecar, and prepare a per-container copy with merged image config and guest DNS files. `proot` and the native ptrace backend are still stubs. The `graft` CLI is still a scaffold.

Graft is a compatibility shim, not a security sandbox. Containers share Android’s network namespace. v1 targets F-Droid or GitHub Termux (`targetSdkVersion` 28). Play Store Termux is out of scope until that host decision is reopened.

## Workspace

```text
crates/
  oci-core/          Registry, store, layer extract, image config, vfs_policy
  runtime-api/       RuntimeSpec and RuntimeBackend
  backend-proot/     Termux proot backend
  backend-ptrace/    Native aarch64 ptrace rewriter
  cli/               `graft` binary
docs/
  oci-android-runner-plan.md
  learn/               Learning notes with exercises
  feature-backlog.md
  feature-completed.md
  github-workflow.md
  handoffs/
scripts/             Issue sync and feature completion
```

`oci-core` and path policy stay free of ptrace so they can be unit-tested on a Linux host. Anything that talks to a tracee is tested on the phone.

Learning notes: [docs/learn/README.md](docs/learn/README.md). Design plan: [docs/oci-android-runner-plan.md](docs/oci-android-runner-plan.md).

## Prerequisites

- Rust stable (`cargo`, `rustc`)
- [GitHub CLI](https://cli.github.com/) (`gh`) for the issue workflow (optional while scaffolding)

Android device builds will target `aarch64-linux-android`. That target is not required to compile or host-test `oci-core` on a Linux machine.

## Build and test

```bash
cargo build --workspace
cargo test --workspace
```

Registry pull, the blob store, layer extract, and container preparation are covered on the host (fake registry, fixture tars, and fixture image configs; no Docker Hub):

```bash
cargo test -p oci-core
```

To run only the config merge and container preparation tests:

```bash
cargo test -p oci-core --test config
cargo test -p graft spec
```

`oci_core::pull` takes a Docker-style reference and a store root. `oci_core::extract` unpacks already-stored layers for a manifest digest into `<store>/images/sha256/<manifest-hex>/{rootfs,meta}`. After restart, `layers_from_manifest` reloads `layers[]` from the stored manifest blob. The default store is `~/.local/share/graft`, or `$GRAFT_STORE` when set. See [docs/decisions/001-oci-registry-pull.md](docs/decisions/001-oci-registry-pull.md) and [docs/decisions/002-oci-layer-extract.md](docs/decisions/002-oci-layer-extract.md).

`oci_core::prepare_container(store, &extract_result, &run_options, &host_context)` merges the stored image config with `RunOptions` and publishes a writable copy at `<store>/containers/<id>/{rootfs,meta}`. The copy gets generated `etc/resolv.conf` and `etc/hosts`; the shared image tree is left unchanged. `oci_core::remove_container` deletes that copy. Production callers pass `HostContext::from_process()`. When neither Termux nor Android supplies a nameserver, the fallback is `1.1.1.1` and `8.8.8.8`, overridable with `RunOptions.fallback_dns` or `GRAFT_DNS_FALLBACK` (comma-separated IP addresses). See [docs/decisions/003-oci-runtime-spec.md](docs/decisions/003-oci-runtime-spec.md).

The CLI is a scaffold. `--help` prints that the runner is not implemented, and `graft run` only echoes its arguments:

```bash
cargo run -p graft -- --help
cargo run -p graft -- run alpine:latest sh
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for setup, feature workflow, and pull requests. Planned work lives in [docs/feature-backlog.md](docs/feature-backlog.md).
