# Graft CLI and runtime backend

## What this feature is

`graft run` is the command a user types to start a container. One invocation finds or pulls an image, unpacks it, prepares a private copy, runs a program in that copy, removes the copy, and exits with the program’s status. This lesson covers that foreground run. `graft run -d` starts a container that keeps running after the command returns; see [Detached containers](cli-detach.md).

```text
graft [--backend proot] run [-d|--detach] [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
```

The CLI coordinates work that other crates own. `oci-core` pulls, extracts, and prepares. `backend-proot` starts the guest. The CLI parses arguments, calls those pieces in order, and turns the outcome into an exit status.

On `main`:

- `crates/cli/src/main.rs` reads the arguments and returns the exit status.
- `crates/cli/src/args.rs` parses the command line and holds the help text.
- `crates/cli/src/run.rs` validates the request and runs the sequence.
- `crates/cli/src/spec.rs` maps a prepared container onto `RuntimeSpec`.
- `crates/oci-core/src/registry.rs` adds `cached_image` and `pull_and_record`.
- `crates/backend-proot/src/lib.rs` adds `ProotBackend::check_host`.

Backlog id: `cli-run`. Locked choices: [docs/decisions/005-cli-run.md](../decisions/005-cli-run.md). `cli-backend-select` will later make `--backend native` a real choice, `graft selftest --probe` runs the device probe ([The device probe](ptrace-device-probe.md)), and `cli-selftest` will later add the full selftest.

## Where it lives

| Item | Location |
| --- | --- |
| Binary | `crates/cli`, package name `graft` |
| Contract | `crates/runtime-api` |
| Plan | Decision 5 and Sections 2, 3, and 4 |
| Status | Implemented with the `proot` backend. `PtraceBackend::exec` runs loader exec with dirfd rewrite, guest cwd, hard-link emulation, virtual uid 0, sidecar `stat` patching, seccomp `SIGSYS` repair, threads, fork, ordinary signals, and pathname Unix sockets; `graft run --backend native` is still rejected. `graft selftest --probe` runs the device probe. |
| Host tests | Unit tests in `crates/cli/src/` and `crates/cli/tests/run.rs` |
| Device test | `crates/cli/tests/device_run.rs` |
| Runs on | **Needs an Android phone** with Termux `proot` for a real guest. The host tests use a fake registry and a fake `proot`. |

## Concepts

### Command-line arguments are bytes

When a shell starts a program, it calls `execve` with an array of NUL-terminated byte strings, the `argv` array. The kernel copies those bytes onto the new process’s stack. It does not check that they are text.

Rust offers two views of that array:

- `std::env::args()` yields `String` values and panics on the first argument that is not valid UTF-8.
- `std::env::args_os()` yields `OsString` values, which hold the raw bytes.

`graft` uses `args_os` and converts each argument with `OsString::into_string`. `RuntimeSpec` stores `String` values, so a non-UTF-8 argument is reported as an ordinary usage error.

### A parser that stops at the image

`graft run alpine ls -la` contains two command lines. `run alpine` belongs to Graft, and `ls -la` belongs to the guest. The parser reads flags until it reaches the first argument that does not start with `-`. That argument is the image, and every later argument is copied unchanged into `RunOptions.command`.

This is why `graft run alpine --help` passes `--help` to the guest. A parser that searched the whole line for its own flags would take `-la` or `-e` away from the guest program.

The parser is a loop over an iterator. A value flag such as `-e` takes the next item verbatim. `parse` is a pure function: it reads no environment and touches no files, so its unit tests only pass in strings.

### Errors and cleanup

`oci-core` returns its own `Error` type, and the backend returns a `String`. `run.rs` converts both into one message with `to_string`, which uses the type’s `Display` implementation. The `?` operator returns early on the first failure. At the top, `run` prints `graft: <message>` and returns 125.

Early returns are dangerous once a container exists. `execute` therefore stops using `?` after `prepare_container`:

```rust
let result = RuntimeBackend::exec(&context.backend, &spec);
if let Err(err) = remove_container(&store, &container) {
    eprintln!("graft: warning: {err}");
}
exit_status(result?)
```

The backend result is held in `result`, the container is removed, and only then is `?` applied. A failed removal is a warning, because the guest’s outcome is what the user asked for.

`main` returns `ExitCode`. Returning from `main` runs the destructors of local values. `std::process::exit` ends the process immediately and skips them, so Graft does not call it while a container exists.

### Exit status

A process ends with an 8-bit exit status, 0 through 255. The kernel keeps it until the parent collects it with `waitpid`. The shell exposes it as `$?`. Zero means success by convention.

When a signal kills a process, there is no exit code. Shells report `128 + signal`, so `SIGTERM` (15) becomes 143. `ProotBackend` follows that convention.

The backend returns an `i32`. `u8::try_from` accepts only 0 through 255, and anything else is treated as a Graft error.

A runner has two sources of failure: the guest and the runner itself. If both used 1, a script could not tell a failing guest command from a failed download. Graft reserves 125 for its own failures, the same code `docker run` uses. A guest can still exit 125 itself, so the `graft:` line on stderr is the other clue.

### Inherited file descriptors

Each process has a table of file descriptors. Descriptors 0, 1, and 2 are stdin, stdout, and stderr. A child created with `fork` or `posix_spawn` receives a copy of that table, and `execve` keeps every descriptor that is not marked close-on-exec. The copies refer to the same open file description in the kernel.

```text
shell ──► graft ──► proot ──► guest
  fd 0, 1, 2 are the same terminal or pipe all the way down
```

In a foreground run, `ProotBackend` starts `proot` without redirecting stdio, so the guest reads and writes the user’s terminal directly. That is why `-i` and `-t` are unnecessary. Graft allocates no pseudo-terminal of its own.

Because stdout is the guest’s output, Graft writes its own messages to stderr. A pipeline such as `graft run alpine cat /etc/os-release | grep VERSION` then sees only guest output. In a foreground run, help is the one thing Graft prints on stdout. The detached commands print ids, the container list, and logs there, and `graft selftest --probe` prints its report there.

The guest environment is separate from the host environment. The one host variable Graft forwards is `TERM`, which tells programs what the terminal supports. It is inserted before the user’s `-e` values, so `-e TERM=dumb` wins.

### The runtime backend

```rust
pub trait RuntimeBackend {
    fn exec(&self, spec: &RuntimeSpec) -> Result<i32, String>;
}
```

`run.rs` calls `exec` through this trait. `ProotBackend::check_host()` runs earlier and only inspects the filesystem and settings. Checking before the pull means a missing `proot` is reported before any download starts.

### Tags and digests

An OCI manifest is identified by the SHA-256 digest of its bytes. A tag such as `alpine:latest` is a name that the registry resolves to a digest, and that answer can change.

Graft remembers the last answer in `<store>/refs/sha256/<key>`. The key is the SHA-256 of the normalized registry, repository, and reference, so `alpine`, `alpine:latest`, and `docker.io/library/alpine:latest` share one entry. The file holds the manifest digest.

The mapping is written to a temporary file and then moved with `rename`. On one filesystem `rename` replaces the destination atomically, so a reader sees either the old mapping or the new one.

A lookup succeeds only if the manifest, config, and every layer blob are still stored. Otherwise `graft run` pulls again. `--pull` always asks the registry and updates the mapping.

### Container lifetime

The extracted image tree under `<store>/images/` is shared and stays unchanged. Each run copies it to `<store>/containers/<id>/` and deletes that copy when the guest ends. `--rm` is accepted for compatibility and changes nothing. A detached container follows the same rule, and its record and log stay under `<store>/detached/` until `graft rm`.

To keep files, bind a host directory with `-v HOST:GUEST`. `proot` rewrites guest paths under `GUEST` to `HOST`, so writes land in the host directory and survive the container.

### Guest networking

`proot` translates paths. It does not create a network namespace, so the guest’s sockets are ordinary sockets on the host’s network.

- **Name resolution.** The guest’s C library reads `/etc/resolv.conf` and sends a UDP query to a nameserver. `prepare_container` writes that file into the container copy.
- **TLS.** The guest’s own TLS client opens a TCP connection to port 443 and verifies the server certificate with the image’s CA bundle.
- **`apk add`.** The package manager resolves the mirror, fetches packages over HTTPS, and writes them into the writable container copy. Fake root and `--link2symlink` let it install files as an unprivileged Android app.

## Examples you can run on a Linux host

Run the implementation’s tests from a Graft checkout. They need neither `proot` nor network access.

```bash
cargo test -p graft
cargo test -p graft --test run
```

Inspect help and a usage error:

```bash
cargo build -p graft
./target/debug/graft --help
echo "help status $?"
./target/debug/graft run -it alpine
echo "usage status $?"
```

Expected: help prints the usage and exits 0. `-it` prints `` graft: unknown flag `-it` `` and a usage hint, and exits 125.

### Exit status and inherited descriptors

```sh
sh -c 'exit 7'; echo "status $?"
sh -c 'exit 263'; echo "status $?"
sh -c 'kill -TERM $$'; echo "status $?"
sh -c 'echo guest; echo runner >&2' | tr a-z A-Z
```

Expected: `7`, then `7` again because only the low 8 bits are kept, then `143`. The pipeline prints `runner` unchanged on stderr and `GUEST` on stdout.

### A small runner in Rust

```sh
work="${TMPDIR:-/tmp}/graft-cli-lesson"
mkdir -p "$work"
cat > "$work/runner.rs" << 'EOF'
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

fn parse(args: Vec<String>) -> Result<(String, Vec<String>), String> {
    let mut args = args.into_iter();
    let image = args.next().ok_or("missing image")?;
    if image.starts_with('-') {
        return Err(format!("unknown flag `{image}`"));
    }
    Ok((image, args.collect()))
}

fn run(args: Vec<String>, dir: &Path) -> Result<u8, String> {
    let (image, command) = parse(args)?;
    fs::create_dir(dir).map_err(|e| e.to_string())?;
    eprintln!("runner: starting {image}");
    let result = Command::new("sh")
        .args(&command)
        .current_dir(dir)
        .status()
        .map_err(|e| e.to_string());
    if let Err(e) = fs::remove_dir_all(dir) {
        eprintln!("runner: warning: {e}");
    }
    let code = result?.code().unwrap_or(128);
    u8::try_from(code).map_err(|e| e.to_string())
}

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "argument is not UTF-8".to_string()))
        .collect::<Result<Vec<_>, _>>();
    let dir = std::env::temp_dir().join(format!("runner-{}", std::process::id()));
    match args.and_then(|args| run(args, &dir)) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("runner: {message}");
            ExitCode::from(125)
        }
    }
}
EOF
rustc --edition 2021 "$work/runner.rs" -o "$work/runner"
"$work/runner" alpine -c 'echo hello; exit 7'; echo "status $?"
"$work/runner" -x; echo "status $?"
```

Expected: `runner: starting alpine`, `hello`, and `status 7`. The second call prints `` runner: unknown flag `-x` `` and `status 125`. The temporary directory is gone after both.

### Tags, digests, and an atomic mapping

```sh
python3 - << 'EOF'
import hashlib, os, tempfile

def digest(data):
    return hashlib.sha256(data).hexdigest()

key = digest(b"registry-1.docker.io\nlibrary/alpine\nlatest")
store = tempfile.mkdtemp()
mapping = os.path.join(store, key)

def record(manifest):
    tmp = mapping + ".tmp"
    with open(tmp, "w") as f:
        f.write("sha256:" + digest(manifest) + "\n")
    os.replace(tmp, mapping)

record(b"manifest v1")
first = open(mapping).read()
record(b"manifest v2")
second = open(mapping).read()
print("same tag, new digest:", first != second)
os.remove(mapping)
os.rmdir(store)
EOF
```

Expected: `same tag, new digest: True`.

## Exercises

### 1. Whose flag is it?

What does `graft run -e A=1 alpine grep -e foo /etc/hosts` pass to the guest?

**Check.** The guest environment gets `A=1`, and the command is `grep -e foo /etc/hosts`. The second `-e` comes after the image, so Graft does not interpret it.

### 2. Non-UTF-8 input

Why would `std::env::args()` be a poor fit for Graft’s exit-status rule?

**Check.** It panics on a non-UTF-8 argument, and a panic exits with 101. `args_os` lets Graft report a usage error and exit 125.

### 3. Move the question mark

In `crates/cli/src/run.rs`, what would leak if `execute` wrote `let code = RuntimeBackend::exec(&context.backend, &spec)?;` before removing the container?

**Check.** A backend error would return immediately and leave `<store>/containers/<id>/` behind.

### 4. Read a status

A script sees `graft` exit with 143 and no `graft:` message. What probably happened? What if it sees 125 and `graft: proot not found ...`?

**Check.** 143 is `128 + 15`, so the guest was most likely ended by `SIGTERM`. 125 with the message is a Graft failure before the guest started.

### 5. Separate the streams

Run `./target/debug/graft run 2>/dev/null`. What appears, and what is `$?`?

**Check.** Nothing appears, because the error and usage hint went to stderr. `$?` is 125.

### 6. Stale tags

You ran `graft run alpine` yesterday. The registry has since moved `alpine:latest` to a new manifest. Which image runs today with `graft run alpine:latest`, and how do you get the new one?

**Check.** Yesterday’s manifest runs, because both spellings share one mapping and a hit makes no network request. `graft run --pull alpine:latest` fetches the new manifest and updates the mapping.

### 7. Keep a file

A guest writes `/root/notes.txt` and `/data/notes.txt` during `graft run -v ~/data:/data alpine sh`. Which file remains afterward?

**Check.** Only `~/data/notes.txt`. `/root/notes.txt` was in the container copy, which is removed.

### 8. Extend the small runner

Add a `-w` flag to the small runner that sets the child’s working directory. Then make `run` fail after creating `dir` and confirm `dir` is still removed.

**Check.** The parser consumes the argument after `-w` only before the image. Cleanup still happens before any error from the child is returned.

### 9. Where does DNS happen?

Which process sends the DNS query when `nslookup` runs inside the guest, and which file tells it where to send it?

**Check.** The guest’s `nslookup` process sends it over the host’s network. It reads `/etc/resolv.conf`, which `prepare_container` wrote into the container copy.

### 10. Run on a phone

**Needs an Android phone.** From the repository root in Termux:

```bash
pkg install proot
cargo build -p graft
mkdir -p ~/graft-data
./target/debug/graft run --rm -v ~/graft-data:/data alpine:latest sh -c 'echo kept > /data/kept.txt; exit 7'
echo "status $?"
cat ~/graft-data/kept.txt
cargo test -p graft --test device_run -- --ignored --nocapture
```

**Check.** The status is 7 and `~/graft-data/kept.txt` contains `kept`. The device test reports `1 passed`. It checks a `-v` bind, `apk add curl`, a DNS lookup, an HTTPS fetch, removal of the container, and that a second run reuses the stored image.

## What comes next

Once the device test passes, Phase 2 starts with the [aarch64 ptrace tracer](aarch64-ptrace-tracer.md).
