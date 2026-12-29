# Graft

Userspace OCI container runner for unrooted Android (Termux, aarch64). Graft pulls `linux/arm64` images, unpacks them under Termux private storage, and runs them without root.

`oci-core` can pull a `linux/arm64` image, anonymously or with credentials, into a content-addressable store, unpack gzip or zstd layers into one contained rootfs plus a sidecar, and prepare a per-container copy with merged image config and guest DNS files. `backend-proot` can run a prepared container with Termux `proot`. `graft run` connects these steps into one command, `graft tui` drives the same steps from a terminal screen, and `graft run -d` runs a container in the background. `graft selftest --probe` checks whether a device supports the tracing the native ptrace backend needs. `PtraceBackend::exec` can run one static aarch64 guest, translate its absolute and `AT_FDCWD` paths, and repair Android seccomp `SIGSYS`. `graft run --backend native` is still rejected.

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

`oci-core` and path policy stay free of ptrace so they can be unit-tested on a Linux host. The device probe's logic and its architecture-neutral wrappers are tested on the host. The aarch64 probe itself runs on an aarch64 host or the phone.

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

`oci_core::pull` takes a Docker-style reference and a store root, plus optional `RegistryCredentials` for private images. `oci_core::extract` unpacks already-stored layers for a manifest digest into `<store>/images/sha256/<manifest-hex>/{rootfs,meta}`. After restart, `layers_from_manifest` reloads `layers[]` from the stored manifest blob. The default store is `~/.local/share/graft`, or `$GRAFT_STORE` when set. See [docs/decisions/001-oci-registry-pull.md](docs/decisions/001-oci-registry-pull.md), [docs/decisions/002-oci-layer-extract.md](docs/decisions/002-oci-layer-extract.md), and [docs/decisions/006-registry-credentials.md](docs/decisions/006-registry-credentials.md).

`oci_core::prepare_container(store, &extract_result, &run_options, &host_context)` merges the stored image config with `RunOptions` and publishes a writable copy at `<store>/containers/<id>/{rootfs,meta}`. The copy gets generated `etc/resolv.conf` and `etc/hosts`; the shared image tree is left unchanged. `oci_core::remove_container` deletes that copy. Production callers pass `HostContext::from_process()`. When neither Termux nor Android supplies a nameserver, the fallback is `1.1.1.1` and `8.8.8.8`, overridable with `RunOptions.fallback_dns` or `GRAFT_DNS_FALLBACK` (comma-separated IP addresses). See [docs/decisions/003-oci-runtime-spec.md](docs/decisions/003-oci-runtime-spec.md).

`backend_proot::ProotBackend::default().exec(&spec)` runs a `RuntimeSpec` with Termux `proot` and returns the guest’s exit status. The guest sees only `RuntimeSpec.env`, and the image must provide `/usr/bin/env` or `/bin/env`. Set `GRAFT_PROOT_NO_SECCOMP=1` to pass `PROOT_NO_SECCOMP=1` to `proot` on a device that needs it; the default leaves `proot`’s seccomp acceleration on. See [docs/decisions/004-proot-backend.md](docs/decisions/004-proot-backend.md).

The `proot` backend’s host tests use a fake `proot` script and need no `proot` install:

```bash
cargo test -p backend-proot
```

The `graft run` host tests cover argument parsing, pull and reuse, cleanup, and exit status with a fake registry and a fake `proot`:

```bash
cargo test -p graft
```

The `graft tui` tests cover key handling, drawing, captured output, and cleanup, including a run inside a pseudo-terminal:

```bash
cargo test -p graft tui
cargo test -p backend-proot --test signals
```

The detached container tests cover background start, records, logs, rotation, stopping, stale cleanup, and the attached viewer with a fake `proot`:

```bash
cargo test -p graft detach
cargo test -p graft --test detach
cargo test -p backend-proot --test signals detached
```

The device probe's host tests drive the probe logic with a scripted tracee and run the architecture-neutral ptrace wrappers against a real child. The host must allow tracing a child process.

```bash
cargo test -p backend-ptrace
cargo test -p graft selftest
cargo test -p graft --test selftest
```

To type-check the aarch64 probe code from an x86_64 host, no cross compiler is needed:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

To type-check the Android target from a Linux host with the Android NDK:

```bash
rustup target add aarch64-linux-android
CC_aarch64_linux_android=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/aarch64-linux-android24-clang \
AR_aarch64_linux_android=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar \
cargo check --workspace --all-targets --target aarch64-linux-android
```

On a Termux phone, the ignored device tests pull an image and run it with the real `proot`. `device_proot` and `device_run` use `alpine:latest`. `device_proot` checks the backend library. `device_run` checks the Phase 1 exit through `graft run`: a `-v` bind, `apk add`, name resolution, and a TLS fetch. `device_detach` pulls `stefanprodan/podinfo:latest` and starts, lists, reads, stops, and cleans up a detached server on port 9898.

```bash
pkg install proot
cargo test -p graft --test device_proot -- --ignored --nocapture
cargo test -p graft --test device_run -- --ignored --nocapture
cargo test -p graft --test device_detach -- --ignored --nocapture
```

`device_probe` runs `graft selftest --probe` on the phone and prints its report. It needs neither `proot` nor network access.

```bash
cargo test -p graft --test device_probe -- --ignored --nocapture
```

`device_path_slice` installs a freestanding static aarch64 `ET_DYN` guest under the process temp directory and runs it with `PtraceBackend::exec`. The guest uses raw syscalls. If `execve` of that file returns `EACCES` and the mode still allows execute, the tracer maps the image and starts it without `execve`. A failed start still reports the `execve` errno. The test prints the guest path, mode, `access(X_OK)`, and mount options. It needs an aarch64 host and neither `proot`, network access, nor `cc -static`.

```bash
cargo test -p graft --test device_path_slice -- --ignored --nocapture
```

`device_sigsys` installs a freestanding static aarch64 guest that issues `set_robust_list` and `rseq`, then opens `/etc/hostname`. A second run repeats the path-slice containment check. A death by `SIGSYS` fails the test. It needs an aarch64 host and neither `proot` nor network access.

```bash
cargo test -p graft --test device_sigsys -- --ignored --nocapture
```

## Run an image

On a Termux phone with `proot` installed:

```bash
cargo build -p graft
./target/debug/graft --help
./target/debug/graft run --rm -v ~/data:/data alpine:latest sh
```

```text
graft [--backend proot] run [-d|--detach] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
```

- Flags come before `IMAGE`. Everything after `IMAGE` is the guest command.
- `-e KEY=VALUE` sets a guest variable, `-w DIR` sets the guest working directory, and `-v HOST:GUEST` binds an existing host path into the guest.
- The first run pulls the image. Later runs reuse the stored image offline. `--pull` fetches it again.
- The container is always removed when the run ends, so `--rm` is accepted and changes nothing. Keep files through a `-v` bind.
- In a foreground run, stdin, stdout, and stderr are inherited. The host `TERM` is passed to the guest unless `-e TERM=...` overrides it.
- A foreground `graft run` exits with the guest’s status. Its own failures exit 125 with a `graft:` message on stderr.
- `--backend proot` is the default. `--backend native` is not available yet.

See [docs/decisions/005-cli-run.md](docs/decisions/005-cli-run.md).

### Private images

Set registry credentials in the environment before running a private image. Use a read-only access token as the password.

```bash
export GRAFT_REGISTRY_USER=your-docker-id
read -rs GRAFT_REGISTRY_PASSWORD && export GRAFT_REGISTRY_PASSWORD
./target/debug/graft run your-docker-id/private-app:latest
unset GRAFT_REGISTRY_USER GRAFT_REGISTRY_PASSWORD
```

For another registry, also set `GRAFT_REGISTRY_HOST`, for example `export GRAFT_REGISTRY_HOST=ghcr.io`.

- Credentials apply only to images from `GRAFT_REGISTRY_HOST`, which defaults to `docker.io`. Images from other registries are pulled anonymously.
- Set both `GRAFT_REGISTRY_USER` and `GRAFT_REGISTRY_PASSWORD`. Rejected credentials fail the pull.
- Bearer token login and direct Basic login are supported, over HTTPS only.
- A stored image runs again without credentials. Use `--pull` to fetch it again.
- Graft does not store the credentials or pass them to the guest. The guest still runs as your user, so run only trusted images while they are set.

The credential tests use fake registries:

```bash
cargo test -p oci-core --test pull
cargo test -p graft credentials
```

See [docs/decisions/006-registry-credentials.md](docs/decisions/006-registry-credentials.md).

## Use the terminal screen

```bash
cargo build -p graft
./target/debug/graft tui
```

- Enter an image such as `stefanprodan/podinfo` or `ghcr.io/stefanprodan/podinfo` and an optional tag, which defaults to `latest`. Username and password are optional as a pair and stay in memory only. Empty credential fields fall back to the `GRAFT_REGISTRY_*` variables.
- Tab or the arrow keys move between fields and buttons. Enter starts or stops the container. Ctrl-C stops it, and a second stop kills it. PgUp and PgDn scroll the log. Ctrl-U clears a field.
- Start reuses a stored image and runs its default command. Pull again fetches the image again and starts it.
- A container started on this screen stops when you quit or close the terminal. Files written inside it are discarded.
- A server in the container is reachable at `127.0.0.1:<port>`. `stefanprodan/podinfo` serves JSON at `http://127.0.0.1:9898`. Use port 1024 or higher.
- For longer sessions, run `termux-wake-lock` and exempt Termux from battery optimization.

See [docs/decisions/007-graft-tui.md](docs/decisions/007-graft-tui.md).

## Run a container in the background

```bash
cargo build -p graft
termux-wake-lock
id=$(./target/debug/graft run -d stefanprodan/podinfo:latest)
./target/debug/graft ps
curl http://127.0.0.1:9898
./target/debug/graft logs "$id"
./target/debug/graft tui --attach "$id"
./target/debug/graft stop "$id"
./target/debug/graft ps -a
./target/debug/graft rm "$id"
```

- `-d` or `--detach` accepts every `graft run` flag. It prints a 12-character id once the container has started. Setup errors exit 125.
- `graft ps` lists running containers. `graft ps -a` also lists finished ones with their exit status.
- `graft logs ID` prints the combined stdout and stderr. `graft logs -f ID` keeps following until the container ends.
- `graft stop ID` sends `SIGTERM` to the guest and kills it after 10 seconds. `graft rm ID` deletes a finished record.
- `graft tui --attach ID` shows the log on the terminal screen. Quit leaves the container running, and Stop stops it.
- Each log is capped at 10 MiB. When it fills, Graft keeps the newest 5 MiB and continues.
- Records live in `<store>/detached/<id>/`. The container directory is removed when the container ends. A record left by a killed supervisor is removed with a warning by the next detached command.
- Registry credentials stay with the command that started the container.
- Graft does not manage wake locks. Run `termux-wake-lock` and exempt Termux from battery optimization. Android may still freeze or stop background processes, and killing Termux ends detached containers.

### Manual phone checks

1. Start a detached server, close that Termux session, open a new one, and confirm that `graft ps` lists it and the server answers.
2. With `termux-wake-lock` held and Termux exempt from battery optimization, leave the phone idle with the screen off and check that the server still answers. Repeat without the wake lock and note whether it was frozen or killed. A frozen container still shows as running.
3. On Android 12 and later, run a multi-process workload and note whether processes disappear. Many builds cap child processes at about 32, and each detached container uses at least three. Confirm that the next `graft ps` cleans up any stale record.
4. Force-stop Termux while a detached server runs, reopen it, and confirm that `graft ps` removes the stale record and leaves no container directory.

See [docs/decisions/008-cli-detach.md](docs/decisions/008-cli-detach.md).

## Probe a device

```bash
cargo build -p graft
./target/debug/graft selftest --probe
```

- The probe traces one child of Graft and reports whether tracing, register access, syscall cancel, tracee memory access, and the child's `/proc` work, and how the device's seccomp filter raises `SIGSYS`.
- Output is one `key=value` pair per line, starting with `probe.version=1` and ending with `probe.result=pass` or `probe.result=fail`.
- Exit status 0 means every required check passed, and 1 means at least one failed. Usage errors, unsupported hosts, and setup errors exit 125.
- The probe needs an aarch64 Linux or Android host. It does not use the store or `proot`.
- Bare `graft selftest` is not available yet.

See [docs/decisions/009-ptrace-device-probe.md](docs/decisions/009-ptrace-device-probe.md) and the [device probe lesson](docs/learn/ptrace-device-probe.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for setup, feature workflow, and pull requests. Planned work lives in [docs/feature-backlog.md](docs/feature-backlog.md).
