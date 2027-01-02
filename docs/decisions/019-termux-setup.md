# 019 — Termux setup script and host checks

## Context

Graft’s first-run path is a Termux phone: install `rust` and `proot`, build, and run. The repository declared no `rust-version`, a native Termux build said nothing when `proot` was missing, and the ignored `device_proot` test pulled Alpine before it needed `proot`. The backend-proot tests also panicked with `sh not found on PATH` and did not name the Termux package.

The locked tree needs Rust 1.87 because `ruzstd` 0.8.3 requires it. Compiling Graft does not execute `proot`. Graft finds `proot` at `$PREFIX/bin/proot` or on an absolute `PATH` entry. It does not open `$PREFIX/libexec/proot/loader` itself.

## Decision

- Add `scripts/setup-termux.sh`. Default mode installs missing `rust` and `proot`, fetches locked crates, and then checks the phone. `--check` installs nothing and prints each problem with its fix.
- Do not run `pkg upgrade -y` by default. A full upgrade can replace packages the user did not ask to change. `--check` reports an old `rustc` with `pkg install rust`.
- Do not require `$PREFIX/libexec/proot/loader`. The runtime looks for the `proot` binary. The Termux package still installs the loader for `proot`’s own use.
- Declare `rust-version = "1.87"` on the workspace and inherit it in each crate.
- Add `crates/cli/build.rs`. On a native `aarch64-linux-android` build with `PREFIX` set, warn with `pkg install proot` when `proot` is absent. Compiling does not use `proot`, so this is a warning.
- Call `ProotBackend::check_host` at the start of `device_proot`, before the Alpine pull.
- Name `pkg install dash` for a missing `sh` and `pkg install coreutils` for a missing `sleep` in the backend-proot test helper.

## Alternatives considered

- Running `pkg upgrade -y` in the default setup. Rejected: the user asked not to upgrade every package by default.
- Failing the build when `proot` is missing. Rejected: a compile does not need `proot`. The warning names the package.
- Requiring the `proot` loader path in `--check`. Rejected: Graft never looks up that path, and a missing loader is not how `graft run` finds `proot`.
- Leaving `rust-version` undeclared. Rejected: Cargo can then start a build that the locked decoder cannot compile.

## Consequences

- README first-run points at `./scripts/setup-termux.sh`.
- Cargo rejects a compiler older than 1.87 with a clear message.
- A missing `proot` is reported before `device_proot` downloads Alpine.
- Graft remains a compatibility shim. These checks only report whether the phone can build and run it.
