# Graft

Userspace OCI container runner for unrooted Android (Termux, aarch64). Graft pulls `linux/arm64` images, unpacks them under Termux private storage, and runs them without root.

This repository is a scaffold. The crates below are stubs. The OCI runner, registry client, and ptrace backend are not implemented yet.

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

Android device builds will target `aarch64-linux-android`. That target is not required to compile the current stubs on a Linux host.

## Build and test

```bash
cargo build --workspace
cargo test --workspace
```

The CLI stub prints that the runner is not implemented and exits with status 1:

```bash
cargo run -p graft -- --help
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for setup, feature workflow, and pull requests. Planned work lives in [docs/feature-backlog.md](docs/feature-backlog.md).
