# Termux setup and host checks

## What this feature is

Graft runs on an unrooted aarch64 phone inside Termux. Before a first `graft run`, that phone needs a compiler, a C toolchain, and Termux `proot`. It also needs a checkout in private storage, a writable `TMPDIR`, and a Rust new enough for the locked crates.

This lesson is the setup path: `scripts/setup-termux.sh`, the workspace `rust-version`, the CLI `build.rs` warning, and the checks that run before a test downloads an image. [Cargo workspace and crate boundaries](cargo-workspace-and-crate-boundaries.md) is the prerequisite for how Cargo builds the crates. [proot backend](proot-backend.md) is the prerequisite for how Graft finds `proot`. [Android host and device probe](android-host-and-device-probe.md) is the prerequisite for Termux private storage and the Android host.

Decision record: [docs/decisions/019-termux-setup.md](../decisions/019-termux-setup.md).

## Where it lives

| Item | Location |
| --- | --- |
| Setup script | `scripts/setup-termux.sh` |
| Minimum Rust | `rust-version` in the workspace `Cargo.toml` |
| Build warning | `crates/cli/build.rs` |
| Device test | `crates/cli/tests/device_proot.rs` |
| Test helper | `crates/backend-proot/tests/common/mod.rs` |
| First-run commands | [README.md](../../README.md) |
| Runs on | `--check` and the script examples need Termux. Host examples below run on a Linux machine. |

## Concepts

### `PATH` is a list of directories

A shell finds a command by walking `PATH`. Each entry is a directory. The kernel then needs execute permission on the file. Graft’s `proot` lookup uses the same idea: try `$PREFIX/bin/proot`, then each absolute `PATH` directory. Relative `PATH` entries are ignored, so a `proot` in `.` cannot sneak in.

```bash
printf '%s\n' "$PATH"
command -v rustc cargo cc sh sleep
```

`command -v` prints the path the shell would run. If `sh` is missing, Termux provides it with `pkg install dash`. If `sleep` is missing, Termux provides it with `pkg install coreutils`.

### Termux `PREFIX` and private storage

Termux is an Android app. Its programs live under `$PREFIX`, usually `/data/data/com.termux/files/usr`. The app can execute files in that private tree. Shared storage such as `/sdcard` is mounted `noexec` and does not keep the modes and symlinks a rootfs needs. That is why the checkout belongs in `$HOME`.

`PREFIX` also locates `$PREFIX/bin/proot`, `$PREFIX/tmp`, `$PREFIX/etc/resolv.conf`, and `$PREFIX/etc/tls/cert.pem`. `TMPDIR` should be an absolute writable directory, normally `$PREFIX/tmp`. Tests create fixtures there and then run them.

### `rust-version` is a declared minimum

Cargo reads `rust-version` from the package manifest. If the compiler is older, Cargo stops with a message instead of failing later inside a dependency. Graft’s locked `ruzstd` 0.8.3 needs Rust 1.87, so the workspace declares that floor and each crate inherits it.

```toml
[workspace.package]
rust-version = "1.87"
```

```toml
[package]
rust-version.workspace = true
```

On Termux, `rustc -vV` should print `host: aarch64-linux-android`. rustup does not support that host. Termux `rustc` and `cargo` should be `$PREFIX/bin/rustc` and `$PREFIX/bin/cargo`.

### A `build.rs` runs on the build host

Cargo compiles and runs `build.rs` before the crate itself. The script can print `cargo::warning=...` and `cargo::rerun-if-changed=...`. Graft’s CLI `build.rs` runs only when both host and target are `aarch64-linux-android` and `PREFIX` is set. If `proot` is missing, it warns and names `pkg install proot`. Compiling Graft does not start `proot`, so the build continues.

`cargo::rerun-if-env-changed=PREFIX` and `PATH` tell Cargo to run the script again when those variables change. `rerun-if-changed` on `$PREFIX/bin/proot` does the same when that file appears or disappears.

### Check the host before a download

`ProotBackend::check_host` looks for `proot` and validates host settings. It starts no process. `graft run` already calls it before opening the store. The ignored `device_proot` test now calls the same method before it pulls Alpine. A missing `proot` then fails with `pkg install proot` and does not spend a registry download first.

### `--check` reports; default setup installs missing packages

`./scripts/setup-termux.sh --check` installs nothing. It prints every problem with the command that fixes it and exits nonzero. Default `./scripts/setup-termux.sh` installs missing `rust` and `proot`, runs `cargo fetch --locked`, and then runs the same checks. It does not run `pkg upgrade -y`. A full upgrade would change packages the user did not ask to replace.

The setup script looks for the `proot` binary. Graft starts that binary. The Termux package also ships a loader for `proot` itself; the setup check does not require that loader path.

## Examples

### Linux host

These commands do not replace the Termux script. They show the same questions on a normal machine.

```bash
rustc --version
rustc -vV | grep '^host:'
command -v cc sh sleep
# Absolute PATH entries only:
python3 - <<'PY'
import os
for entry in os.environ.get("PATH", "").split(":"):
    print(("abs " if os.path.isabs(entry) else "rel ") + entry)
PY
```

From a Graft checkout:

```bash
cargo metadata --offline --no-deps --format-version 1 \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print("\n".join(sorted({p["name"]+" "+(p["rust_version"] or "") for p in d["packages"]})))'
./scripts/setup-termux.sh --help
./scripts/setup-termux.sh --check; echo "status $?"
```

On a Linux host, `--check` reports that the script is for Termux and exits nonzero. `--help` prints the flags and states that the default install does not run `pkg upgrade -y`.

A host build of the CLI does not warn about Termux `proot`, because the host is not `aarch64-linux-android`:

```bash
cargo build -p graft
```

The backend-proot tests still need `sh` and `sleep` on this machine:

```bash
cargo test -p backend-proot --test backend --locked
```

### Needs an Android phone

In Termux, from the checkout in `$HOME`:

```bash
echo "PREFIX=$PREFIX"
echo "TMPDIR=$TMPDIR"
readlink -f .
uname -m
dpkg --print-architecture
rustc -vV
./scripts/setup-termux.sh --check
```

Expected on a ready phone: private-storage path, `aarch64`, `host: aarch64-linux-android`, and `setup-termux: checks passed`. A missing `proot` prints `missing proot: run \`pkg install proot\``.

Install missing packages, then build:

```bash
./scripts/setup-termux.sh
cargo build -p graft
```

If `proot` is still absent during that native Termux build, Cargo prints a warning that names `pkg install proot`.

## Exercises

### 1. Why `--check` exists

You clone Graft onto a phone and run `./scripts/setup-termux.sh --check`. What does that command change on the phone?

**Check.** Nothing is installed. The script prints each failed check with its fix and exits nonzero if any required check failed.

### 2. Why the default install skips `pkg upgrade -y`

The setup script can install `rust` and `proot`. Why does it leave other installed packages alone?

**Check.** A full upgrade can replace packages the user did not ask to change. An old compiler is reported with `pkg install rust`.

### 3. Finding `proot`

Graft looks for `$PREFIX/bin/proot`, then an executable `proot` in an absolute `PATH` directory. Why does a relative `PATH` entry not count?

**Check.** A relative entry depends on the current directory. Ignoring it keeps the lookup stable and matches Graft’s runtime search.

### 4. `rust-version`

The workspace declares `rust-version = "1.87"`. What happens if someone builds with Rust 1.83?

**Check.** Cargo refuses the build and names the required version. The locked `ruzstd` 0.8.3 crate needs 1.87.

### 5. Build warning

A native Termux `cargo build -p graft` succeeds while `proot` is missing. Why is that a warning?

**Check.** Compiling Graft does not run `proot`. The warning names `pkg install proot` so the later `graft run` can find it.

### 6. Check before the pull

`device_proot` used to pull Alpine and then start `proot`. What does `ProotBackend::check_host` change?

**Check.** The test looks for `proot` first. A missing binary fails with `pkg install proot` before the download.

### 7. Test tools

A backend-proot test panics with `sh not found on PATH`. Which Termux package provides `sh`, and which provides `sleep`?

**Check.** `pkg install dash` provides `sh`. `pkg install coreutils` provides `sleep`.

### 8. Private storage

Why does `--check` fail when the checkout is under `/sdcard`?

**Check.** Shared storage is `noexec` and does not support the modes and symlinks Graft uses. The checkout belongs in Termux private storage, such as `$HOME`.

### 9. Host commands

Run:

```bash
./scripts/setup-termux.sh --help
cargo test -p backend-proot --test backend check_host --locked
```

**Check.** Help lists `--check` and says the default install does not run `pkg upgrade -y`. The `check_host` tests pass on this host when a fake `proot` is present, and they name `pkg install proot` when it is missing.

### 10. Phone first run

On a Termux phone, after `./scripts/setup-termux.sh --check` passes, which README commands build and start Alpine?

**Check.** `cargo build -p graft`, then `./target/debug/graft run alpine:latest sh`. The default backend is Termux `proot`.

## Scope

These notes cover the setup script and the host checks around it. They do not cover installing Termux itself, signing in to GitHub, or changing Android tracing policy. If `strace true` or `proot true` fails, that phone cannot run either backend until child tracing is allowed.
