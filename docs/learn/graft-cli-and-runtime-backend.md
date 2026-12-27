# Graft CLI and runtime backend

## What this feature is

The CLI is the program the user runs. It parses arguments, prepares a rootfs when needed, builds a `RuntimeSpec`, selects a backend, and exits with the guest’s status. The backend does not parse flags. The CLI does not rewrite syscalls.

Two backlog slices belong here after the Phase 1 pieces exist: `cli-run` (`graft run`) and `cli-backend-select` (`--backend proot|native`). `cli-selftest` covers host checks and the device probe.

On `main`, `crates/cli/src/main.rs` is a stub. `--help` prints a short scaffold message and exits 0. Any other invocation prints that the runner is not implemented and exits 1. `runtime-api` defines the trait the CLI will call. `backend-proot` can run a spec with Termux `proot`, and `backend-ptrace` returns a stub error if called.

## Where it lives

| Item | Location |
| --- | --- |
| Binary | `crates/cli`, package name `graft` |
| Contract | `crates/runtime-api` |
| Plan | Section 3 (`--backend proot\|native`); Section 5 (CLI parser, `anyhow` only in `cli`) |
| Status | Stub |
| Host | The stub runs on a Linux host today. A real `graft run` needs a prepared image and, for Phase 1, Termux `proot` on the phone. |

## Concepts

### Exit status is part of the interface

A shell treats status 0 as success. Graft should return the guest’s exit code when the guest ran. Failures before the guest starts — pull failed, rootfs missing, backend refused — are non-zero and should say why. The scaffold uses 1 for “not implemented” and 0 for `--help`.

In Rust, `main` can return `ExitCode`. The stub does that instead of calling `std::process::exit` in the middle of the program.

### Argument parsing without a heavy CLI stack

The plan prefers `lexopt` or a hand parser. `clap` derive costs compile time, and the phone build is a constraint. The current stub uses `std::env::args` and matches `--help`. That is enough to show the binary name and the exit-status rule. It is not the eventual `graft run` grammar.

Planned flags, from the runtime-spec lesson: `-e`, `-w`, `-v`, a trailing command, and later `--backend`.

### Selecting a backend

```rust
pub trait RuntimeBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String>;
}
```

`ProotBackend` and `PtraceBackend` both implement this trait. The CLI picks one implementation and calls `exec`. The plan allows `native` to be absent from the Phase 1 binary if that keeps the first release smaller. The trait stays either way.

Libraries use `thiserror`. `anyhow` is only for the CLI. The scaffold trait currently returns `Result<i32, String>`, which is a placeholder until those error types land.

### What the CLI must not do

- It does not unpack layers inside the backend. Extract stays in `oci-core`.
- It does not put ptrace in the argument parser.
- It does not describe the native backend as a sandbox.

Phase 1 exit is a device run: pull `alpine:latest` for `linux/arm64`, `graft run`, shell, package install, DNS, TLS, and a `-v` bind. None of that works until registry, extract, config, proot backend, and `cli-run` exist.

## Example you can run on a Linux host

From a Graft checkout:

```bash
cargo run -p graft -- --help
echo "help status $?"
cargo run -p graft -- run alpine:latest
echo "run status $?"
```

Expected: help exits 0 and says the binary is a scaffold. `run` exits 1 and says the OCI runner is not implemented.

A tiny model of backend selection, separate from Graft:

```bash
cat > /tmp/graft-cli-model.rs << 'EOF'
fn exec_backend(name: &str, argv: &[String]) -> Result<i32, String> {
    match name {
        "proot" => Ok(0), // placeholder for a real backend call
        "native" => Err("native backend is not in this model".into()),
        other => Err(format!("unknown backend {other}")),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut backend = "proot";
    let mut rest = args.as_slice();
    if rest.first().map(String::as_str) == Some("--backend") {
        if rest.len() < 2 {
            eprintln!("missing backend name");
            std::process::exit(2);
        }
        backend = rest[1].as_str();
        rest = &rest[2..];
    }
    if rest.first().map(String::as_str) != Some("run") {
        eprintln!("usage: model [--backend proot|native] run [args...]");
        std::process::exit(2);
    }
    match exec_backend(backend, &rest[1..]) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
EOF
rustc /tmp/graft-cli-model.rs -o /tmp/graft-cli-model
/tmp/graft-cli-model --backend proot run alpine; echo "status $?"
/tmp/graft-cli-model --backend native run alpine; echo "status $?"
```

Expected: `proot` exits 0 in this model. `native` prints the error and exits 1. The model’s success path is fake; Graft’s real backends must start a guest and return that guest’s code.

## Exercises

### 1. Stub exit codes

What status does `graft --help` return on `main`, and what status does `graft run` return?

**Check.** `--help` returns 0. `graft run` returns 1.

### 2. Who parses `-v`?

The user passes `-v /host/data:/data`. Which crate parses that flag, and which crate eventually uses the resulting bind?

**Check.** The CLI parses it. The bind is stored on `RuntimeSpec` and consumed by the selected backend (`backend-proot` or `backend-ptrace`). `oci-core` may help build the spec; the backend does not parse argv.

### 3. Guest exit code

The guest shell exits 7. The backend started successfully. What should `graft` return to the user’s shell?

**Check.** 7. Replacing every guest result with 0 or 1 would hide the guest’s status.

### 4. Phase 1 binary

The plan allows `native` to be absent from the first release. What must still exist in `runtime-api`?

**Check.** The `RuntimeBackend` trait and `RuntimeSpec`. The CLI can ship with only the proot implementation of that trait.

### 5. Read the CLI stub

Open `crates/cli/src/main.rs` on `main`. Does it call `ProotBackend`?

**Check.** No. It only inspects the first argument for `-h` or `--help`. The backend crates are listed as dependencies, and the stub does not invoke them.

## Phone note

**Needs an Android phone** for a real `graft run` once the feature exists. The help and exit-status checks above run on a Linux host against the current scaffold.
