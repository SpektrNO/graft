# Handoff: `--backend proot|native` selects the runtime implementation

**Status:** done  
**Created:** 2026-12-31  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The `cli-backend-select` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "`--backend proot|native` selects the runtime implementation". The implementable contract is this handoff, plus the design sources named below.

`graft` parses `--backend proot` and immediately rejects `--backend native` with `the native backend is not available yet`. Help names only `proot`. `RunContext` always holds `ProotBackend`. Foreground `graft run` calls `ProotBackend::exec`. `graft tui` calls `exec_captured`. Detached containers call `exec_detached`. `PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. It rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, presents virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar, emulates refused `chown` and `mknod`, repairs Android seccomp `SIGSYS`, follows every TID, keeps per-TID scratch, lets a non-leader thread `execve`, delivers ordinary signals, rewrites pathname `AF_UNIX` addresses, rewrites `accept` to `accept4`, and keeps `SCM_RIGHTS` on procfs dirfd lookup. `openat2` stays cancelled with `-ENOSYS`. There is no `backend-native` crate. Native work lives in `backend-ptrace`.

The skill’s canonical branch is `feature/cli-backend-select`. This spec PR uses `cursor/cli-backend-select-spec-c2eb`.

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, and D6 A on 2026-12-31. Those choices are locked below. No open decisions remain. The decision record is [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md).

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `cli-backend-select` |
| Parent issue | #112 — https://github.com/SpektrNO/graft/issues/112 |
| Open tasks | none. Spec #113, runtime #114, cli #115, verify #116, and docs #117 are done. Parent feature: #112 stays open until this implementation lands. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. CLI features skip `oci` and `backend`. Parent feature: #112. The parent issue stays open until implementation lands.

Spec #113 is closed. Parent feature: #112 stays open until implementation lands.

## Intent

After this feature, `graft --backend native run` starts the same prepared `RuntimeSpec` through `PtraceBackend::exec`. Omitting `--backend`, or passing `--backend proot`, still uses Termux `proot`.

## Goal

Let a phone user choose the native tracer from the CLI now that the Phase 2 slices through Unix sockets have device tests. Plan Section 5 says `--backend native` runs the same spec without `proot`. ADR 005 kept native rejected until this feature. The default stays `proot`.

## Scope

In scope for this feature:

- Accept `--backend native` as a parsed name instead of rejecting it as unavailable (D6 A).
- Keep `proot` as the default when `--backend` is omitted.
- Dispatch a prepared `RuntimeSpec` for a foreground `graft run` to `ProotBackend` or `PtraceBackend` (D1 A).
- Reject `--backend native` on `graft run -d` and `graft tui` with `the native backend does not support this command yet` (D2 A).
- Add `PtraceBackend::check_host` and run it before the store is opened (D3 A).
- Leave `runtime-api` unchanged (D4 A).
- Keep Graft’s exit-status rules: the guest status is returned unchanged, and a Graft failure exits 125 with a `graft:` line.
- Host tests, the D5 A phone command through `graft run`, an ADR, and later a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `cli-backend-select`, `ptrace-unix-sockets`, `cli-detach`, `cli-selftest`, `ptrace-private-net`, and `ptrace-sysv-shm`
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Section 5, Section 5.6, and the `--backend proot|native` sentence
- [docs/decisions/005-cli-run.md](../decisions/005-cli-run.md), [docs/decisions/007-graft-tui.md](../decisions/007-graft-tui.md), [docs/decisions/008-cli-detach.md](../decisions/008-cli-detach.md), [docs/decisions/016-ptrace-unix-sockets.md](../decisions/016-ptrace-unix-sockets.md), and [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md)
- [docs/learn/graft-cli-and-runtime-backend.md](../learn/graft-cli-and-runtime-backend.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone facts below

## Gates and the recorded phone facts

The loader-exec handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results.

```text
probe.version=1
device.arch=aarch64
device.os=android
device.android=17
device.android_sdk=37
device.kernel=6.6.127-android15-8-p51d15ae-abogkiS938BXXSEDZL1-4k
device.page_size=4096
device.seccomp=2
cancel SIGSYS: raised
sigsys_order: entry,exit,sigsys
```

This assignment reports that the ignored device tests for loader-exec, vfs, fake-root, threads, and unix sockets passed on a phone. The unix-sockets phone run printed the checks bind-connect, getsockname, accept-byte, scm-open, abstract, openat2, contained, and bind-miss. Repository docs still describe those phone runs as manual. This spec does not rewrite those docs.

Facts this feature uses:

- The phone is aarch64 Android 17, 4 KB pages, seccomp filter mode.
- `PtraceBackend::exec` is the native entry. Device tests already call it directly.
- `--backend native` is still rejected on current `main`.
- Alpine `sh` through `graft run --backend native` has not been a recorded phone gate.
- This recorded phone is 4 KB. `ops-device-matrix` still collects a 16 KB device.
- `cli-selftest` is still ⬜. Bare `graft selftest` is not required to select a backend.

## Requirements from the design plan

These are given and are not open:

1. `--backend proot|native` selects the implementation.
2. Phase 2’s goal is that `--backend native` runs the same spec without `proot`.
3. Default backend stays `proot`.
4. Native work lives in `backend-ptrace`. Do not add a `backend-native` crate.
5. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`. A backend selection is a CLI choice, not a spec field.
6. `oci-core` stays free of ptrace. Unsafe ptrace code stays in `backend-ptrace/src/sys/`.
7. Graft is a learning and compatibility runner. Do not describe it as a security sandbox.
8. No root. `linux/arm64` only. Termux on an unrooted aarch64 phone is the target host.
9. `ptrace-private-net` and `ptrace-sysv-shm` start after Phase 2 exit and `cli-backend-select`. They stay out of this spec.
10. Seccomp acceleration stays off.
11. Until `ptrace-private-net`, containers share Android’s network.
12. Play Store Termux `/system/bin/linker64` stays out of scope.
13. A 16 KB `ENOEXEC` mapper stays unscheduled unless a 16 KB probe fails.
14. Fake root stays always on for `graft run`.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend` is accepted only before the command. `--backend proot` is accepted and currently ignored after parse, because every run path constructs `ProotBackend`. `--backend native` is a parse error.
2. Host tests lock that rejection. `crates/cli/tests/run.rs` expects stderr `not available yet` and exit 125. Parser tests reject `--backend native` on `run`, `tui`, `ps`, `logs`, `stop`, `rm`, and `selftest --probe`.
3. `Setup::new` calls `ProotBackend::check_host()` before opening the store, so a missing `proot` is reported before a pull.
4. Foreground `exec` inherits stdio. Detached and captured paths are `proot`-specific methods beside `RuntimeBackend`.
5. `PtraceBackend::exec` returns `backend-ptrace needs an aarch64 Linux or Android host` on any other target. It forks the guest, inherits the caller’s stdio, installs signal forwarding, and returns the guest status.
6. `PtraceBackend` has no `check_host`, `exec_captured`, or `exec_detached`.
7. `graft tui` and detached supervisors hold `RunContext` and always call the `proot` backend.
8. Device tests for the tracer call `PtraceBackend::exec` and do not go through `graft run`.
9. Phase 1 exit through `graft run` is `device_run` on `proot`.
10. `probe::run` returns a `ProbeReport`. `ProbeReport::passed` is true when no check failed. `graft selftest --probe` exits 0 on pass, 1 on a failed check, and 125 when the probe cannot start.

## Locked prior decisions

Do not reopen these:

- Default backend is `proot`.
- `--backend` stays a global flag before the command. Flags after `run` stay unknown.
- Pull policy, container removal, fake root always on, and exit 125 stay as ADR 005 locked them.
- Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, fake root, threads, and Unix sockets stay.
- `openat2` stays cancelled with `-ENOSYS`.
- Device tests of the tracer may keep calling `PtraceBackend::exec` directly.
- `cli-selftest`, `ops-android-build`, and `ops-device-matrix` stay separate backlog rows.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

No change.

### `runtime-api`

No change (D4 A). `BindMount`, `RuntimeSpec`, and `RuntimeBackend` stay as they are. The CLI selects a concrete backend and calls `RuntimeBackend::exec`. Task #114 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | CLI, device tests | Unchanged tracer. CLI calls it for a foreground native `run`. |
| `PtraceBackend::check_host` | host check | CLI | D3 A. Starts no guest. Does not open the store. |

`check_host` behavior (D3 A):

- If the binary is not built for `target_arch = "aarch64"` with `target_os` `linux` or `android`, return `backend-ptrace needs an aarch64 Linux or Android host`.
- Otherwise call `probe::run`. A `ProbeError` becomes the returned string. If the report’s `passed()` is false, return an error that names each failed check. Do not print the full probe report on a successful `check_host`.
- A successful `check_host` starts no guest and creates no store.

`unsafe` remains denied outside `sys/`. This feature does not change syscall rewrite.

### `backend-proot`

No change to `exec`, `exec_captured`, `exec_detached`, or `check_host`. Default runs keep using them.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `--backend` | `proot` or `native` | parser | D6 A. Unknown names stay usage errors. Missing `--backend` means `proot`. |
| parsed backend | stored choice | `run`, `tui`, management, `selftest` | D1 A uses it for foreground `run`. D2 A rejects native `run -d` and native `tui`. |
| `RunContext` | backend choice | process | Foreground native calls `PtraceBackend::exec` after `PtraceBackend::check_host`. Default and `proot` keep `ProotBackend` and `ProotBackend::check_host`. |
| Help and usage | text | parser | Name both backends: `proot\|native`. |

`--backend native` on `ps`, `logs`, `stop`, and `rm` is accepted and ignored, matching `--backend proot` today (D2 A). `--backend native selftest --probe` is accepted and still runs the probe (D2 A).

Native `run -d` and native `tui` fail during parse or immediately after parse, before a pull, with:

```text
the native backend does not support this command yet
```

A native failure does not retry with `proot`.

## Host tests

Host tests need no phone guest. Native `exec` on x86_64 still cannot start an aarch64 guest.

On every host:

- `--backend native` parses. The old `not available yet` rejection is gone.
- Omitting `--backend` and `--backend proot` still parse as a `proot` run.
- `--backend other` stays `unknown backend`. `--backend ptrace` is also `unknown backend` (D6 A).
- `--backend` after `run` stays an unknown flag.
- Help names `proot` and `native`.
- A default `graft run` host test still uses the fake `proot`.
- `--backend native run` on this x86_64 development host fails in `check_host` before the store is opened, with `backend-ptrace needs an aarch64 Linux or Android host`, exit 125, and no pull (D3 A).
- `--backend native run -d alpine` and `--backend native tui` exit 125 with `the native backend does not support this command yet` (D2 A).
- `--backend native ps`, `--backend native logs`, `--backend native stop`, `--backend native rm`, and `--backend native selftest --probe` parse as those commands (D2 A). `selftest --probe` still needs an aarch64 host to run.

On aarch64 hosts only, a real `graft --backend native run` of a stored or pulled image can be a host test if an image is already available. The development machine is x86_64, so `verify` type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p graft --all-targets --target aarch64-unknown-linux-gnu
cargo check -p graft --all-targets --target aarch64-linux-android
```

The Android check needs the NDK C compiler because the CLI depends on `oci-core`.

## Device test

D5 A uses a phone command through the CLI, not a new ignored cargo guest. Keep the existing ignored tracer tests as regressions.

```bash
cargo test -p graft --test device_path_slice -- --ignored --nocapture
cargo test -p graft --test device_sigsys -- --ignored --nocapture
cargo test -p graft --test device_loader_exec -- --ignored --nocapture
cargo test -p graft --test device_vfs -- --ignored --nocapture
cargo test -p graft --test device_fake_root -- --ignored --nocapture
cargo test -p graft --test device_threads -- --ignored --nocapture
cargo test -p graft --test device_unix_sockets -- --ignored --nocapture
```

Phone command after implementation, from the repository root in Termux:

```bash
./target/debug/graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'
```

D5 A also checks a bind:

```bash
mkdir -p ~/graft-data
./target/debug/graft --backend native run -v ~/graft-data:/data alpine:latest sh -c 'echo native > /data/from-guest.txt; cat /data/from-guest.txt'
```

And confirms the default path is unchanged:

```bash
./target/debug/graft run alpine:latest sh -c 'echo proot-default'
```

Save the output. `id -u` should print `0` because `graft run` always sets fake root.

## Acceptance criteria

Host tests must cover at least the following.

1. **Parse:** `--backend native` is accepted. `--backend proot` and an omitted flag stay `proot`. An unknown name, including `ptrace`, is a usage error (D6 A).
2. **Default:** `graft run` with no backend flag still uses `proot`. Existing fake-`proot` host tests keep passing.
3. **Dispatch:** a foreground native run calls `PtraceBackend::exec` with the prepared `RuntimeSpec`, including `fake_root: true` and the sidecar path (D1 A).
4. **Host check:** `PtraceBackend::check_host` refuses a non-aarch64 host, or a failed probe, before the store is opened (D3 A).
5. **Other commands:** native `run -d` and native `tui` exit 125 with `the native backend does not support this command yet`. Management commands ignore the backend flag. Native `selftest --probe` still runs the probe (D2 A).
6. **No fallback:** a native failure does not retry with `proot`.
7. **Exit status:** a started guest’s status is returned. A Graft failure exits 125 with `graft:`.
8. **Boundaries:** `oci-core` stays free of ptrace. No `backend-native` crate. `runtime-api` is unchanged (D4 A).
9. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance (D5 A): the Alpine `sh` command above prints uid `0` and an os-release line, the bind file is readable on the host, default `graft run` still uses `proot`, and the output is saved.

## How this fits the roadmap

Phase 1 shipped `graft run` on `proot`. Phase 2 built the tracer behind device tests. This feature is the CLI switch those slices waited on. `cli-selftest` still adds bare `graft selftest`. Phase 2 exit items 3 through 5, including `apk add curl`, a glibc guest, and the full selftest list, stay later gates (D5 A). `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2 exit and this feature. Native `tui` and detach stay later work (D1 A).

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `runtime` | #114 | **No-op (D4 A).** `RuntimeSpec` and `RuntimeBackend` stay unchanged. |
| `cli` | #115 | **Implement** parse, dispatch, `PtraceBackend::check_host`, help, and tests. |
| `verify` | #116 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone command as manual. |
| `docs` | #117 | **Update** README, keep ADR 017 aligned, help text, and `docs/learn/cli-backend-select.md`. Refresh stale `--backend native` lines in existing lessons. Do not describe Graft as a sandbox. |

There is no separate `backend` task. `cli` adds `PtraceBackend::check_host` in `backend-ptrace` (D3 A).

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/cli-backend-select.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [graft-cli-and-runtime-backend.md](../learn/graft-cli-and-runtime-backend.md) stays the `graft run` lesson. The new lesson shows how one parsed backend name chooses `proot` or the ptrace tracer.
- [proot-backend.md](../learn/proot-backend.md) is the default implementation.
- [aarch64-ptrace-tracer.md](../learn/aarch64-ptrace-tracer.md) is the native implementation the CLI will call.
- [android-host-and-device-probe.md](../learn/android-host-and-device-probe.md) is the host check context.

Concepts the lesson should cover:

- Why backend selection is a CLI choice around one `RuntimeSpec`.
- Why the default stays `proot`.
- Why native selection does not add a `backend-native` crate.
- Why a host check belongs before a pull.
- Why Graft still is not a sandbox after native selection.
- Why captured and detached native runs are a separate API from `exec` (D1 A).

Include host examples that show parse success, the x86_64 native host error, the native `tui` rejection, and a default `proot` run test. Include one phone exercise that runs the D5 A command.

The `docs` task also:

- Adds the lesson to `docs/learn/README.md`.
- Updates stale `--backend native` is rejected lines in `README.md`, `docs/learn/graft-cli-and-runtime-backend.md`, `docs/learn/README.md`, and the ptrace lessons that still say native stays rejected.
- Keeps `docs/decisions/017-cli-backend-select.md` aligned with the implementation.
- Does not mark `cli-backend-select` ✅ during spec.

## Touchpoints

- Likely edits: `crates/cli/src/args.rs`, `crates/cli/src/run.rs`, `crates/cli/src/main.rs`, `crates/cli/src/tui/`, `crates/cli/tests/run.rs`, help text, and `crates/backend-ptrace/src/lib.rs` for `check_host`. Detach start rejects native before the supervisor runs.
- Docs edits: `README.md`, `docs/decisions/017-cli-backend-select.md`, new `docs/learn/cli-backend-select.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: parse, default dispatch, the x86_64 native host error, and the native `tui` / detach rejection run on any host. Alpine through `graft --backend native run` is a phone check.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `--backend native` is rejected.
- `graft run` always uses `proot`.
- `PtraceBackend::exec` **is** implemented through Unix sockets.
- `PtraceBackend::check_host` does not exist yet.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine can parse `native` and must fail the host check. It cannot run Alpine under the tracer.
- Alpine `sh` may still fail after CLI selection if a guest needs a syscall the tracer still cancels or mishandles. `openat2` remains `-ENOSYS`. `ptrace-sysv-shm` is not in this spec.
- A later guest `execve` that returns `EACCES` on the recorded phone still cannot start a second program unless the threads slice’s userspace start applies.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Running the full probe on every native start adds a short traced child before the pull. That is the cost of D3 A.
- D1 A leaves `tui` and detach on `proot`. D2 A requires a clear error for `--backend native tui` and `--backend native run -d`.
- Native `exec` inherits stdio. It does not yet offer `exec_captured` or `exec_detached`.
- Two backends can disagree on hard links: `proot` uses `--link2symlink`; native emulates hard links. This feature does not unify those on-disk forms.
- Graft remains a compatibility shim. A native guest still shares Android’s network.

## Out of scope

- Changing the default backend away from `proot`
- A `backend-native` crate
- Native `graft tui` and native detach (D1 A)
- Private networking and System V shared memory (`ptrace-private-net`, `ptrace-sysv-shm`)
- Bare `graft selftest` (`cli-selftest`)
- Phase 2 exit `apk add curl` and the glibc guest (D5 A)
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- Pid namespaces or virtual guest pids
- Changing sidecar v1 bytes
- Marking `cli-backend-select` implemented or ✅ in the backlog during spec

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | The user runs `graft` with or without `--backend`. A foreground `run` prepares a `RuntimeSpec` and calls the selected backend. |
| Inputs | `--backend proot` or `--backend native`, existing `run` flags, image, optional guest command. |
| Outputs | Guest stdio and the guest’s exit status, or a Graft error and exit 125. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- Default `proot` runs stay as today.
- Native `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `graft --backend native run` fails with `backend-ptrace needs an aarch64 Linux or Android host` before the store is opened (D3 A).

### Spec checks before the backend starts

Validation of the image, env, workdir, and binds stays as today. The selected backend’s host check runs before the store is opened. Missing `proot` still fails a `proot` run. Native `check_host` follows D3 A. Native `run -d` and native `tui` fail before that work (D2 A).

### Process start

Pull, extract, prepare, `to_runtime_spec`, container removal, and `TERM` handling stay. D1 A then calls `PtraceBackend::exec` for a foreground native run. The tracer’s existing start, rewrite, and signal forwarding stay.

### Exit status

| Outcome | Result |
|---------|--------|
| Waited guest exited | Guest status, or `128 + signal` if it was killed. |
| Usage, host, pull, extract, prepare, or backend error | Exit 125 with `graft:` on stderr. |
| Unknown backend name | Usage error, exit 125. |
| Native on `run -d` or `tui` | Exit 125 with `the native backend does not support this command yet`. |

## Locked decisions

The user accepted these on 2026-12-31. Implement them as written. See [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md).

- **D1. Which commands honor `--backend native` (option A).** Foreground `graft run` only. `graft run -d` and `graft tui` stay on `proot` until native captured and detached entry points exist.
- **D2. What `--backend native` does on a command that D1 leaves on `proot` (option A).** Exit 125 with `the native backend does not support this command yet`. Do not start `proot` after the user asked for native. Management commands ignore the backend flag. `--backend native selftest --probe` stays accepted and still runs the probe.
- **D3. Native host check before a pull (option A).** Add `PtraceBackend::check_host`. On a non-aarch64 Linux or Android host, fail with the existing aarch64 message. On aarch64, run `probe::run` and fail if the probe cannot start or a required check fails. Do this before the store is opened.
- **D4. Whether `runtime-api` changes (option A).** Leave `RuntimeBackend` as `exec` only. The CLI holds the selected name and calls `ProotBackend` or `PtraceBackend`.
- **D5. How far the phone acceptance goes (option A).** On a phone, `graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'` prints uid `0` and an os-release line. A `-v` bind round-trip works. Default `graft run` still uses `proot`. Phase 2 exit `apk add curl` and the glibc guest stay later gates.
- **D6. Accepted backend names (option A).** `proot` and `native` only.

No open decisions remain.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

- `--backend native` is a parsed name. Default stays `proot`. Foreground `graft run` calls `PtraceBackend::exec`.
- Native `run -d` and native `tui` exit 125 with `the native backend does not support this command yet`. Management commands ignore the backend flag. `--backend native selftest --probe` stays accepted.
- `PtraceBackend::check_host` refuses a non-aarch64 host, or a failed probe, before the store opens.
- `runtime-api` is unchanged. There is no `backend-native` crate. `oci-core` stays free of ptrace.
- Added `docs/learn/cli-backend-select.md` and refreshed stale `--backend native` rejected lines.

### Verification

- [x] How tested: `cargo fmt --all -- --check`, `cargo build --workspace --locked`, `cargo test --workspace --locked` (422 passed, 11 ignored), `cargo check -p graft --all-targets --target aarch64-unknown-linux-gnu --locked`, and the same check for `aarch64-linux-android` with the NDK clang. Device tests were ignored on this x86_64 host. Lesson host examples ran.
- [ ] What remains manual: on a phone, `./target/debug/graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'`, the `-v` bind round-trip, and default `graft run`. Save the output.

### Deviations from spec

- None.

### Follow-ups

- Phone run of the D5 A Alpine commands.
- Native `tui` and detach stay later work. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

---

## Handoff summary

- `--backend native` becomes a real parse result. Default stays `proot`. Native execution is `PtraceBackend::exec` in `backend-ptrace`.
- D1–D6 are locked as option A. Foreground `graft run` only. Native `tui` and detach return a clear error.
- `PtraceBackend::check_host` runs the architecture check and the probe before a pull. `runtime-api` stays unchanged.
- `oci-core` stays unchanged. `ptrace-private-net` and `ptrace-sysv-shm` stay out of this spec.
- Phone proof after implementation is the Alpine `graft --backend native run` command in D5 A, saved from a phone. Existing ignored tracer device tests stay regressions.
