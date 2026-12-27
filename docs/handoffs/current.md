# Handoff: `graft run` entrypoint that pulls, prepares, and runs an image

**Status:** done  
**Created:** 2026-12-27  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `oci-core` can pull, extract, and prepare a container, `backend-proot` can run a `RuntimeSpec`, and `crates/cli/src/spec.rs` maps one onto the other. `graft run` now connects these pieces.

All decisions for this feature are in **Locked decisions**. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `cli-run` |
| Parent issue | #40 — https://github.com/SpektrNO/graft/issues/40 |
| Open tasks | Implementation complete. `spec` (#41), `oci` (#42), `runtime` (#43, skipped as a no-op), `backend` (#44), `cli` (#45), `verify` (#46), and `docs` (#47) remain open because this environment’s GitHub token cannot write to issues. Close #41–#47 when a writer token is available. Parent #40 stays open until the PR merges. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #41. The spec work is complete, but #41 remains open: this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`), so neither the `status/in-progress` label nor the close could be applied. Mark #41 done when a writer token is available. The parent issue #40 stays open until implementation lands.

## Intent

After this feature, a user on Termux can run `graft run --rm -v ~/data:/data alpine:latest sh` and get a working guest whose exit status becomes `graft`’s exit status.

## Goal

Give Graft the last Phase 1 slice: the command that connects pull, extract, container preparation, and the `proot` backend, so the Phase 1 exit can be run on a phone.

## Scope

In scope for this feature:

- Parse `graft run` and its flags into `oci_core::RunOptions`.
- Pull the image when it is not already in the store, and reuse it afterward.
- Extract the image, prepare a container, map it with `to_runtime_spec`, and run it with the backend.
- Remove the container directory when the run ends.
- Report errors on stderr and exit with the guest’s status.
- Host tests that need neither Docker Hub nor `proot`.
- One `#[ignore]` device test that runs the Phase 1 exit through the `graft` binary.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) row `cli-run` and the Phase 1 exit
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) — Decision 5, Sections 2, 3, and 4
- [docs/decisions/001-oci-registry-pull.md](../decisions/001-oci-registry-pull.md)
- [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md)
- [docs/decisions/003-oci-runtime-spec.md](../decisions/003-oci-runtime-spec.md)
- [docs/decisions/004-proot-backend.md](../decisions/004-proot-backend.md)
- [docs/handoffs/archive/2026-12-27-oci-runtime-spec.md](archive/2026-12-27-oci-runtime-spec.md)
- [docs/handoffs/archive/2026-12-27-proot-backend.md](archive/2026-12-27-proot-backend.md)
- [docs/learn/graft-cli-and-runtime-backend.md](../learn/graft-cli-and-runtime-backend.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)

## Phase 1 exit coverage

`cli-run` is the last feature in Phase 1, and Phase 2 starts only after the Phase 1 exit passes on a device. **All four remaining Phase 1 exit items belong to this feature. None is deferred to a later feature.**

| Phase 1 exit item | Owner | What `cli-run` adds |
|-------------------|-------|---------------------|
| `apk add` | `cli-run` | No new runtime behavior. It relies on fake root, `--link2symlink`, and the writable container copy. The device test checks it. |
| Name resolution | `cli-run` | No new runtime behavior. It relies on the guest `resolv.conf` that `prepare_container` writes. The device test checks it. |
| TLS fetch | `cli-run` | No new runtime behavior. The guest uses its own TLS client and CA bundle over Android’s network. The device test checks it. |
| `-v` bind | `cli-run` | The `-v host:guest` flag, parsed with `oci_core::parse_bind`. Host tests and the device test check it. |

Pulling `alpine:latest` and running `sh` are already covered at the library level by `crates/cli/tests/device_proot.rs`. The new device test repeats them through `graft run`.

If `apk add`, DNS, or TLS fails on the phone, the cause is in an earlier slice or in the device. Record the failure and stop to investigate, as plan 4.4 requires for `Bad system call`. Do not add `proot` options or synthetic `/proc` files inside this feature without a new decision.

## Non-goals

- A working native backend or real backend selection (`cli-backend-select`).
- `graft selftest` (`cli-selftest`, `ptrace-device-probe`).
- Separate `graft pull`, `graft extract`, `graft images`, `graft ps`, or `graft rm` commands.
- Reusing or restarting a container, detaching, or running several containers in one process.
- `--entrypoint`, `--env-file`, `-u`, `--hostname`, read-only binds, and image `User`, `Volumes`, or `ExposedPorts`.
- Allocating a pseudo-terminal, capturing guest output, or port publishing.
- Private registries, pull retries, and pruning old images.
- Describing Graft as a security sandbox.

## Established behavior

These points were already settled by earlier features. `cli-run` uses them unchanged.

1. Image references use the Docker-style grammar of `ImageRef::parse`. Pull is anonymous and fetches only `linux/arm64`.
2. The store root is `default_store_root()`: `$GRAFT_STORE`, otherwise `~/.local/share/graft`.
3. `extract` reuses an existing `images/sha256/<manifest-hex>/{rootfs,meta}`.
4. `prepare_container` owns argv, env, cwd, DNS, and bind merging, and creates `<store>/containers/<id>/`. `remove_container` deletes it.
5. `to_runtime_spec` maps `PreparedContainer` onto `RuntimeSpec`.
6. `ProotBackend::exec` runs the spec, forwards signals while it runs, and returns the guest status or `128 + signal`.
7. Guest stdin, stdout, and stderr are inherited from `graft`.

## Locked decisions

The user accepted D1–D14 on 2026-12-27. Implement them as written.

- **D1. Automatic pull.** Pull automatically when the reference is not recorded in the store. Later runs reuse the recorded manifest without network access. `--pull` forces a fresh pull. This matches “pull if needed” in the backlog and ADR 001 and lets a phone rerun an image offline. A tag stays stale until `--pull` is used.
- **D2. Container removal.** Always remove the container when the run ends. Accept `--rm` so the plan’s `tool run --rm alpine:latest sh` command works; it changes nothing. Graft has no command to list, reuse, or delete a kept container. Files the user wants to keep go through a `-v` bind.
- **D3. Backend.** Run with `proot` while `cli-backend-select` is not done. Keep accepting `--backend proot`. Reject `--backend native` before any pull, saying the native backend is not available yet.
- **D4. Exit status.** Exit with the guest’s status unchanged. Every failure of Graft itself, including usage errors, exits 125 and prints a `graft:` message on stderr. 125 is the code `docker run` uses for its own failures.
- **D5. Missing `proot`.** Check that `proot` and its host settings are usable before pulling, through `ProotBackend::check_host()`.
- **D6. Host `TERM`.** When the host `TERM` is set and non-empty, pass `TERM=<host value>` before the user’s `-e` overrides, so `-e TERM=...` still wins. This overrides a `TERM` set by the image.
- **D7. Flag syntax.** Flags come before the image. The value flags are only the short forms `-e`, `-w`, and `-v`, each followed by a separate value. Everything after the image is the guest command.
- **D8. Interactive flags.** `-i`, `-t`, and `-it` are unknown flags. Stdio is always inherited, and Graft allocates no pseudo-terminal.
- **D9. Fake root and DNS.** No flags for either. Fake root is always on, and `GRAFT_DNS_FALLBACK` remains the DNS override.
- **D10. Store location.** `GRAFT_STORE` is the only override.
- **D11. Progress output.** Print one line on stderr when a pull starts: `graft: pulling <reference>`. Print nothing else on success.
- **D12. Cleanup failure.** If `remove_container` fails, print a warning on stderr and keep the guest’s status.
- **D13. Hosts other than aarch64.** No architecture check. On another architecture the run proceeds and `proot` fails to start the guest. The host tests run the real binary on x86_64 with a fake `proot`.
- **D14. Completion.** `verify` passes on the host tests. The device test is recorded as remaining manual work, as for `proot-backend`. Phase 2 still waits for a passing device run.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | The user runs `graft run [flags] <image> [command [args...]]`. |
| Inputs | Command-line arguments; `GRAFT_STORE`, `HOME`, `PREFIX`, `PATH`, `TMPDIR`, `TERM`, `GRAFT_DNS_FALLBACK`, `GRAFT_PROOT_NO_SECCOMP`; the store contents. |
| Outputs | Guest output on the inherited stdout and stderr; `graft:` messages on stderr; blobs, an image tree, and a reference mapping in the store; an exit status. |
| Acceptance | See **Acceptance criteria**. Host tests are required for `verify`. The device test is manual on a phone (D14). |

### Command line

```text
graft [--backend proot] run [--rm] [--pull] [-e KEY=VALUE]... [-w DIR] [-v HOST:GUEST]... IMAGE [COMMAND [ARG...]]
graft --help
graft run --help
```

| Argument | Meaning |
|----------|---------|
| `-h`, `--help` | Print usage on stdout and exit 0. Recognized before `run` and among the `run` flags. |
| `-b`, `--backend NAME` | Before `run` only. `proot` is accepted. `native` is an error saying the native backend is not available yet. Any other name is an unknown backend (D3). |
| `--rm` | Accepted and ignored (D2). |
| `--pull` | Pull even when the image is already stored (D1). |
| `-e KEY=VALUE` | Append to `RunOptions.env`. Repeatable. |
| `-w DIR` | Set `RunOptions.workdir`. A repeated `-w` keeps the last value. |
| `-v HOST:GUEST` | Append `parse_bind(HOST:GUEST)` to `RunOptions.binds`. Repeatable, in order. |
| `IMAGE` | The first `run` argument that does not start with `-`. |
| `COMMAND [ARG...]` | Every remaining argument, unchanged, as `RunOptions.command`. No remaining arguments means `None`. |

Parsing rules (D7, D8):

- A flag’s value is the next argument, taken verbatim even if it starts with `-`. A flag with no following argument is a usage error.
- Any other argument before `IMAGE` that starts with `-` is an unknown flag. This includes `--`, `-it`, `-eKEY=VALUE`, and long forms.
- After `IMAGE`, nothing is interpreted. `graft run alpine ls -la` passes `ls -la` to the guest, and `graft run alpine --help` passes `--help`.
- Read arguments with `std::env::args_os()`. An argument that is not valid UTF-8 is a usage error, because `RuntimeSpec` holds `String` values.
- No arguments, `run` without `IMAGE`, and an unknown subcommand are usage errors. The scaffold’s panic on no arguments goes away.
- Usage errors print `graft: <message>` and a one-line usage hint on stderr.
- Help lists the syntax above, each flag, and the `GRAFT_*` environment variables.

`RunOptions.fake_root` stays `true` and `RunOptions.fallback_dns` stays `None` (D9).

### Validation before any work

Check these right after parsing, before the store is opened:

- `ImageRef::parse(IMAGE)` succeeds.
- Each `-e` value has a non-empty key before the first `=`.
- `-w` is an absolute guest path that does not climb above `/`.
- Each `-v` value parses, its guest path is absolute and not `/`, and its host path exists.

Reuse `merge_config` with a placeholder `ImageConfig` whose `cmd` is non-empty to check env and workdir. The same call can check a bind guest path by passing it as `workdir` and rejecting a normalized `/`. A failure here is reported with the `oci_core::Error` message. `prepare_container` still performs the full validation later.

### Execution sequence

1. Parse and validate the arguments.
2. Check the backend host with `ProotBackend::check_host()` (D5).
3. Resolve `default_store_root()` and open the store (D10).
4. Find or pull the image (D1).
5. `extract(&store, &manifest_digest, &layers)`.
6. Add the host `TERM` in front of `RunOptions.env` when it applies (D6). Ignore a host `TERM` that is not valid UTF-8.
7. `prepare_container(&store, &image, &options, &HostContext::from_process())`.
8. `to_runtime_spec(container.clone())`, keeping `container` for removal.
9. `backend.exec(&spec)`.
10. `remove_container(&store, &container)`, whether `exec` returned `Ok` or `Err`.
11. Exit with the resulting status.

Do not check the host architecture (D13).

An error in steps 1–7 stops there. No container directory exists at that point. Blobs, the reference mapping, and an extracted image that were already stored remain for the next run.

### Finding or pulling the image

The store gains a mapping from a normalized image reference to the manifest digest it resolved to.

```text
<store>/refs/sha256/<key>
```

- `<key>` is the SHA-256 hex of the UTF-8 bytes `<registry>\n<repository>\n<reference>` from `ImageRef::parse`. `alpine`, `alpine:latest`, and `docker.io/library/alpine:latest` share one key. Hashing keeps unvalidated reference text out of file names.
- The file contains `sha256:<manifest-hex>\n`. For a digest pin of an index, this is the selected `linux/arm64` manifest digest.
- Write the file to a temp file under `<store>/tmp/` and rename it into place.

Lookup is a hit only when all of these hold:

1. The mapping file exists and its trimmed content parses as a `Digest`.
2. The manifest blob exists and names `config.digest` and a non-empty `layers[]`.
3. The config blob and every layer blob exist.

Anything else is a miss. `extract` requires every layer blob even when the image tree already exists.

| Situation | Action |
|-----------|--------|
| Hit and no `--pull` | Use the recorded manifest and its layers. No network access. |
| Miss, or `--pull` | Print `graft: pulling <reference>` on stderr (D11), call `pull_and_record` with `registry_base_url: None`. |
| The pull fails | Report the error. Leave any earlier mapping unchanged. |

`pull` itself does not change. The CLI calls a lookup function and a recording pull function, so it can print the progress line only when it pulls.

### Container removal

Remove the container after `exec` returns, on success and on error (D2). If removal fails, print `graft: warning: <error>` on stderr and keep the status that would otherwise be returned (D12).

Known limits:

- Signals before and after `exec` keep their default behavior. Ctrl-C during pull, extract, or preparation ends `graft` and can leave a work directory under `<store>/tmp/`. A signal between `prepare_container` returning and `exec` installing its handlers, or between `exec` returning and removal finishing, can leave a container directory.
- `SIGKILL` of `graft` leaves the container directory, and `proot` and the guest keep running (ADR 004).
- Leftovers are removed by hand. `cli-run` does not sweep old directories.
- Two `graft run` processes extracting the same image at the same time can race while publishing the image tree. `cli-run` adds no lock.

### Exit status

| Outcome | Status |
|---------|--------|
| `--help` | 0 |
| `exec` returns `Ok(n)` | `n` |
| Usage error, including `--backend native` | 125 |
| Missing `proot` or invalid `proot` host settings | 125 |
| Store, pull, extract, or preparation error | 125 |
| `exec` returns `Err` | 125 |

This table follows D4. Return the status from `main` as `ExitCode` after cleanup has run. Convert the backend’s `i32` with `u8::try_from`; a value outside `0..=255` is treated as a Graft error. Do not call `std::process::exit` while a container still exists.

### Output

- Stdout carries only guest output, except for help.
- Errors go to stderr as one line, `graft: <message>`, using the library error’s `Display` text.
- A non-zero guest status prints nothing extra.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `cached_image(store, reference)` | `Result<Option<PullResult>>` | store | `Some` on a hit as defined above, `None` on a miss. Only an invalid reference is an error. Never contacts the network. |
| `pull_and_record(reference, &PullOptions)` | `Result<PullResult>` | registry | Calls `pull`, then records the mapping for the normalized reference. |
| `Store::refs_dir()` | `PathBuf` | store | `<store>/refs/sha256`. Created on first write. |

`pull`, `extract`, `prepare_container`, and `remove_container` keep their behavior.

### `backend-proot`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `ProotBackend::check_host()` | `Result<(), String>` | `ProotHost` | Runs the existing `proot` lookup and host environment checks. Starts no process. Uses the same host source as `exec`. |

`exec` keeps its behavior.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `parse(args)` | `Result<Invocation, UsageError>` | `args_os` | Pure function. `Invocation` is help or a run request. |
| `run(&RunRequest, &RunContext)` | `u8` | parsed request | Validates the request, runs the execution sequence, and returns the exit status. |
| `RunContext` | store root, optional registry base URL, `HostContext`, optional host `TERM`, `ProotBackend` | process or tests | Production uses `default_store_root()`, no base URL, `HostContext::from_process()`, the process `TERM`, and `ProotBackend::default()`. |
| `to_runtime_spec` | unchanged | `PreparedContainer` | Drop the `dead_code` allowance. |

Call `exec` through `RuntimeBackend`. Building `RunContext` must not create the store, so validation and `check_host` still run before the store is opened.

Suggested layout: `src/main.rs` (entry and exit), `src/args.rs` (parser and help), `src/run.rs` (execution sequence), `src/spec.rs` (mapping).

Use a hand-written parser and plain `String` or `Display` errors. Add no runtime dependency. The plan allows `lexopt` and `anyhow`, and this grammar and error flow do not need them.

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change to `BindMount`, `RuntimeSpec`, or `RuntimeBackend`. |
| `backend-ptrace` | No change. The existing dependency in `crates/cli/Cargo.toml` stays for `cli-backend-select`. |

## Host tests

Host tests run on Linux and on Termux without `proot` or network access.

- Parser unit tests in `crates/cli/src/args.rs`.
- Execution unit tests in `crates/cli/src/run.rs`, calling `run` with an injected `RunContext`.
- `crates/cli/tests/run.rs`, which starts the built binary through `env!("CARGO_BIN_EXE_graft")`.
- `oci-core` tests for the reference mapping in `crates/oci-core/tests/pull.rs`.
- `backend-proot` tests for `check_host`.

Fixtures:

- Create each fixture in a unique absolute directory under `std::env::temp_dir()` and remove it on drop.
- Build a fixture image with a gzip tar layer containing an executable `usr/bin/env`, a config with `os: linux`, `architecture: arm64`, and `config.Cmd`, and a manifest naming both. Add `tar` and `flate2` (with `default-features = false, features = ["rust_backend"]`) as `[dev-dependencies]` of `graft`. Write the JSON with `format!`.
- The fake registry is a small `TcpListener` on `127.0.0.1:0` that serves one manifest and its blobs and counts requests. Put it in a helper shared by the in-process tests and `tests/run.rs`.
- In-process tests pass the fake registry’s URL in `RunContext`. `tests/run.rs` seeds its store by calling `pull_and_record` against the fake registry before starting the binary. There is no production setting for a registry URL.
- The fake `proot` is a shell script with mode `0o755` whose shebang is the absolute path of `sh` found on `PATH`. Use only shell builtins, because the script starts without `PATH`. Record arguments with `printf '%s\n' "$@" > <file>` and end with an explicit `exit`.
- Hold one static test mutex while writing and running fake scripts.
- In `tests/run.rs`, set `GRAFT_STORE`, `PREFIX`, `PATH`, and `TMPDIR` on the child `Command`. Put the fake `proot` at `$PREFIX/bin/proot`. Remove `GRAFT_DNS_FALLBACK`, `GRAFT_PROOT_NO_SECCOMP`, and `TERM` unless a test sets them. Do not clear the whole child environment, so `termux-exec` keeps working on Termux.
- To show that the binary attempts a pull without reaching the internet, use the reference `127.0.0.1:<closed-port>/test/app` and expect a transport error.

## Device test

File: `crates/cli/tests/device_run.rs`. One test named `phase1_exit`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device with proot and network access"]`.

```bash
pkg install proot
cargo test -p graft --test device_run -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a unique fixture directory under `std::env::temp_dir()` with a `Drop` guard that restores owner access on directories without following symlinks, as `device_proot.rs` does.
3. Create `<fixture>/data/input.txt` containing `graft-bind-ok\n`.
4. Run `env!("CARGO_BIN_EXE_graft")` with `GRAFT_STORE=<fixture>/store` and these arguments:

   ```text
   run --rm -v <fixture>/data:/data alpine:latest sh -c <script>
   ```

   `<script>`:

   ```sh
   set -e
   cat /data/input.txt > /data/readback.txt
   apk add --no-cache curl
   nslookup dl-cdn.alpinelinux.org > /data/dns.txt
   curl -fsS -o /dev/null -w '%{http_code}' https://dl-cdn.alpinelinux.org/alpine/ > /data/tls.txt
   echo done > /data/done.txt
   ```

5. Assert exit status 0. On failure, include the captured stderr in the message.
6. Assert `readback.txt` is `graft-bind-ok\n`, `dns.txt` contains `Name:`, `tls.txt` is `200`, and `done.txt` exists.
7. Assert `<store>/containers` is empty and `<store>/refs/sha256` holds one mapping.
8. Run `graft run alpine:latest sh -c 'exit 7'` against the same store. Assert status 7 and that stderr has no `graft: pulling` line.

`apk add` installs `curl`, which performs the TLS fetch with certificate verification. The test needs Docker Hub and the Alpine mirror. It does not use the user’s default store. Keep `device_proot.rs` as it is.

## Acceptance criteria

Host tests must cover at least the following.

1. **Help:** `graft --help`, `graft -h`, and `graft run --help` print usage on stdout and exit 0.
2. **Usage errors:** no arguments, an unknown subcommand, `graft run` alone, an unknown flag, `-it`, a flag without a value, and a non-UTF-8 argument exit 125 with a `graft:` message on stderr.
3. **Parsing:** repeated `-e` and `-v` keep their order, the last `-w` wins, and arguments after `IMAGE` that look like flags reach `RunOptions.command` unchanged. No trailing arguments gives `command = None`.
4. **Early validation:** a malformed reference, `-e NOEQUALS`, `-w relative`, `-v host`, a missing bind host, and a bind guest of `/` exit 125 and create no store.
5. **Backend flag:** `graft --backend proot run ...` behaves like `graft run ...`. `--backend native` exits 125 before creating the store. `--backend other` exits 125.
6. **Missing proot:** with no `proot` under `PREFIX` or `PATH`, `graft run` exits 125, stderr mentions `pkg install proot`, and no store is created. `check_host` also rejects an invalid `GRAFT_PROOT_NO_SECCOMP`.
7. **First pull:** with an empty store, `run` pulls from the fake registry, records the mapping, extracts the image, and calls the backend.
8. **Reuse:** a second run of the same reference, including another spelling of it, makes no registry request. `--pull` contacts the registry again and updates the mapping.
9. **Mapping misses:** a missing or malformed mapping, and a missing manifest, config, or layer blob, each cause a new pull. A failed `--pull` leaves the earlier mapping.
10. **Flags reach the backend:** the fake `proot` receives `-0`, a rootfs under `<store>/containers/`, `-w <DIR>`, the user bind after the default binds, the `-e` value, and the trailing command.
11. **TERM:** a host `TERM` appears in the guest environment, `-e TERM=dumb` overrides it, and an unset host `TERM` adds nothing.
12. **Guest status:** a fake `proot` that exits 0, 7, and 143 makes `graft` exit 0, 7, and 143.
13. **Removal:** `<store>/containers` is empty after a successful run, a non-zero guest status, and a backend error such as an image without `env`. The image tree remains.
14. **Setup errors:** a registry 404 and an image with no command exit 125 and leave no container.
15. **Stdout:** a successful run with a silent fake `proot` writes nothing to stdout.
16. **Boundaries:** `cargo tree -p oci-core` shows no `runtime-api` or backend dependency. `graft` gains no runtime dependency.
17. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed. Both device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_run -- --ignored --nocapture` reports `1 passed`.

## How this fits Phase 1

Wave P1 order: `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run`.

This feature finishes Phase 1. `cli-backend-select` later turns `--backend native` into a real choice once Phase 2 has a backend.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #42 | **Implement** the reference mapping, `cached_image`, and `pull_and_record`, with tests. |
| `runtime` | #43 | **No-op.** `RuntimeSpec` and `RuntimeBackend` stay unchanged. Mark as skipped. |
| `backend` | #44 | **Implement** `ProotBackend::check_host` with tests. |
| `cli` | #45 | **Implement** the parser, the execution sequence, the host tests, and `crates/cli/tests/device_run.rs`. |
| `verify` | #46 | **Run** workspace format, build, and test and the acceptance list. Record the device test as manual (D14). |
| `docs` | #47 | **Update** README, add `docs/decisions/005-cli-run.md`, and rewrite `docs/learn/graft-cli-and-runtime-backend.md`. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

The `docs` task rewrites `docs/learn/graft-cli-and-runtime-backend.md` in the existing lesson format: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not add a new lesson file during spec. The lesson should teach:

- **Rust command lines.** `args` versus `args_os`, a hand-written parser, and why guest arguments are passed through untouched.
- **Rust errors and cleanup.** Turning library errors into one message, and removing the container on every return path before `main` returns an `ExitCode`.
- **Exit status.** The 8-bit process exit status, `128 + signal`, and why a runner reserves a code such as 125 for its own failures.
- **Inherited file descriptors.** How stdin, stdout, and stderr pass from the shell through `graft` and `proot` to the guest, and why Graft’s own messages go to stderr.
- **Tags and digests.** Why a tag needs a stored mapping to a manifest digest, and what `--pull` refreshes.
- **Container lifetime.** The shared image tree, the per-run copy, and `-v` as the way to keep files.
- **Guest networking.** How `apk add`, a DNS lookup, and a TLS fetch work inside the guest over the host’s network.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs `graft run` and the device test.

## Touchpoints

- Likely edits: `crates/cli/Cargo.toml`, `Cargo.lock`, `crates/cli/src/main.rs`, `crates/cli/src/spec.rs`, new `crates/cli/src/args.rs` and `crates/cli/src/run.rs`, new `crates/cli/tests/run.rs` and `crates/cli/tests/device_run.rs`, `crates/oci-core/src/store.rs`, `crates/oci-core/src/registry.rs`, `crates/oci-core/src/lib.rs`, `crates/oci-core/tests/pull.rs`, and `crates/backend-proot/src/lib.rs`.
- Docs edits: `README.md` (status, `graft run` usage, host test command, device test command), new `docs/decisions/005-cli-run.md`, `docs/learn/graft-cli-and-runtime-backend.md`, and the status lines in `docs/learn/README.md` and `docs/learn/proot-backend.md`.
- Host tests vs device tests: parsing, pull policy, preparation, cleanup, and exit status run on the host with a fake registry and a fake `proot`. The Phase 1 exit runs only in the ignored device test.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/cli/src/main.rs` — scaffold that parses `--backend`, prints the `run` arguments with exit status 0, and panics with no arguments
- `crates/cli/src/spec.rs` — `to_runtime_spec`, used only by its unit test
- `crates/backend-ptrace` — stub `exec`
- Pull, store, extract, config merge, container preparation, and `ProotBackend::exec` **are** implemented

## Out of scope

- Native backend selection and `graft selftest`
- Container persistence, listing, and reuse
- Additional Docker-compatible flags beyond those listed
- Cross-compile / 16 KB linker flags (`ops-android-build`)
- Marking `cli-run` implemented or ✅ in the backlog during spec

## Open decisions

None. Every choice for this feature is in **Locked decisions** and **Behavior spec**.

---

## Implementation result

### Changes

- `oci-core` adds `cached_image`, `pull_and_record`, and `Store::refs_dir()`. The mapping lives at `<store>/refs/sha256/<key>` and is written through `<store>/tmp/` and a rename. `crates/oci-core/tests/pull.rs` covers hits, shared spellings, misses, and failed pulls.
- `runtime-api` is unchanged. The `runtime` task (#43) was skipped.
- `backend-proot` adds `ProotBackend::check_host()`, which reuses the existing `proot` lookup and environment checks and starts no process. `tests/backend.rs` covers it.
- `graft` replaces the scaffold with `src/main.rs`, `src/args.rs`, and `src/run.rs`, and uses `to_runtime_spec`. `tests/run.rs` starts the built binary. `tests/common/mod.rs` holds the shared fixture image, fake registry, and fake `proot`. `tests/device_run.rs` adds the ignored `phase1_exit` test. `tar` and `flate2` are new dev-dependencies only.
- README, ADR 005, the rewritten `docs/learn/graft-cli-and-runtime-backend.md`, and status lines in `docs/learn/README.md`, `proot-backend.md`, `cargo-workspace-and-crate-boundaries.md`, and `android-host-and-device-probe.md` describe the feature.

### Verification

- [x] How tested: on rustc 1.101, `cargo fmt --all -- --check`, `cargo build --workspace --locked`, `cargo test --workspace --locked` (143 passed, 2 ignored device tests), and `cargo check --workspace --all-targets --target aarch64-linux-android` with the Android NDK compiler. `cargo tree -p oci-core` shows no `runtime-api` or backend dependency, and `graft` has no new runtime dependency. The lesson’s host examples were run.
- [x] What remains manual: `cargo test -p graft --test device_run -- --ignored --nocapture` on an aarch64 Termux phone. Phase 2 waits for that run to pass.

### Deviations from spec

- None in the locked behavior. Clarifications: `RunRequest` keeps raw `-v` values until validation, so a malformed bind is reported with the `oci_core::Error` message. A bind guest error from `merge_config` is relabeled from “working directory” to “bind guest”. `RunContext.store_root` holds a `Result`, so a missing store root is reported after validation and `check_host`. Two further lesson status lines that described the scaffold were updated.

### Follow-ups

- Run the `device_run` test on a phone before starting Phase 2.
- `cli-backend-select` makes `--backend native` available.
- Close task issues #41–#47 with a writer token.

---

## Handoff summary

- Implement `graft run [--rm] [--pull] [-e K=V] [-w DIR] [-v HOST:GUEST] IMAGE [CMD...]` in `crates/cli`: find or pull, extract, prepare, run with `ProotBackend`, remove the container, and exit with the guest status.
- Locked behavior: pull only when missing with a stored reference mapping, always remove the container, use `proot`, exit 125 on Graft failures, and check for `proot` before pulling.
- `oci` #42 adds the reference mapping, `backend` #44 adds `check_host`, `cli` #45 implements the command and tests, `runtime` #43 is a no-op, `verify` #46 runs host checks, and `docs` #47 adds ADR 005 and the updated lesson.
- All four Phase 1 exit items (`apk add`, name resolution, TLS fetch, `-v` bind) are covered by the ignored `device_run` test.
- D1–D14 are locked, and no open decisions remain.
