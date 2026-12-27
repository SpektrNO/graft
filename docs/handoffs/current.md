# Handoff: Run a prepared rootfs with Termux proot and a cleaned environment

**Status:** done  
**Created:** 2026-12-27  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `crates/backend-proot` now implements `ProotBackend::exec`. `oci-core` can already pull, extract, and prepare a container, and `crates/cli/src/spec.rs` maps that container onto `RuntimeSpec`.

All decisions for this feature are in **Locked decisions**. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `proot-backend` |
| Parent issue | #32 — https://github.com/SpektrNO/graft/issues/32 |
| Open tasks | Implementation complete. `spec` (#33), `oci` (#34), `runtime` (#35), `backend` (#36), `cli` (#37), `verify` (#38), and `docs` (#39) remain open because this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`). Close #33–#39 when a writer token is available. Parent #32 stays open until the PR merges. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #33. The spec work is complete, but #33 remains open: this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`), so neither the `status/in-progress` label nor the close could be applied. Close #33 when a writer token is available. Never close parent #32.

`create-feature-issues.sh` always emits `oci`, `runtime`, and `cli` tasks. This feature’s real code belongs in `backend-proot`, with one ignored device test in `cli`. See **Layer ownership** below.

## Intent

After this feature, `ProotBackend::exec` runs a prepared `RuntimeSpec` under Termux `proot` with exactly the prepared guest environment, forwards signals to the guest, and returns the guest’s exit status. Wiring that into `graft run` stays with `cli-run`.

## Goal

Give Graft the fourth Phase 1 slice: the backend that turns a `RuntimeSpec` into a running container process.

## Scope

In scope for this feature:

- Locate the Termux `proot` binary and build its argument list from `RuntimeSpec`.
- Validate the spec before starting anything.
- Give `proot` only the variables it needs, and give the guest only `RuntimeSpec.env`.
- Forward signals sent to Graft to the guest process, and restore the previous signal handlers afterward.
- Return the child’s exit status, using `128 + signal` for a signal death.
- Host tests that run without `proot`, using a fake `proot` script.
- One `#[ignore]` device test that runs Alpine `sh` and `echo` on a phone.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) row `proot-backend`
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) — Sections 2, 3, 4.4, Phase 1 exit
- [docs/learn/proot-backend.md](../learn/proot-backend.md)
- [docs/learn/graft-cli-and-runtime-backend.md](../learn/graft-cli-and-runtime-backend.md)
- [docs/learn/cargo-workspace-and-crate-boundaries.md](../learn/cargo-workspace-and-crate-boundaries.md)
- [docs/learn/signals-and-threads.md](../learn/signals-and-threads.md)
- [docs/decisions/003-oci-runtime-spec.md](../decisions/003-oci-runtime-spec.md)
- [docs/handoffs/archive/2026-12-27-oci-runtime-spec.md](archive/2026-12-27-oci-runtime-spec.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)

## Non-goals

- New `graft` flags or a working `graft run` (`cli-run`).
- Backend selection (`cli-backend-select`) and any change to `backend-ptrace`.
- Pulling, extracting, or preparing images inside the backend.
- Reading or updating the sidecar metadata (`ptrace-fake-root`).
- Synthetic `/proc` or `/sys` files, and extra `proot` options such as `--sysvipc`, `-L`, `-k`, `-R`, or `-S`.
- A startup `ptrace` probe. If `proot` cannot trace, `proot` prints its own error and exits 1.
- A seccomp bridge of Graft’s own.
- Capturing guest output, detaching, or running several containers at once.
- Describing Graft as a security sandbox. `proot` translates paths; it does not isolate a guest.
- Marking the backlog ✅ during spec.

## Locked decisions

Items 1–4 are the user’s decisions. Items 5–16 were settled during spec after checking the Termux `proot` fork. The user accepted items 17 and 18 on 2026-12-27. Implement all of them as written.

1. **Hard links.** Always pass `proot --link2symlink`, so a guest can create hard links on Android.
2. **Signals and signal deaths.** Forward signals. A signal death returns exit status `128 + signal`.
3. **Separate environments.** Graft sets `proot`’s own variables, such as `PROOT_NO_SECCOMP` and a Termux temp directory. The guest sees only the prepared `RuntimeSpec.env`.
4. **Device test.** Add an ignored device test that runs Alpine `sh` and `echo`, separate from the host unit tests.
5. **Argument order.** `proot --kill-on-exit --link2symlink [-0] -r <rootfs> -w <cwd> (-b <host>:<guest>)* <env> -i -- (KEY=VALUE)* <argv...>`. `-0` appears only when `fake_root` is true. Binds keep spec order.
6. **`--kill-on-exit` is included.** Without it, `proot` waits for every leftover guest process and reports the status of whichever process exited last. With it, `exec` returns when the main guest command ends and reports that command’s status.
7. **`meta_db` is ignored.** `proot` has no sidecar support. The backend neither reads nor validates `meta_db`.
8. **Validation rejects bad input.** Empty argv, a missing rootfs, relative paths, and bind paths containing `:` are errors. The backend does not rewrite paths.
9. **`proot` location.** A test override on `ProotHost` wins. Otherwise use `$PREFIX/bin/proot`, then the first `proot` on `PATH`.
10. **`proot` environment.** Start `proot` with an empty environment plus `PROOT_TMP_DIR`, and `PROOT_NO_SECCOMP=1` only when the operator opts in with `GRAFT_PROOT_NO_SECCOMP=1`. The real variable name is `PROOT_TMP_DIR`; `PROOT_TMPDIR` does not exist. No other `PROOT_*` variable is set.
11. **Guest environment wrapper.** Run the guest’s own `/usr/bin/env` or `/bin/env` with `-i --` and the `KEY=VALUE` pairs in front of the guest argv. An image with neither fails before `proot` starts.
12. **Signal target.** `proot` ignores `SIGINT`, `SIGTERM`, and `SIGHUP`, so Graft forwards `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` to the guest process, which is the direct child of `proot` that no longer runs `proot`’s own executable. Kernel-generated signals such as terminal Ctrl-C are not forwarded again.
13. **Signal implementation.** Use the existing `libc` 0.2 dependency inside one private `crates/backend-proot/src/sys.rs` module. No new crate is added.
14. **Exit status.** Return `proot`’s exit code, or `128 + signal` when the `proot` process itself dies by a signal. Termux `proot` already reports a guest signal death as `128 + signal`.
15. **Host tests.** Build the command in a separate function and run `exec` against a fake `proot` shell script. Signal tests run in a re-executed child test process.
16. **Device test placement.** `crates/cli/tests/device_proot.rs` pulls, extracts, and prepares `alpine:latest` itself and reads the guest’s `echo` output from a file in a bound host directory.
17. **`--link2symlink` backing files.** Leave `PROOT_L2S_DIR` unset, so `proot` keeps each backing file next to the linked file.
18. **Images without `env`.** Images with neither `/usr/bin/env` nor `/bin/env` are unsupported in Phase 1.

## Observed proot behavior

These facts were checked on a Linux host against the Termux `proot` fork (commit `60df4f2`) with an Alpine rootfs. The released Termux package version `5.1.107.106` has the same temp variable and signal handling in its source.

- `proot` has no `--` option terminator. The first argument that does not start with `-` begins the guest command.
- `proot` passes its own environment to the guest and always sets `PWD` to the guest cwd.
- `PROOT_TMP_DIR` names the directory for `proot`’s temporary files. A missing directory makes startup fail.
- Any value of `PROOT_NO_SECCOMP`, including `0`, disables `proot`’s seccomp acceleration.
- The Termux package compiles in the loader path `$PREFIX/libexec/proot`, so `PROOT_LOADER` is unnecessary.
- Without `PROOT_L2S_DIR`, `--link2symlink` stores its backing files next to the linked file. The linked names become symlinks to an absolute host path `<dir>/.l2s.<name>NNNN`, which points to `<dir>/.l2s.<name>NNNN.NNNN`. `proot` maps those host paths back into the guest.
- `--link2symlink` also rewrites hard-linked files inside bound host directories, and it allows a hard link from the rootfs into a bind.
- `-b host:guest` splits on the first `:`. A trailing `!` on the guest path changes symlink handling. A later bind to the same guest path replaces an earlier one. A missing bind host is only a warning and is skipped.
- `proot` canonicalizes the rootfs and each bind host. It resolves each bind guest path through intermediate guest symlinks, and through the final component when the bind host is not a directory.
- Before starting the guest, `proot` forks short-lived probe children that keep running `proot`’s executable. The guest child runs that executable until it calls `execvp`.
- `proot` creates missing bind mount points temporarily and removes them on exit.
- A missing cwd is only a warning, and `proot` falls back to `/`.
- `proot`’s event loop ignores most signals, including `SIGINT`, `SIGTERM`, and `SIGHUP`. `SIGQUIT` sent to `proot` kills every guest process and exits 255. `SIGUSR1` and `SIGUSR2` print debug output.
- A signal sent to the guest process, the direct child of `proot`, reaches the guest. If that guest dies from it, `proot` exits with `128 + signal`.
- With `--kill-on-exit`, `sh -c 'sleep 5 & exit 3'` returns 3 immediately. Without it, the same command returned 0 after `sleep` ended.
- BusyBox `env -i -- -K=-v A=b=c ...` and GNU `env -i -- ...` both accept keys and values that start with `-`. A command named exactly `-` is read by `env` as another `-i`. Both keep the guest `argv[0]` unchanged. A missing command exits 127.
- Alpine’s `/usr/bin/env` is an absolute symlink to `/bin/busybox`, and Alpine has no `/bin/env`.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `ProotBackend::exec(&spec)`. Host tests call it with a fake `proot` script. The device test calls it with Termux `proot`. The `graft` CLI behavior stays as it is. |
| Inputs | A `RuntimeSpec` and a `ProotHost` (`PREFIX`, `PATH`, `TMPDIR`, `GRAFT_PROOT_NO_SECCOMP`, optional `proot` override). |
| Outputs | `Ok(status)` once `proot` has run, or `Err(message)` when the spec or host setup is invalid or `proot` cannot be started. Guest stdin, stdout, and stderr are inherited. |
| Acceptance | See **Acceptance criteria**. Host tests are required for `verify`. The device test is manual on a phone. |

### Execution sequence

1. Validate the spec.
2. Find the guest `env` binary.
3. Locate `proot` and choose its environment.
4. Build the argument list.
5. Take the process-wide execution lock and install the signal handlers.
6. Spawn `proot` with `std::process::Command`, inheriting stdin, stdout, and stderr and leaving the host working directory unchanged.
7. Wait for `proot` to exit, forwarding recorded signals to the guest.
8. Restore the previous signal handlers and release the lock.
9. Return the exit status.

Steps 1–4 happen before any handler is installed or any process is started.

### Validation

| Input | Rule |
|-------|------|
| `entrypoint_argv` | Non-empty, and `argv[0]` is non-empty. No argument contains NUL. `argv[0]` does not contain `=`, because `env` would read it as an assignment. `argv[0]` is not exactly `-`, because `env` would read it as `-i`. |
| `rootfs` | Absolute path to an existing directory (`fs::metadata` follows a symlink). |
| `cwd` | Starts with `/` and contains no NUL. Passed through unchanged. |
| `binds[i].host` | Absolute path that exists (`fs::metadata`). Contains no `:` and no NUL. |
| `binds[i].guest` | Starts with `/` and contains no `:` and no NUL. Does not end with `!`. Its lexically normalized path is not `/`, so `//`, `/.`, and `/..` are also rejected. |
| `env` | Each key is non-empty and contains no `=` and no NUL. Each value contains no NUL. |
| `fake_root` | Any value. |
| `meta_db` | Ignored. |

Relative host paths are rejected rather than made absolute, because `prepare_container` already returns absolute paths and a relative path would depend on the caller’s working directory. Check `:` and NUL in host paths on the raw bytes. Keep host paths as `OsString` so non-UTF-8 paths survive.

### Argument list

```text
<proot> --kill-on-exit --link2symlink [-0] -r <rootfs> -w <cwd> [-b <host>:<guest>]... <env> -i -- [KEY=VALUE]... <argv0> [args]...
```

| Spec field | `proot` argument |
|------------|------------------|
| (always) | `--kill-on-exit`, then `--link2symlink` |
| `fake_root = true` | `-0` |
| `fake_root = false` | omitted |
| `rootfs` | `-r <rootfs>` |
| `cwd` | `-w <cwd>` |
| each bind, in spec order | `-b <host>:<guest>`, always with both sides |
| `env` | `KEY=VALUE` after `<env> -i --`, in spec order |
| `entrypoint_argv` | appended unchanged at the end |

Each flag and each value is a separate argument. Do not go through a shell. Do not add other `proot` options.

Example: `fake_root = true`, rootfs `/s/containers/1/rootfs`, cwd `/root`, one bind `/dev/null` → `/dev/null`, env `PATH=/usr/bin:/bin`, argv `["sh", "-c", "echo hi"]` becomes:

```text
/data/data/com.termux/files/usr/bin/proot --kill-on-exit --link2symlink -0 -r /s/containers/1/rootfs -w /root -b /dev/null:/dev/null /usr/bin/env -i -- PATH=/usr/bin:/bin sh -c "echo hi"
```

### Locating proot

A usable binary is a regular file (`fs::metadata`) with at least one execute bit (`mode & 0o111 != 0`).

1. If `ProotHost.proot_override` is `Some(path)`, use it. It must be absolute and usable, otherwise fail. Do not fall back.
2. If `PREFIX` is an absolute path and `$PREFIX/bin/proot` is usable, use that.
3. Otherwise search `PATH` with `std::env::split_paths`. Skip empty and relative entries. Use the first usable `<entry>/proot`.
4. Otherwise fail with a message that says `proot` was not found and suggests `pkg install proot`.

The override exists for tests. There is no environment variable for choosing `proot`.

### proot environment

Call `Command::env_clear()` and then set only these variables:

| Variable | Value | When |
|----------|-------|------|
| `PROOT_TMP_DIR` | the chosen temp directory | always |
| `PROOT_NO_SECCOMP` | `1` | only when `GRAFT_PROOT_NO_SECCOMP` is `1` |

Temp directory, first match wins. A candidate must be an absolute path to an existing directory. Graft does not create it.

1. `$TMPDIR`
2. `$PREFIX/tmp`
3. `/tmp`
4. Otherwise fail with a message naming `TMPDIR`.

On Termux, `TMPDIR` is normally `$PREFIX/tmp`. On a Linux host without `TMPDIR`, `/tmp` is used.

`GRAFT_PROOT_NO_SECCOMP`:

| Host value | Result |
|------------|--------|
| unset, empty, or `0` | `PROOT_NO_SECCOMP` is not set (default) |
| `1` | `PROOT_NO_SECCOMP=1` |
| anything else | error naming the variable |

The default leaves `proot`’s seccomp acceleration on, matching the plan’s “if the device needs it” and proot-distro’s opt-in. The `GRAFT_` prefix matches `GRAFT_STORE` and `GRAFT_DNS_FALLBACK`. A host `PROOT_NO_SECCOMP` is not passed through.

`PROOT_LOADER` and `PROOT_L2S_DIR` are not set. The Termux package knows its loader path, and `--link2symlink` works without a separate storage directory. Leaving `PROOT_L2S_DIR` unset means Graft writes nothing into the rootfs before starting. The known cost is that removing a directory that holds the backing file of a hard link whose other name lives elsewhere can leave that other name dangling.

No other host variable reaches `proot`. In particular `LD_PRELOAD`, `LD_LIBRARY_PATH`, `PATH`, `HOME`, and `TERM` are absent. `proot` does not need `PATH` because the guest `env` path is absolute.

### Guest environment

The guest command is wrapped by the guest’s own `env`:

```text
<env> -i -- KEY=VALUE KEY2=VALUE2 <argv0> [args]...
```

`<env>` is the first of `/usr/bin/env` and `/bin/env` that resolves to an executable regular file inside the guest. Pass that guest path itself, not the resolved target, so BusyBox sees the `env` applet name.

**Resolution.** Walk the candidate one component at a time in guest space:

- For lookup only, canonicalize `rootfs` and each bind host on the host filesystem, as `proot` does. The arguments passed to `proot` stay unchanged.
- Resolve each bind guest path the way `proot` does, installing shorter guest paths before longer ones and using the binds already installed. Follow intermediate guest symlinks. Follow a symlink in the final component only when the bind host is not a directory. A missing component is kept as given. A bind whose guest path cannot be resolved is skipped.
- Map a guest path to a host path with the bind whose resolved guest path is the longest component-wise prefix. If two binds have the same guest path, the later one wins. With no matching bind, use `rootfs`. A missing parent of a bind mount point counts as a directory.
- Inspect each component with `symlink_metadata`.
- On a symlink, read its target. An absolute target restarts at guest `/`. A relative target continues from the symlink’s directory.
- If an absolute target names a `--link2symlink` backing file, `.l2s.<name>NNNN` or `.l2s.<name>NNNN.<count>`, and lies inside the canonical rootfs or a canonical bind host, map it back to the matching guest path before following it.
- `.` stays put and `..` goes up one guest component, stopping at `/`.
- After 40 symlinks, treat the candidate as absent.
- The final node must be a regular file with the owner execute bit (`0o100`), which is what `proot` checks.

This handles Alpine’s `/usr/bin/env -> /bin/busybox` and Debian’s `/bin -> usr/bin`. Any lookup error makes that candidate absent.

**Missing `env`.** If neither candidate exists, fail before starting `proot` with a message that the rootfs has no executable `/usr/bin/env` or `/bin/env`. Scratch and distroless images therefore cannot run in this feature. Falling back to `proot`’s own environment would expose `PROOT_TMP_DIR` and `PWD` to the guest and would let guest `LD_*` values affect `proot`.

**Edge cases.**

| Case | Behavior |
|------|----------|
| Key or value starts with `-` | Allowed. `--` ends `env`’s options. |
| Value contains `=` or is empty | Allowed. |
| Key is empty or contains `=` | Validation error. |
| Empty `env` | `<env> -i -- <argv0> ...`. The guest starts with no variables. |
| Repeated key | Passed in order. `env` keeps the last value. |
| `argv[0]` without `/` | `env` searches the guest `PATH` from `RuntimeSpec.env`. If `PATH` is absent, the guest libc’s default search path applies. |
| `argv[0]` with `/` | Used as given, relative to the guest cwd when not absolute. |
| `argv[0]` starts with `-` | Allowed, because `--` precedes it, except for exactly `-`. |
| `argv[0]` is `-` | Validation error. |
| `argv[0]` contains `=` | Validation error. |
| `argv[0]` identity | The guest receives `argv[0]` unchanged. |
| Command not found | `env` exits 127 and `exec` returns `Ok(127)`. |
| Guest `LD_PRELOAD` or `LD_LIBRARY_PATH` | Passed to the guest only. |

Graft adds no variables to `RuntimeSpec.env`. A shell inside the guest may set its own `PWD` or `SHLVL` after it starts.

### Signals

Forward these six signals: `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, `SIGTERM`. Leave every other signal alone, including the job-control signals `SIGTSTP`, `SIGCONT`, `SIGTTIN`, and `SIGTTOU`, and `SIGWINCH`.

**Target.** `proot` ignores most of these signals, so Graft sends them to the guest process. Find it by scanning `/proc/<pid>/stat` for processes whose parent pid is the `proot` pid. Parse the parent pid after the last `)` in `stat`. Keep only children whose `/proc/<pid>/exe` differs from `/proc/<proot>/exe`, and send the signal with `kill` to each of them. When `/proc/<pid>/exe` cannot be read, as after a multithreaded process’s main thread exits, read `/proc/<pid>/task/<tid>/exe` from a live thread instead. This skips `proot`’s startup probes and holds signals until the guest has been executed. Normally there is exactly one guest, and it keeps the same pid when `env` replaces itself with the guest command. Comparing executables was chosen over checking `TracerPid` so the host tests do not need `ptrace`.

**Terminal Ctrl-C.** `proot` and the guest stay in Graft’s process group. When the user presses Ctrl-C, the kernel sends `SIGINT` to that whole group, so the guest already receives it. The handler reads `si_code` and drops any signal whose `si_code` is `SI_KERNEL`. Signals sent by another process with `kill` (`SI_USER`) or `tgkill` (`SI_TKILL`) are forwarded. Graft’s handler also keeps Ctrl-C from ending Graft before the guest exits.

**Previously ignored signals.** If a signal’s current disposition is `SIG_IGN`, leave it ignored and do not forward it. The guest inherits that ignore, which preserves `nohup` behavior.

**Other previous dispositions.** Replace `SIG_DFL` or an existing handler for the duration of `exec`, and restore the saved `sigaction` afterward on every return path.

**Mechanism.**

- Add `libc = "0.2"` to `crates/backend-proot/Cargo.toml`. It is already locked at 0.2.192.
- Put every `unsafe` block of the library in a private `crates/backend-proot/src/sys.rs`. The rest of the library calls safe functions from it. The signal integration tests call `libc` directly.
- Install handlers with `sigaction`, `SA_SIGINFO | SA_RESTART`, and an empty mask. Install them before spawning `proot`. `execve` resets caught handlers to default in `proot`, so the guest starts with default dispositions.
- The handler only sets a bit in a static `AtomicU32` with `fetch_or`. It does not allocate, lock, or call `kill`.
- The wait loop calls `Child::try_wait`. If `proot` is still running, it takes the pending bits with `swap(0)` and forwards them in ascending signal order. If no guest child exists yet, it puts the bits back. Then it sleeps 10 ms.
- Polling works even when the handler runs on another thread, where a blocking `waitpid` would not be interrupted.
- A guard restores the saved dispositions in `Drop`. Clear the pending bits before installing and after restoring.
- If installing a handler fails, restore the ones already installed and return an error.
- A static `Mutex<()>` serializes `exec` calls in one process, because signal dispositions are process-wide. Recover a poisoned lock with `into_inner`.
- Do not use `pre_exec`, and do not change the process group.

**Why `libc`.** `std` cannot install signal handlers. `signal-hook` adds crates and does not cleanly restore a previous disposition, and `ctrlc` covers only interrupt signals. `libc` is already in `Cargo.lock` and builds on rustc 1.83 and on `aarch64-linux-android`. The plan names `backend-ptrace/src/sys/` as the only unsafe module for ptrace. `oci-core` already calls `libc` for `mkfifo` and `getuid`, and this feature confines its signal calls to `backend-proot`’s own `sys.rs`. ADR 004 records this exception.

**Known limits.**

- A process that signals Graft’s whole process group with `kill` causes the guest to receive that signal twice.
- Ctrl-\ sends `SIGQUIT` to `proot`, which kills every guest process and exits 255. Graft does not change that.
- Repeated identical signals within one polling interval are forwarded once.
- If `/proc` cannot be read, no signal is forwarded and `exec` still waits for `proot`.
- If Graft is killed by `SIGKILL` or another signal it does not forward, `proot` and the guest keep running. Tying `proot`’s lifetime to Graft would need `pre_exec`.

### Exit status

| Outcome | `exec` returns |
|---------|----------------|
| `proot` exits normally with code `n` | `Ok(n)` |
| The `proot` process dies from signal `s` | `Ok(128 + s)` |
| The guest dies from signal `s` inside `proot` | `Ok(128 + s)`, because Termux `proot` exits with that code |
| `proot` fails to start the guest, for example an unknown option or denied `ptrace` | `Ok(1)`, with `proot`’s message on stderr |
| Guest command not found by `env` | `Ok(127)` |
| Invalid spec or host setup, or `spawn`/`try_wait` fails | `Err(message)` |

Use `ExitStatus::code()` and `ExitStatusExt::signal()`. Older `proot` builds that do not translate guest signal deaths return whatever code they produce; Graft passes it through.

### Host context for tests

`ProotBackend::default()` reads the process environment on each `exec` call through `ProotHost::from_process()`. Tests build a `ProotHost` directly and use `ProotBackend::with_host(host)`, so they never change the test process environment.

| Field | Type | Production source |
|-------|------|-------------------|
| `proot_override` | `Option<PathBuf>` | `None` |
| `prefix` | `Option<PathBuf>` | `PREFIX` |
| `path` | `Option<OsString>` | `PATH` |
| `tmpdir` | `Option<PathBuf>` | `TMPDIR` |
| `no_seccomp` | `Option<OsString>` | `GRAFT_PROOT_NO_SECCOMP` |

`from_process` turns empty values into `None`. `ProotHost` derives `Default`, `Debug`, and `Clone`.

## Errors

`RuntimeBackend::exec` returns `Result<i32, String>`. Build messages with `format!` and name the offending value or path. Do not add `thiserror`, since every error is converted to `String` at the trait boundary.

| Condition | Message mentions |
|-----------|------------------|
| Empty argv or empty `argv[0]` | no command |
| NUL in any field | the field name |
| `argv[0]` contains `=` or is `-` | the command |
| Relative or missing rootfs | the rootfs path |
| Relative cwd | the cwd |
| Invalid bind | the bind path |
| Invalid env key | the key |
| No guest `env` | `/usr/bin/env` and `/bin/env` |
| `proot` not found or bad override | `proot` and the searched locations |
| No temp directory | `TMPDIR` |
| Invalid `GRAFT_PROOT_NO_SECCOMP` | `GRAFT_PROOT_NO_SECCOMP` |
| Signal handler setup, spawn, or wait failure | the operation and the OS error |

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `backend-proot`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `ProotBackend` | struct, `Debug + Default` | caller | `Default` reads the process environment at `exec` time. |
| `ProotBackend::with_host(ProotHost)` | `ProotBackend` | tests | Uses the given host values. |
| `ProotHost` | see above | process or tests | `ProotHost::from_process()`. |
| `RuntimeBackend::exec` | `Result<i32, String>` | unchanged trait | Runs the sequence above. |
| `build_command(&RuntimeSpec, &ProotHost)` | `Result<ProotCommand, String>` | crate-private | Validates and returns `program: PathBuf`, `args: Vec<OsString>`, `env: Vec<(OsString, OsString)>`. Starts no process. |
| `should_forward(si_code: i32)` | `bool` | crate-private | `false` only for `SI_KERNEL`. |

Suggested layout: `src/lib.rs` (public API and `exec`), `src/command.rs` (validation, lookup, argument list), `src/guest.rs` (guest `env` resolution), `src/signals.rs` (wait loop and `/proc` scan), `src/sys.rs` (unsafe signal calls).

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change to `BindMount`, `RuntimeSpec`, or `RuntimeBackend`. |
| `oci-core` | No change. |
| `backend-ptrace` | No change. |
| `graft` (cli) | Only the new integration test `crates/cli/tests/device_proot.rs`. `main` and `spec.rs` stay as they are. |

## Host tests

Host tests run on Linux and on Termux without `proot`.

- Unit tests in `backend-proot` cover `build_command`, guest resolution, and `should_forward`.
- `crates/backend-proot/tests/backend.rs` runs `exec` against a fake `proot` script.
- `crates/backend-proot/tests/signals.rs` holds the signal tests.

Fixtures:

- Create each fixture in a unique directory under `std::env::temp_dir()` and remove it on drop. Use an absolute fixture path.
- The fixture rootfs contains an executable `usr/bin/env` file unless a test says otherwise.
- The fake `proot` is a shell script with mode `0o755`. Find `sh` on the test process `PATH` and write that absolute path in the shebang, because Android has no `/bin/sh`. Embed absolute paths for any other tool the script uses, because the script starts without `PATH`.
- Hold one static test mutex while writing and running each fake script, so a concurrent fork cannot leave the script open for writing and cause `ETXTBSY`.
- To record arguments, the script writes each argument on its own line to a file. To record its environment, the script copies `/proc/$$/environ` to a file with an absolute `cat`. End each recording script with an explicit `exit`, so the shell does not replace itself with its last command.

Signal test isolation:

- Each signal test re-executes `std::env::current_exe()` with `--exact <name> --nocapture` and `GRAFT_TEST_SIGNAL_CHILD=1`, following `host_environment_does_not_leak` in `crates/oci-core/tests/config.rs`. Start that child with `process_group(0)`. The parent asserts success and `1 passed`.
- Inside the child, first reset all six forwarded signals to `SIG_DFL` with `libc::signal`, in case the test runner inherited an ignored signal. The ignored-signal test then sets `SIGHUP` to `SIG_IGN` itself.
- Run `exec` on a spawned thread. The fake script records its pid in a ready file. Wait until that file holds a pid and that pid has a child whose `/proc/<pid>/comm` is `sleep`, then send the signal to the test child’s own pid with `libc::kill`.
- The fake `proot` for forwarding installs a no-op trap and then runs `sleep` in the foreground:

  ```sh
  trap ':' HUP INT QUIT USR1 USR2 TERM
  echo $$ > <ready-file>
  <fixture>/sleep 10
  exit $?
  ```

  The trap keeps the shell alive when it receives one of these signals, and `execve` resets caught signals to default in `sleep`. Do not start `sleep` with `&`: a non-interactive shell starts background jobs with `SIGINT` and `SIGQUIT` ignored. `<fixture>/sleep` is a copy of the host `sleep`, so the fake guest has its own executable even when `sh` and `sleep` are one multi-call binary.
- Every wait in a test has a 10 second deadline.
- Check dispositions by reading `SigCgt` and `SigIgn` from `/proc/self/status`.

## Device test

File: `crates/cli/tests/device_proot.rs`. One test named `alpine_sh_and_echo`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device with proot and network access"]`.

The user runs this on the phone from the repository root:

```bash
pkg install proot
cargo test -p graft --test device_proot -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately with a clear message unless `cfg!(target_arch = "aarch64")`, because pull only fetches `linux/arm64`.
2. Create a unique fixture directory under `std::env::temp_dir()` and use `<fixture>/store` as the store root. On Termux the temp directory is `$PREFIX/tmp`, which is private and executable. Remove the fixture in a `Drop` guard, restoring owner read, write, and execute on directories first and never following symlinks.
3. `oci_core::pull("alpine:latest", &PullOptions { store_root, registry_base_url: None })`.
4. `Store::open` and `oci_core::extract(&store, &pulled.manifest_digest, &pulled.layers)`.
5. Create an empty host output directory inside the fixture.
6. `prepare_container` with `HostContext::from_process()` and `RunOptions` that sets:
   - `command`: `["sh", "-c", "echo graft-device-ok > /graft-out/echo.txt && id -u > /graft-out/uid.txt && cat /proc/$$/environ > /graft-out/env.bin && exit 0"]`. The trailing `exit 0` keeps the shell from replacing itself with `cat`.
   - `env`: `["GRAFT_DEVICE_TEST=1"]`
   - `binds`: the output directory at `/graft-out`
   - `fake_root`: `true`
7. Copy the `PreparedContainer` fields into a `RuntimeSpec` in the test, with `meta_db: Some(...)`. `to_runtime_spec` is private to the `graft` binary, so the integration test cannot call it.
8. Call `ProotBackend::default().exec(&spec)` and assert `Ok(0)`.
9. Read the output files on the host:
   - `echo.txt` is `graft-device-ok\n`.
   - `uid.txt` is `0\n`.
   - `env.bin`, split on NUL, equals the spec’s `KEY=VALUE` list. `/proc/$$/environ` shows the environment the shell was started with.
10. Replace `entrypoint_argv` with `["sh", "-c", "exit 7"]`, run `exec` again, and assert `Ok(7)`.
11. `remove_container` and let the guard delete the fixture.

The test needs network access to Docker Hub. It does not use the user’s default store.

## Acceptance criteria

Host tests (`cargo test -p backend-proot`) must cover at least the following.

1. **Argument order:** a spec with `fake_root = true` and two binds produces exactly the argument list in **Argument list**.
2. **No fake root:** `fake_root = false` omits `-0` and changes nothing else.
3. **meta_db ignored:** `None` and `Some` of a missing path produce the same command.
4. **argv validation:** empty argv, empty `argv[0]`, NUL in an argument, and `argv[0]` of `a=b` or `-` fail.
5. **Path validation:** a missing rootfs, a rootfs that is a file, a relative rootfs, and a relative cwd fail.
6. **Bind validation:** a relative or missing host, a relative guest, guest `/` and other spellings of it such as `//`, `/.`, and `/..`, a `:` in either side, and a guest ending in `!` fail.
7. **env validation:** an empty key, a key containing `=`, and NUL in a key or value fail.
8. **env edge cases:** key `-K` with value `-v`, value `b=c`, and an empty value appear unchanged after `--`. An empty env puts `argv[0]` directly after `--`.
9. **Guest env lookup:** `/usr/bin/env` is preferred. `/bin/env` is used when `/usr/bin/env` is absent. An absolute symlink `/usr/bin/env -> /bin/busybox` resolves, and so does a relative directory symlink `usr -> system/usr`. A symlink loop, a non-executable file, and a missing `env` fail.
10. **Lookup through binds:** a bind of a host directory containing `env` at `/usr/bin` makes `/usr/bin/env` available. A bind host that is a symlink works the same way. A bind at `/usr/bin` when `/usr` is a symlink to `/u` lands at `/u/bin`, as in `proot`, so an empty bind there hides the rootfs `env`. A file bind onto a guest symlink replaces that symlink’s target.
    **link2symlink chains:** an `env` binary replaced by a `.l2s` chain with absolute host targets still resolves.
11. **proot location:** the override wins over `PREFIX`, and `PREFIX/bin/proot` wins over `PATH`. A missing `PREFIX/bin/proot` falls back to `PATH`. A bad override fails without fallback. No binary anywhere fails.
12. **proot environment:** the command environment is exactly `PROOT_TMP_DIR`. With `no_seccomp = "1"` it also has `PROOT_NO_SECCOMP=1`. `"0"` leaves it out, and `"yes"` fails.
13. **Temp directory:** `TMPDIR` wins over `$PREFIX/tmp`, and `$PREFIX/tmp` is used when `TMPDIR` is absent or missing. When neither exists, `/tmp` is used if the host has it, and otherwise `build_command` fails.
14. **Fake proot receives the command:** the recorded arguments and `/proc/$$/environ` match `build_command`. No guest variable and no host variable appear in the fake `proot` environment.
15. **Exit codes:** a fake `proot` that exits 0, 7, and 143 returns `Ok(0)`, `Ok(7)`, and `Ok(143)`.
16. **Signal death of proot:** a fake `proot` that runs `kill -KILL $$` returns `Ok(137)`.
17. **Forwarding:** for each of `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM`, sending the signal to the test child while the fake `proot` ignores it ends the fake guest, and `exec` returns `Ok(128 + signal)`. A signal sent while the fake `proot` runs a probe child that shares its executable is held until the guest starts. A guest whose main thread has exited is still found through a live thread.
18. **Kernel signals:** `should_forward(SI_KERNEL)` is false, and `should_forward(SI_USER)` and `should_forward(SI_TKILL)` are true.
19. **Restoration:** `SigCgt` and `SigIgn` after `exec` equal their values before `exec`. While `exec` is running, `SigCgt` includes the six forwarded signals.
20. **Ignored signals stay ignored:** with `SIGHUP` ignored before `exec`, the fake guest’s `/proc/<pid>/status` shows `SIGHUP` ignored, and `SIGHUP` is still ignored after `exec`.
21. **Invalid spec starts nothing:** a validation error leaves the fake `proot`’s record file absent.
22. **Boundaries:** `cargo tree -p backend-proot` shows only `runtime-api` and `libc`. `backend-proot` has no `oci-core` dependency.
23. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed. The device test is reported as ignored. `graft --help` and the current `graft run` stub behave as before.

Manual device acceptance: on a phone, `cargo test -p graft --test device_proot -- --ignored --nocapture` reports `1 passed`. The full Phase 1 exit (`apk add`, DNS, TLS) remains for `cli-run`.

## How this fits Phase 1

Wave P1 order: `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run`.

This feature consumes the `RuntimeSpec` that `oci-runtime-spec` produces. `cli-run` will parse flags into `RunOptions`, call pull, extract, and `prepare_container`, map the result with `to_runtime_spec`, call `ProotBackend::default().exec(&spec)`, remove the container when asked, and exit with the returned status.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #34 | **No-op.** `oci-core` already prepares everything the backend needs. Close as skipped. |
| `runtime` | #35 | **No-op.** `RuntimeSpec` and `RuntimeBackend` stay unchanged. Close as skipped. |
| `backend` | #36 | **Implement.** `crates/backend-proot` with the `libc` dependency, command building, guest `env` lookup, signal forwarding, exit status, and the host tests. |
| `cli` | #37 | **Device test only.** Add `crates/cli/tests/device_proot.rs`. Add no flags and leave `main` behavior unchanged. |
| `verify` | #38 | **Run** workspace format, build, and test and the acceptance list. Record the device test as manual. |
| `docs` | #39 | **Update** README, add `docs/decisions/004-proot-backend.md`, and rewrite `docs/learn/proot-backend.md`. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

The `docs` task updates `docs/learn/proot-backend.md` in the existing lesson format: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not add a new lesson file during spec. The lesson should teach:

- **Rust processes.** `std::process::Command`, `env_clear`, `spawn`, `try_wait`, and `ExitStatusExt::signal`.
- **Rust safety.** Why signal handling needs `unsafe`, why it is confined to `sys.rs`, and how a `Drop` guard restores handlers.
- **Process environment.** How `execve` receives argv and envp, and why the `env -i --` wrapper separates `proot`’s variables from the guest’s.
- **Hard links and symlinks.** What a hard link is, why Android refuses it, and how `--link2symlink` imitates one.
- **Signals and process groups.** The kernel’s delivery of Ctrl-C to the foreground process group, `si_code`, async-signal safety, and why the signal goes to `proot`’s child.
- **Wait status.** How a normal exit and a signal death are encoded, and the `128 + signal` convention.
- **Guest path resolution.** Following an absolute symlink inside a rootfs.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test. Keep the existing notes on `SIGSYS`, `ptrace` availability, and the supported Termux host.

## Touchpoints

- Likely edits: `crates/backend-proot/Cargo.toml`, `Cargo.lock`, `crates/backend-proot/src/lib.rs`, new modules under `crates/backend-proot/src/`, `crates/backend-proot/tests/backend.rs`, `crates/backend-proot/tests/signals.rs`, and `crates/cli/tests/device_proot.rs`.
- Docs edits: `README.md` (backend status, host test command, device test command, `GRAFT_PROOT_NO_SECCOMP`), new `docs/decisions/004-proot-backend.md`, `docs/learn/proot-backend.md`, and the `backend-proot` status line in `docs/learn/README.md`.
- Host tests vs device tests: command building, validation, environment separation, exit status, and signal forwarding run on the host with a fake `proot`. Real `proot` execution runs only in the ignored device test.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/backend-proot/src/lib.rs` — implemented `exec`
- `crates/backend-ptrace` — stub `exec`
- `crates/runtime-api/src/lib.rs` — types only
- `crates/cli/src/main.rs` — scaffold that parses `--backend` and prints the `run` arguments with exit status 0
- Pull, store, extract, config merge, and container preparation **are** implemented

## Out of scope

- `graft run` flags and execution
- Native ptrace and sidecar metadata
- Images without a guest `env` binary
- Extra `proot` extensions and synthetic `/proc` or `/sys` files
- Cross-compile / 16 KB linker flags (`ops-android-build`)
- Marking `proot-backend` implemented or ✅ in the backlog during spec

## Open decisions

None. Every choice for this feature is in **Locked decisions** and **Behavior spec**.

---

## Implementation result

### Changes

- `backend-proot` implements `ProotBackend::exec`. `src/command.rs` validates the spec, locates `proot`, and builds the argument list and the minimal `proot` environment. `src/guest.rs` resolves the guest `/usr/bin/env` or `/bin/env` through symlinks, binds, and `--link2symlink` chains. `src/signals.rs` polls `proot` and forwards signals to its child. `src/sys.rs` confines the `libc` signal calls and restores dispositions in `Drop`.
- `ProotHost` and `ProotBackend::with_host` let tests supply host facts. `libc = "0.2"` is the only new dependency of the crate.
- `crates/backend-proot/tests/backend.rs` and `tests/signals.rs` run `exec` against a fake `proot` script, with shared fixtures in `tests/common/mod.rs`.
- `crates/cli/tests/device_proot.rs` adds the ignored Alpine device test. `oci-core`, `runtime-api`, `backend-ptrace`, and the `graft` binary were not changed.
- README, ADR 004, `docs/learn/proot-backend.md`, and the status lines in `docs/learn/README.md`, `docs/learn/image-config-and-runtime-spec.md`, and `docs/learn/graft-cli-and-runtime-backend.md` describe the feature.

### Verification

- [x] How tested: `cargo fmt --all -- --check`; `cargo test -p backend-proot` on rustc 1.83 (34 passed: 25 unit, 5 in `tests/backend.rs`, 4 in `tests/signals.rs`); `cargo check -p backend-proot --all-targets --target aarch64-linux-android`; `cargo tree -p backend-proot` shows only `libc` and `runtime-api`; `cargo +stable build --workspace`; `cargo +stable test --workspace` (107 passed, 1 ignored device test); `cargo +stable run -p graft -- --help` and `cargo +stable run -p graft -- run alpine:latest sh` behave as before. The workspace was built with stable rustc 1.101 because the locked `zeroize` 1.9.2 requires 1.85. A throwaway, uncommitted test against a Termux `proot` fork build and an x86_64 Alpine rootfs confirmed environment separation, fake root, exit codes 0, 7, and 127, `--link2symlink`, and forwarding of all six signals. The lesson’s host examples were run.
- [x] What remains manual: `cargo test -p graft --test device_proot -- --ignored --nocapture` on an aarch64 Termux phone.

### Deviations from spec

- None in the locked behavior. Clarifications: NUL in `rootfs` is rejected during validation; `tests/backend.rs` compares the recorded arguments and environment with the specified layout, since `build_command` is crate-private; the signal test readiness check also accepts a `sleep` child identified by `/proc/<pid>/cmdline` or `exe`, for multi-call binaries.

### Follow-ups

- `cli-run` parses flags into `RunOptions`, prepares the container, and calls `ProotBackend::default().exec(&spec)`.
- Close task issues #33–#39 with a writer token.

---

## Handoff summary

- Implement `ProotBackend::exec` in `backend-proot`: `proot --kill-on-exit --link2symlink [-0] -r <rootfs> -w <cwd> -b <host>:<guest>...` followed by the guest `env -i -- KEY=VALUE... argv`.
- `proot` gets only `PROOT_TMP_DIR` and, when `GRAFT_PROOT_NO_SECCOMP=1`, `PROOT_NO_SECCOMP=1`. The guest gets only `RuntimeSpec.env`. Images without `/usr/bin/env` or `/bin/env` fail.
- Forward six signals to `proot`’s child with `libc` confined to `src/sys.rs`, skip kernel-generated signals, restore handlers, and return `128 + signal` for signal deaths.
- `backend` #36 implements with fake-`proot` host tests; `cli` #37 adds the ignored Alpine device test; `oci` #34 and `runtime` #35 are no-ops; `verify` #38 runs the host checks; `docs` #39 adds ADR 004 and the updated lesson.
- No new CLI flags and no open decisions remain.
