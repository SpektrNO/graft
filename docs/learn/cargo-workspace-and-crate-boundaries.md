# Cargo workspace and crate boundaries

## What this feature is

Graft is one Git repository and several Rust crates. The CLI is the only binary. The other crates are libraries with a fixed job: pull and unpack images, describe a container, or run that description with one backend.

A **workspace** is Cargo’s way to build those crates together. One `Cargo.lock` pins every dependency. `cargo test --workspace` checks every member.

The Phase 1 crates and `graft run` are implemented. `backend-ptrace` contains the device probe and `PtraceBackend::exec`. The boundary rule is: `oci-core` stays free of ptrace so a Linux host can unit-test pull, extract, and path policy. Anything that talks to a traced process belongs in `backend-ptrace`. Its logic and architecture-neutral wrappers are tested on the host, and the aarch64 probe runs on an aarch64 host or the phone.

## Where it lives

| Item | Location |
| --- | --- |
| Design plan | Section 3, Workspace; Section 5, Crates |
| Repository | root `Cargo.toml`, `crates/oci-core`, `crates/runtime-api`, `crates/backend-proot`, `crates/backend-ptrace`, `crates/cli` |
| Backlog | The whole feature list is implemented inside these crates |
| Status | `oci-core`, `runtime-api`, `backend-proot`, and `graft run` are implemented. `backend-ptrace` implements the device probe; its `exec` is a stub. |

## Concepts

### Crate, package, and binary

A Cargo **package** has a `Cargo.toml`. A **library crate** is code other packages can depend on. A **binary crate** has a `main` function.

In Graft:

- `oci-core`, `runtime-api`, `backend-proot`, and `backend-ptrace` are libraries.
- `crates/cli` builds the binary named `graft`.

`runtime-api` is the contract. A backend receives a `RuntimeSpec` and returns an exit code. The CLI chooses the backend. The backend does not parse flags.

### Why the split matters

Unit tests for “does this tar path stay inside the root?” do not need a phone, ptrace, or Android. If extract code imported ptrace, those tests would drag in an Android-only dependency. Keeping `oci-core`, `vfs_policy`, and ELF inspection host-testable is the point of the boundary.

`backend-ptrace` keeps unsafe wrappers in `src/sys/` only. The rest of that crate should call safe functions. Safe Rust cannot dereference a raw pointer or call a foreign function without an `unsafe` block. Confining that block makes the dangerous surface small and reviewable.

### Dependency direction

Allowed direction:

```text
graft (cli)
  ├── oci-core
  ├── runtime-api
  ├── backend-proot  → runtime-api
  └── backend-ptrace → runtime-api
```

`oci-core` does not depend on a backend. A backend does not depend on the CLI. `oci-core` does not depend on `runtime-api`; the CLI is what joins “unpacked image” to “a spec the backend can run.”

### Workspace inheritance

The root manifest sets `version`, `edition`, `publish`, and `repository` once. Each member writes `version.workspace = true`. That keeps the five packages on the same version without copying the number.

## Example you can run on a Linux host

Clone Graft, then:

```bash
cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; m=json.load(sys.stdin); print("\n".join(p["name"] for p in m["packages"]))'
cargo build --workspace
cargo run -p graft -- --help
cargo tree -p backend-ptrace
```

What you should see:

- The five package names: `backend-proot`, `backend-ptrace`, `graft`, `oci-core`, `runtime-api`.
- `--help` succeeds and prints the `graft run` usage.
- An unknown invocation of `graft` exits with status 125.
- `backend-ptrace` depends on `runtime-api` and on nothing else inside the workspace.

A tiny workspace of your own, separate from Graft:

```bash
mkdir -p /tmp/graft-learn-ws/crates/hello/src /tmp/graft-learn-ws/app/src
cd /tmp/graft-learn-ws
cat > Cargo.toml << 'EOF'
[workspace]
resolver = "2"
members = ["crates/hello", "app"]
EOF
cat > crates/hello/Cargo.toml << 'EOF'
[package]
name = "hello"
version = "0.1.0"
edition = "2021"
EOF
echo 'pub fn greet() -> &'"'"'static str { "hello from a library crate" }' > crates/hello/src/lib.rs
cat > app/Cargo.toml << 'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2021"
[dependencies]
hello = { path = "../crates/hello" }
EOF
echo 'fn main() { println!("{}", hello::greet()); }' > app/src/main.rs
cargo run -p app
```

The library returns a value. The binary prints it. Graft uses the same shape: libraries compute, the CLI decides what to run.

## Exercises

### 1. Name the owner

For each job, name the crate that should own it: (a) SHA-256 of a downloaded blob, (b) `proot -r`, (c) `PTRACE_SYSCALL`, (d) parsing `--backend`, (e) the `RuntimeSpec` struct.

**Check.** (a) `oci-core`. (b) `backend-proot`. (c) `backend-ptrace`. (d) `crates/cli`. (e) `runtime-api`.

### 2. Read the crate boundary

Open `crates/oci-core/src/lib.rs` and `crates/backend-ptrace/src/lib.rs`. Which modules does each crate declare, and which crate is allowed to contain `unsafe` ptrace wrappers?

**Check.** `oci-core` declares `config`, `extract`, `registry`, `store`, and `vfs_policy`. `backend-ptrace` declares `elf`, `mem`, `probe`, `procfs`, `scratch`, `seccomp`, `sys`, `syscalls`, and `tracer`. The crate root denies `unsafe_code` and allows it only in `sys`.

### 3. See where backend selection happens

Run `cargo run -p graft -- --backend native run alpine`. Record the exit status with `echo $?`. Which crate reports the failure on this host?

**Check.** On this x86_64 host the process prints `graft: backend-ptrace needs an aarch64 Linux or Android host` and `$?` is `125`. `crates/cli` accepts `--backend native` while parsing, then `PtraceBackend::check_host` fails before the store opens. `--help` is the success path and exits `0`. `--backend native tui` prints `the native backend does not support this command yet`.

### 4. Add a host-only unit test to the practice workspace

In `/tmp/graft-learn-ws`, add a `#[cfg(test)]` module to `hello` that asserts `greet()` contains `library`. Run `cargo test -p hello`.

**Check.** `cargo test -p hello` reports one passed test. The test lives in the library, not in `app`. That is the same habit as testing extract logic in `oci-core`.

### 5. Draw a forbidden edge

Suppose someone adds `oci-core` as a dependency of `backend-ptrace` and calls `extract` from the tracer. Name one concrete testing problem that creates.

**Check.** A reasonable answer: extract tests would no longer be separable from the ptrace crate, or a host `cargo test -p oci-core` would stop being the place that proves layer unpacking. The plan keeps extract in `oci-core` and has the CLI prepare the rootfs before any backend runs.

## As more features land

The boundaries stay the same as features land. `oci-core` holds the registry, store, extract, config, and path-policy code. Backends implement `RuntimeBackend`. The CLI provides `graft run`. Treat every module comment that still says “Stub” as the current behavior of that module.
