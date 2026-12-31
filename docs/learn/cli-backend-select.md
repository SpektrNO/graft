# CLI backend selection

## What this feature is

`graft run` prepares one `RuntimeSpec` and then starts that spec with a runtime backend. `--backend proot|native` chooses which implementation runs the prepared spec. Omitting the flag, or passing `--backend proot`, still uses Termux `proot`. `--backend native` calls `PtraceBackend::exec` in `backend-ptrace`. There is no `backend-native` crate.

```text
graft [--backend proot|native] run [-d] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
```

Foreground `graft run` honors the flag. `graft run -d` and `graft tui` stay on `proot` until native captured and detached entry points exist. Asking for native on those commands exits 125 with `the native backend does not support this command yet`. Graft does not start `proot` after the user asked for native.

[Graft CLI and runtime backend](graft-cli-and-runtime-backend.md) is the `graft run` lesson. [proot backend](proot-backend.md) is the default implementation. [aarch64 ptrace tracer](aarch64-ptrace-tracer.md) is the native implementation. [Android host and device probe](android-host-and-device-probe.md) is the host-check context.

Backlog id: `cli-backend-select`. Locked choices: [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md).

## Where it lives

| Item | Location |
| --- | --- |
| Parser and help | `crates/cli/src/args.rs`: `Backend`, `--backend`, help text |
| Dispatch and host check | `crates/cli/src/run.rs`: `Setup::new`, foreground `exec` |
| Native host check | `crates/backend-ptrace/src/lib.rs`: `PtraceBackend::check_host` |
| Native execution | `crates/backend-ptrace`: `PtraceBackend::exec` |
| Default execution | `crates/backend-proot`: `ProotBackend::exec`, `check_host` |
| Contract | `crates/runtime-api`: `RuntimeSpec`, `RuntimeBackend::exec` (unchanged) |
| Decisions | [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md) |
| Tests | Parser tests in `crates/cli/src/args.rs`, host tests in `crates/cli/tests/run.rs`, `check_host` tests in `backend-ptrace` |
| Runs on | Parse, default `proot`, the x86_64 native host error, and the native `tui` / detach rejection on any Linux host. Alpine through `graft --backend native run` needs an aarch64 phone. |

## Concepts

### Backend selection is a CLI choice around one RuntimeSpec

`RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`. It does not name a backend. Pull, extract, and prepare stay in `oci-core`. After that work, the CLI holds the selected name and calls `ProotBackend::exec` or `PtraceBackend::exec`. `RuntimeBackend` stays `exec` only, as ADR 007 and ADR 008 already kept captured and detached methods off the trait.

A parser that stored the backend inside `RuntimeSpec` would mix a process-wide choice with guest configuration. The same prepared tree can run under either implementation. The CLI is the place that knows which one the user asked for.

### Why the default stays proot

Phase 1 shipped `graft run` on Termux `proot`. Phone users already have that binary, and the existing fake-`proot` host tests still describe the default path. Native selection is opt-in so a missing or failing tracer cannot silently change a default run. A native failure does not retry with `proot`.

### Why native selection does not add a backend-native crate

The tracer already lives in `backend-ptrace`. `PtraceBackend::exec` runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. Adding a `backend-native` crate would split one implementation across two packages and invite a second name for the same code. The CLI depends on `backend-ptrace` and calls `PtraceBackend` directly.

`oci-core` stays free of ptrace. Unsafe ptrace wrappers stay in `backend-ptrace/src/sys/`.

### Why a host check belongs before a pull

`ProotBackend::check_host` already reports a missing `proot` before the store opens. A native run that downloaded an image and then discovered the wrong architecture would waste the pull. `PtraceBackend::check_host` therefore runs first:

- On a host that is not aarch64 Linux or Android, it returns `backend-ptrace needs an aarch64 Linux or Android host`.
- On aarch64, it runs `probe::run`. A probe that cannot start becomes the returned error. A report whose `passed()` is false names each failed check.
- A successful check starts no guest, prints no full probe report, and creates no store.

The probe forks a traced child. That is a short cost on every native start, paid so a device that cannot trace fails before a download.

### Why Graft still is not a sandbox after native selection

The native backend is a compatibility shim. It rewrites guest paths and a few syscalls so a Linux userspace can run on Android without `proot`. A native guest still shares Android’s network. `openat2` stays cancelled with `-ENOSYS`. Choosing native does not add a pid namespace, a private network, or a security boundary.

### Why captured and detached native runs are a separate API from exec

`PtraceBackend` implements `RuntimeBackend::exec`, which inherits stdio and waits for the guest. `graft tui` needs captured output and a stop handle. `graft run -d` needs a supervisor that outlives the launcher. Those are `proot`-specific methods today. Wiring them for native is later work. Until then, `--backend native tui` and `--backend native run -d` fail immediately. Management commands (`ps`, `logs`, `stop`, `rm`) ignore the backend flag. `--backend native selftest --probe` still runs the probe.

## Examples you can run on a Linux host

Build once from the repository root:

```bash
cargo build -p graft
```

### Parse success

```bash
./target/debug/graft --help | sed -n '1,12p'
./target/debug/graft --backend native --help >/dev/null; echo "help $?"
```

Help names `proot|native`. `--backend native --help` is still help: the flag is parsed, then `--help` returns before a command runs.

### The x86_64 native host error

On this x86_64 development host:

```bash
GRAFT_STORE=/tmp/graft-native-store ./target/debug/graft --backend native run alpine:latest true
echo "status $?"
ls /tmp/graft-native-store 2>/dev/null || echo "store was not opened"
```

Expected: `graft: backend-ptrace needs an aarch64 Linux or Android host`, status `125`, and no store directory. The same command with a fake `proot` on `PATH` still fails, because a native failure does not fall back.

### Native tui and detach rejection

```bash
./target/debug/graft --backend native tui; echo "tui $?"
./target/debug/graft --backend native run -d alpine:latest; echo "detach $?"
```

Both print `graft: the native backend does not support this command yet` and exit `125`.

### Unknown names

```bash
./target/debug/graft --backend ptrace run alpine:latest; echo "status $?"
```

`ptrace` is an unknown backend. Only `proot` and `native` are accepted.

### Default proot run test

```bash
cargo test -p graft --test run stored_image_runs_silently_with_the_guest_status -- --nocapture
cargo test -p graft --test run native_run_checks_the_host_before_the_store -- --nocapture
```

The first test uses a fake `proot` and never mentions `--backend`. The second test is the x86_64 native host check.

### A tiny enum dispatch

Save this as `backend.rs` in a temporary directory.

```rust
#[derive(Clone, Copy)]
enum Backend { Proot, Native }

fn start(backend: Backend) -> &'static str {
    match backend {
        Backend::Proot => "proot",
        Backend::Native => "ptrace",
    }
}

fn main() {
    let chosen = std::env::args().nth(1).unwrap_or_else(|| "proot".into());
    let backend = match chosen.as_str() {
        "proot" => Backend::Proot,
        "native" => Backend::Native,
        other => {
            eprintln!("unknown backend `{other}`");
            std::process::exit(125);
        }
    };
    println!("{}", start(backend));
}
```

```bash
rustc backend.rs && ./backend && ./backend native && ./backend ptrace; echo "status $?"
```

The default is `proot`. `native` selects the other arm. An unknown name exits 125. Graft’s parser is the same shape, then a host check and `RuntimeBackend::exec`.

### Read the host check

```bash
sed -n '55,68p' crates/backend-ptrace/src/lib.rs
sed -n '186,189p' crates/cli/src/run.rs
```

`check_host` refuses a non-aarch64 host before `probe::run`. `Setup::new` calls the selected backend’s check before `Store::open`.

## Exercises

### 1. Whose choice is the backend?

`RuntimeSpec` has no backend field. Where does Graft remember `--backend native`, and which function finally runs the guest?

**Check.** The parser stores `Backend::Native` on `RunRequest`. A foreground `graft run` then calls `PtraceBackend::exec` with the prepared `RuntimeSpec`. `runtime-api` is unchanged.

### 2. Default path

You run `graft run alpine:latest sh` with no `--backend`. Which backend runs, and which host check happens before the store opens?

**Check.** `ProotBackend`. `ProotBackend::check_host` looks for `proot` and validates host settings. Existing fake-`proot` tests still describe this path.

### 3. No silent fallback

`--backend native run` fails on this x86_64 host. Why does Graft not retry with `proot`?

**Check.** The user asked for native. A fallback would hide that choice. The process exits 125 with the architecture error.

### 4. Why the probe runs on every native start

`graft selftest --probe` already exists. Why does `PtraceBackend::check_host` run the probe again before a native pull?

**Check.** A native start must fail on a device that cannot trace, before a download. The successful check does not print the full report. `selftest --probe` is still the command that prints it.

### 5. tui and detach

Why can foreground `graft --backend native run` work while `--backend native tui` cannot?

**Check.** Native currently implements only `exec`, which inherits stdio. `tui` needs captured output. Detach needs a supervisor. Those entry points are later work, so the CLI returns a clear error instead of starting `proot`.

### 6. Management commands

What does `--backend native ps` do?

**Check.** It parses as `ps` and ignores the backend flag, matching `--backend proot ps`. Detached containers still run under `proot`.

### 7. Crate boundary

Which crate may contain ptrace after this feature, and which crate still must not?

**Check.** `backend-ptrace` owns the tracer. `oci-core` stays free of ptrace. There is no `backend-native` crate. The CLI selects the backend.

### 8. Sandbox question

After `--backend native`, can two guests still collide on an abstract Unix socket, and do they share Android’s network?

**Check.** Yes. Abstract sockets stay in the host abstract namespace, and until `ptrace-private-net` containers share Android’s network. Native selection does not make Graft a sandbox.

### 9. Host tests

Run:

```bash
cargo test -p graft --bin graft backend_flag
cargo test -p graft --test run native_
cargo test -p backend-ptrace --lib check_host
```

**Check.** The parser accepts `native` and rejects `ptrace`. Native `run` on x86_64 fails the host check before the store opens. Native `tui` and `run -d` use the unsupported-command message. `check_host` returns the aarch64 error on this host.

### 10. Alpine on a phone

**Needs an Android phone.** From the repository root in Termux:

```bash
cargo build -p graft
./target/debug/graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'
mkdir -p ~/graft-data
./target/debug/graft --backend native run -v ~/graft-data:/data alpine:latest sh -c 'echo native > /data/from-guest.txt; cat /data/from-guest.txt'
cat ~/graft-data/from-guest.txt
./target/debug/graft run alpine:latest sh -c 'echo proot-default'
```

Save the output.

**Check.** `id -u` prints `0` because `graft run` always sets fake root. The os-release line names Alpine. `~/graft-data/from-guest.txt` contains `native`. Default `graft run` still uses `proot`. Existing ignored tracer tests remain regressions, including `device_unix_sockets`.

## Scope

The host examples parse flags, run host tests, and inspect the host check. They do not start an Alpine guest under the tracer. The native backend is a compatibility shim. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2. Native `tui` and detach stay later work. Bare `graft selftest` is still `cli-selftest`.
