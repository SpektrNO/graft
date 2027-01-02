# Graft

Graft is a pure Rust userspace OCI container runner for unrooted Android. It is for running `linux/arm64` images in Termux on an aarch64 phone, without root.

## First run

On an aarch64 phone with [F-Droid](https://f-droid.org/en/packages/com.termux/) or [GitHub](https://github.com/termux/termux-app/releases) Termux, keep the checkout in Termux private storage (`$HOME`). There is no published 0.1.0 binary yet; build from this repository:

```bash
pkg install git
git clone https://github.com/SpektrNO/graft.git
cd graft
./scripts/setup-termux.sh
cargo build -p graft
./target/debug/graft --help
./target/debug/graft run alpine:latest sh
```

`./scripts/setup-termux.sh` installs missing `rust` and `proot` packages and then checks the phone. It does not run `pkg upgrade -y`. `./scripts/setup-termux.sh --check` reports problems without installing anything. The default backend is Termux `proot`. `--backend native` runs a foreground `graft run` with the ptrace tracer. Host notes: [docs/learn/android-host-and-device-probe.md](docs/learn/android-host-and-device-probe.md). Setup notes: [docs/learn/termux-setup.md](docs/learn/termux-setup.md).

## Run an image

```text
graft [--debug] [--backend proot|native] run [-d] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
```

- Flags come before `IMAGE`. Everything after `IMAGE` is the guest command. Omit the command to use the image default.
- The first run pulls the image. Later runs reuse the stored image. `--pull` fetches it again.
- `-e KEY=VALUE` sets a guest variable, `-w DIR` sets the guest working directory, and `-v HOST:GUEST` binds an existing host path into the guest.
- The container is always removed when the run ends. `--rm` is accepted and changes nothing. Keep files through a `-v` bind.
- A foreground run inherits stdin, stdout, and stderr and exits with the guest’s status. Graft’s own failures exit 125.
- `--backend proot` is the default. `--backend native` starts a foreground run with the ptrace tracer. Native `graft run -d` and native `graft tui` are not available yet.
- `--debug` prints native-tracer diagnostics on stderr. The default native run stays quiet.
- The default store is `~/.local/share/graft`, or `$GRAFT_STORE` when set.

Graft is a compatibility shim. Containers share Android’s network.

See [docs/decisions/005-cli-run.md](docs/decisions/005-cli-run.md) and [docs/decisions/017-cli-backend-select.md](docs/decisions/017-cli-backend-select.md).

### Private images

Set both `GRAFT_REGISTRY_USER` and `GRAFT_REGISTRY_PASSWORD` before the run. Use a read-only access token as the password. For a registry other than Docker Hub, also set `GRAFT_REGISTRY_HOST`.

```bash
export GRAFT_REGISTRY_USER=your-docker-id
read -rs GRAFT_REGISTRY_PASSWORD && export GRAFT_REGISTRY_PASSWORD
./target/debug/graft run your-docker-id/private-app:latest
unset GRAFT_REGISTRY_USER GRAFT_REGISTRY_PASSWORD
```

See [docs/decisions/006-registry-credentials.md](docs/decisions/006-registry-credentials.md).

## Run a long-lived server

`stefanprodan/podinfo` serves JSON on port 9898. The guest shares the phone’s network, so the server is at `http://127.0.0.1:9898`. Use port 1024 or higher.

```bash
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

- `-d` or `--detach` prints a 12-character id once the container has started.
- `graft ps` lists running containers. `graft ps -a` also lists finished ones.
- `graft logs ID` prints the log. `graft logs -f ID` follows it.
- `graft stop ID` stops the guest. `graft rm ID` removes a finished record.
- `graft tui --attach ID` shows the log. Quit leaves the container running.
- Graft does not manage wake locks. Run `termux-wake-lock` and exempt Termux from battery optimization. Killing Termux ends detached containers.

See [docs/decisions/008-cli-detach.md](docs/decisions/008-cli-detach.md).

## Terminal screen

```bash
./target/debug/graft tui
```

Enter an image such as `stefanprodan/podinfo`. Tag defaults to `latest`. Tab or the arrow keys move between fields. Enter starts or stops. Ctrl-C stops the container.

The screen has no command field, so Start runs the image’s default command. The container stops when you Quit or close the terminal. The screen is not an interactive shell: the guest’s stdin is empty. To keep a container after you leave the screen, use `graft run -d`.

See [docs/decisions/007-graft-tui.md](docs/decisions/007-graft-tui.md).

## Build and test

On a Linux host, use Rust 1.87 or newer and a C compiler:

```bash
cargo build --workspace
cargo test --workspace
```

On a Termux phone, run `./scripts/setup-termux.sh` first. The ignored device tests use the real `proot` and network:

```bash
./scripts/setup-termux.sh --check
cargo test -p graft --test device_proot -- --ignored --nocapture
cargo test -p graft --test device_run -- --ignored --nocapture
cargo test -p graft --test device_detach -- --ignored --nocapture
```

On an aarch64 phone, a foreground native run uses the same prepared image as `proot`:

```bash
./target/debug/graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'
mkdir -p ~/graft-data
./target/debug/graft --backend native run -v ~/graft-data:/data alpine:latest sh -c 'echo native > /data/from-guest.txt; cat /data/from-guest.txt'
```

The native backend’s ignored device tests still call `PtraceBackend::exec` directly. They need an aarch64 phone and do not use `proot`:

```bash
cargo test -p graft --test device_path_slice -- --ignored --nocapture
cargo test -p graft --test device_sigsys -- --ignored --nocapture
cargo test -p graft --test device_loader_exec -- --ignored --nocapture
cargo test -p graft --test device_vfs -- --ignored --nocapture
cargo test -p graft --test device_fake_root -- --ignored --nocapture
cargo test -p graft --test device_threads -- --ignored --nocapture
cargo test -p graft --test device_unix_sockets -- --ignored --nocapture
```

`graft selftest --probe` reports whether an aarch64 device supports the tracing the native backend needs. Bare `graft selftest` is not available yet.

```bash
./target/debug/graft selftest --probe
```

See [docs/decisions/009-ptrace-device-probe.md](docs/decisions/009-ptrace-device-probe.md).

## Learn more

- [docs/learn/README.md](docs/learn/README.md) — lessons for each feature
- [docs/learn/termux-setup.md](docs/learn/termux-setup.md) — Termux setup script and host checks
- [docs/oci-android-runner-plan.md](docs/oci-android-runner-plan.md) — design plan
- [docs/feature-completed.md](docs/feature-completed.md) — shipped features
- [docs/feature-backlog.md](docs/feature-backlog.md) — planned work
- [CONTRIBUTING.md](CONTRIBUTING.md) — setup, crate layout, feature workflow, and pull requests
