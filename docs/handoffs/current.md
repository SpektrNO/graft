# Handoff: bare `graft selftest`

**Status:** spec  
**Created:** 2027-01-02  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The `cli-selftest` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Host and device selftest covering extract, path policy, and probe results". The implementable contract is this handoff, plus the design sources named below.

Bare `graft selftest` is still a usage error: `selftest needs --probe; the full selftest is not available yet`. `graft selftest --probe` already prints the device probe report and does not touch the store. Phase 2 milestones 1 through 8 and foreground `--backend native` have landed. Plan Section 5.6 item 5 is this command.

The skill’s canonical branch is `feature/cli-selftest`. This spec PR uses `cursor/cli-selftest-spec-899e`.

The choices in **Locked decisions** are the implementable contract for review. Open product choices that this spec does not need are named under **Open decisions**. No implementation starts until this spec is accepted.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `cli-selftest` |
| Parent issue | #118 — https://github.com/SpektrNO/graft/issues/118 |
| Open tasks | `spec` (#119, in progress), `runtime` (#120), `cli` (#121), `verify` (#122), `docs` (#123) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. CLI features skip `oci` and `backend`. Parent feature: #118. The parent issue stays open until implementation lands.

## Intent

After this feature, a user can run bare `graft selftest` and see whether extract, path policy, the existing probe, and the native guest checks the plan names still hold on this host.

## Goal

Phase 2 exit item 5 is a single selftest command. Device tests already cover parts of that list, and they stay as ignored cargo tests. The user-facing command does not exist yet. The backlog also requires extract and path policy, which the probe does not run.

## Scope

In scope for this feature:

- Bare `graft selftest` as a parsed command (D1 A).
- Host checks for contained extract and guest path policy, with no network and no user store (D2 A, D3 A).
- Inclusion of the existing `graft selftest --probe` results on an aarch64 host (D2 A).
- Native guest checks the plan assigns to selftest: symlink escape, dirfd across `dup3` and `O_CLOEXEC`, `SCM_RIGHTS`, a shebang to a dynamic binary, threaded opens, and `SIGINT` / `SIGTERM`, plus the Section 4 fd list (D4 A, D5 A).
- Stable `key=value` output and the same exit-status family as the probe (D6 A).
- `--backend` accepted and ignored, matching `selftest --probe` (D7 A).
- `runtime-api` unchanged (D8 A).
- Host tests, a phone command on GitHub Termux (D9 A), an ADR, and later a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `cli-selftest`, `ptrace-device-probe`, and `cli-backend-select`
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decision 4, Section 4.2, Section 5.2, and Section 5.6
- [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md), [docs/decisions/009-ptrace-device-probe.md](../decisions/009-ptrace-device-probe.md), [docs/decisions/012-ptrace-loader-exec.md](../decisions/012-ptrace-loader-exec.md), [docs/decisions/013-ptrace-vfs.md](../decisions/013-ptrace-vfs.md), [docs/decisions/015-ptrace-threads.md](../decisions/015-ptrace-threads.md), [docs/decisions/016-ptrace-unix-sockets.md](../decisions/016-ptrace-unix-sockets.md), [docs/decisions/017-cli-backend-select.md](../decisions/017-cli-backend-select.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- Current CLI: `crates/cli/src/args.rs`, `crates/cli/src/selftest.rs`, `crates/cli/src/main.rs`

## What already exists behind `--probe`

`graft selftest --probe` stays as ADR 009 locked it. It forks a child of Graft, traces a fixed raw-syscall script, and prints `probe.version=1` plus device identity and these checks:

`traceme`, `regsets`, `process_vm_readv`, `peekdata`, `process_vm_writev`, `pokedata`, `memory_read`, `memory_write`, `proc_cwd`, `proc_fd`, `syscall_stops`, `syscall_info`, `cancel`, `cancel_sigsys`, `sigsys_order`

It also prints `sigsys.<name>` for the candidate list. Exit 0 when no check failed, 1 when a check failed, and 125 for usage, unsupported host, and setup errors. It does not create `GRAFT_STORE`. On a non-aarch64 host it prints `graft: selftest --probe needs an aarch64 Linux or Android host` and exits 125.

Bare `graft selftest` calls the same `probe::run` on aarch64 and reprints those lines. It does not change the probe’s meaning. `--probe` remains the probe-only command.

## What bare `graft selftest` checks

Checks run in this order. A later group still runs after an earlier failure, so one report names every failed check.

### 1. Extract (every host)

Use a temporary store under `std::env::temp_dir()`. Do not open `GRAFT_STORE`. Build small gzip layer tars in process, ingest them, and call `oci_core::extract`. Required outcomes, matching ADR 002 and the extract host tests:

| Check name | Pass when |
|------------|-----------|
| `extract.gzip` | A gzip layer unpacks a regular file into the image rootfs |
| `extract.zstd` | A zstd layer unpacks a regular file |
| `extract.whiteout` | `.wh.<name>` hides a lower-layer file, and `.wh..wh..opq` hides lower children |
| `extract.symlink_parent` | A layer that plants `usr ->` an absolute host path and then writes `usr/passwd` fails, and nothing is written outside the destination |
| `extract.whiteout_symlink` | A whiteout through that escaping parent fails and leaves the outside tree untouched |
| `extract.absolute_symlink` | An absolute symlink entry is stored and not followed during extract |
| `extract.hard_link_escape` | A hard link whose target is outside the root fails |
| `extract.dotdot` | A tar path that normalizes outside the root fails and leaves a sibling untouched |

These are library calls. They do not start `proot` or the tracer. Contained extract is path policy for a compatibility shim. It is not isolation of a running guest.

### 2. Path policy (every host)

Call `oci_core::RuntimePath` on a temporary rootfs. Required outcomes, matching the runtime-path host tests:

| Check name | Pass when |
|------------|-----------|
| `path.absolute` | `/etc/hostname` maps under the rootfs |
| `path.dotdot` | `..` cannot climb above the guest root |
| `path.absolute_symlink` | An absolute symlink target restarts at the guest root |
| `path.missing_host_shell` | `/system/bin/sh` stays under the rootfs when that guest path is absent |
| `path.bind` | The longest bind prefix wins |
| `path.resolve_at` | A relative open from `/etc` matches the absolute `/etc/hostname` result |

Runtime `readlink` of a guest absolute symlink stays a later guest check when the native tracer runs. The host path-policy group does not start a guest.

### 3. Probe results (aarch64 only)

On `target_arch = "aarch64"` with `target_os` `linux` or `android`, run `probe::run` and include every current probe line. `check.probe` is `pass` when `ProbeReport::passed` is true, and `fail` otherwise. A `ProbeError` is a Graft failure, exit 125, not a failed check.

On any other host, print `check.probe=skip` and `check.probe.detail=needs an aarch64 Linux or Android host`. Do not print the probe’s `device.*` lines on a skip.

### 4. Native guest checks (aarch64 only)

On aarch64, install checked-in aarch64 fixtures into a temporary rootfs and call `PtraceBackend::exec`. Do not pull an image. Do not use `proot`. `fake_root` may be false; these checks are about paths, fds, loaders, threads, and signals. Each guest writes a result file under the temporary rootfs. A check passes only when the guest exits 0 and the expected lines are present.

| Check name | What it proves | Existing coverage to reuse |
|------------|----------------|----------------------------|
| `guest.symlink_escape` | A guest symlink whose target is an absolute host path outside the rootfs cannot be used to read a host file. Opening that guest path fails or stays contained. Plant `escape -> /system/bin/sh` (or another host file that exists on the phone) inside the temporary rootfs. Also keep the existing absolute-path containment: `/system/bin/sh` as a guest path does not open the host shell. | Device guests already check `/system/bin/sh` containment. The planted escaping symlink is new and required. |
| `guest.dirfd_dup3` | Open `/etc` as a directory fd, `dup3` it, then a relative `openat` of `hostname` on the duplicate succeeds and reads the guest file. | `vfs_guest` already does this. |
| `guest.close_range` | After `close_range` on that dirfd, a relative open returns `-EBADF`. | `vfs_guest` `closerange` mode. |
| `guest.cloexec_exec` | Open a directory with `O_CLOEXEC`, `execve` a second fixture, and a relative open on that fd fails in the new image. A directory fd opened without `O_CLOEXEC` still works after exec. | Not in the current device guests. Add a fixture. |
| `guest.opath_dir` | `openat` with `O_PATH\|O_DIRECTORY` on `/etc`, then a relative `openat` of `hostname` through that fd, succeeds. | Unix guest uses `O_DIRECTORY` (`0x4000`) without `O_PATH`. Add the `O_PATH` case. |
| `guest.scm_rights` | Pass a directory fd with `SCM_RIGHTS`, then a relative `openat` of `hostname` on the received fd succeeds. If `/proc/<tid>/fd` cannot be read, fail this check rather than guessing, as Plan Decision 4 requires. | `unix_guest` already prints `scm-open`. |
| `guest.shebang_dynamic` | A shebang whose interpreter is a dynamic musl binary starts, and `/proc/self/exe` names the guest program. | `device_loader_exec` already installs `#!/bin/guest` plus the musl loader. |
| `guest.threaded_opens` | The leader and a worker thread each `openat` `/etc/hostname` successfully. | `threads_guest` prints `leader-open` and `thread-open`. |
| `guest.sigint` | The guest installs a `SIGINT` handler. The selftest sends `SIGINT` to the traced guest’s thread-group leader, matching ADR 015 injection. The guest records the signal and continues. | `threads_guest` currently delivers `SIGUSR1` only. Add `SIGINT`. |
| `guest.sigterm` | After the `SIGINT` check, the selftest sends `SIGTERM`. The guest either records it and exits 0, or exits `128 + SIGTERM`. Either outcome is a pass if the tracer delivered the signal and `exec` returned. | Not a current device-guest assertion. Add it. |

On any other host, print `check.<name>=skip` for each guest check, with the same aarch64 detail line used for the probe.

Section 5.6 names the first column of that table. Section 4 also requires `dup3` then relative open, `O_CLOEXEC` across exec, `SCM_RIGHTS` then relative open, `close_range`, and `openat` with `O_PATH|O_DIRECTORY`. Both lists are in this command (D4 A).

Fixtures may be the existing checked-in guests plus any new freestanding aarch64 guest this command needs. Embed them in the `graft` binary so a phone run needs no extra files. The musl loader already lives in `crates/backend-ptrace/fixtures/`. Reuse it. Do not download Alpine for this command.

A guest `exec` error from `PtraceBackend` fails that check and continues with the next check. A host that cannot start any native guest still reports extract and path policy.

## What stays a phone check

These stay manual on GitHub Termux after implementation. Host tests on the x86_64 development machine cannot run an aarch64 guest or the real probe child.

- Bare `graft selftest` on an aarch64 phone: probe lines pass, and every `guest.*` check passes.
- `graft selftest --probe` remains its own phone record.
- The existing ignored cargo device tests stay regressions. They are not replaced by this command:
  - `device_probe`, `device_path_slice`, `device_sigsys`, `device_loader_exec`, `device_vfs`, `device_fake_root`, `device_threads`, `device_unix_sockets`
- Phase 2 exit items 3 and 4 stay separate phone gates: Alpine `apk add curl`, and a Debian/glibc guest. This feature does not claim those passed.
- `ops-device-matrix` still records 4 KB and 16 KB probe output. One 4 KB phone record exists. No 16 KB probe is recorded.
- Play Store Termux and a 16 KB `ENOEXEC` mapper stay open plan decisions. They do not block this spec on GitHub Termux.

## What the user will run on GitHub Termux

From the repository root, in GitHub Termux, after a native Termux build:

```bash
./scripts/setup-termux.sh --check
cargo build -p graft
./target/debug/graft selftest --probe
./target/debug/graft selftest
```

Save both outputs. Bare `graft selftest` must print the extract and path-policy lines, the probe lines, and every `guest.*` line as `pass`, and end with `selftest.result=pass`. Exit status 0.

Also confirm the probe-only command still works and still does not create the default store:

```bash
GRAFT_STORE=/tmp/graft-selftest-should-not-exist ./target/debug/graft selftest --probe
test ! -e /tmp/graft-selftest-should-not-exist
```

`proot` is not required for this selftest. The default backend flag does not change the command.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. Bare `selftest` is a usage error.
2. `graft selftest --help` prints help. `--backend proot` and `--backend native` before `selftest --probe` are accepted and ignored.
3. `probe::run` returns a `ProbeReport`. `graft selftest --probe` exits 0, 1, or 125 as ADR 009 describes.
4. `oci_core::extract` and `oci_core::RuntimePath` already implement the extract and path-policy rules. Host tests cover them. There is no `graft extract` command.
5. `PtraceBackend::exec` runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those.
6. Ignored device tests call `PtraceBackend::exec` with checked-in fixtures. They are not a CLI command.

## Locked prior decisions

Do not reopen these:

- `graft selftest --probe` output, exit status, and “does not touch the store” stay as ADR 009.
- Default backend stays `proot`. `--backend` stays a global flag before the command.
- Native work lives in `backend-ptrace`. Do not add a `backend-native` crate.
- `oci-core` stays free of ptrace. Unsafe ptrace code stays in `backend-ptrace/src/sys/`.
- Graft is a learning and compatibility runner. Do not describe it as a security sandbox.
- `openat2` stays cancelled with `-ENOSYS`.
- `cli-selftest`, `ops-android-build`, and `ops-device-matrix` stay separate backlog rows.
- Phase 2 exit `apk add curl` and the glibc guest stay later phone gates.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

No new public API is required. Selftest may call existing `extract`, `Store`, and `RuntimePath`. If a helper is added, it stays free of ptrace.

### `runtime-api`

No change (D8 A). `RuntimeSpec` and `RuntimeBackend` stay as they are. Task #120 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `probe::run` | probe | CLI | Unchanged. Bare selftest includes its report on aarch64. |
| `PtraceBackend::exec` | `RuntimeBackend` | CLI | Unchanged tracer. Selftest builds temporary `RuntimeSpec` values. |
| `PtraceBackend::check_host` | host check | optional | Selftest may call it, or call `probe::run` directly. A failed probe fails `check.probe`. Guest checks still run unless the probe cannot start at all. |

This feature does not change syscall rewrite.

### `backend-proot`

No change. Bare selftest does not start `proot`.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `selftest` | command | parser | D1 A. `--probe` stays. Bare `selftest` is no longer a usage error. |
| `selftest --probe` | command | parser | Unchanged behavior. |
| `--backend` | ignored | parser | D7 A. Same as today for `--probe`. |
| Report | `key=value` | `selftest.rs` | D6 A. |

Help lists both:

```text
graft selftest
graft selftest --probe
```

Unknown flags and extra arguments stay usage errors, exit 125.

## Output and exit status

Print stable lines, one `key=value` per line, in check order:

```text
selftest.version=1
check.extract.gzip=pass
...
check.path.absolute=pass
...
check.probe=pass
probe.version=1
device.arch=aarch64
...
probe.result=pass
check.guest.symlink_escape=pass
...
selftest.result=pass
```

A failed check uses `fail` and may add `check.<name>.detail=...`. A skip uses `skip`. `selftest.result` is `fail` if any check failed, otherwise `pass`. Skips do not fail the result.

| Outcome | Result |
|---------|--------|
| Every required check passed, skips allowed | Exit 0, `selftest.result=pass` |
| One or more checks failed | Exit 1, `selftest.result=fail` |
| Usage error, probe setup error, or temporary directory cannot be created | Exit 125, `graft:` on stderr, no success claim |

`--probe` keeps its own `probe.result` and exit rules. Bare selftest does not change `--probe`.

## Host tests

Host tests need no phone guest.

On every host:

- Bare `graft selftest` parses. The old `needs --probe` usage error is gone.
- `graft selftest --probe` still parses and still behaves as today.
- `--help` lists bare `selftest` and `selftest --probe`.
- Unknown flags and extra arguments exit 125.
- `--backend native selftest` and `--backend proot selftest` parse (D7 A).
- On this x86_64 host, bare `graft selftest` runs extract and path policy, prints `skip` for probe and guest checks, does not create `GRAFT_STORE`, and exits 0 when the host checks pass.
- A forced extract or path-policy failure is reported as `fail` and exit 1. Drive that with a unit-level fake if a real failure cannot be induced safely.

On aarch64 hosts only, the host test may also run the real probe and guest checks.

Type-check:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p graft --all-targets --target aarch64-unknown-linux-gnu
cargo check -p graft --all-targets --target aarch64-linux-android
```

The Android check needs the NDK C compiler because the CLI depends on `oci-core`.

## Device test

Keep the existing ignored device tests as regressions. Add one ignored CLI test that runs the built binary:

```bash
cargo test -p graft --test device_selftest -- --ignored --nocapture
```

That test is the cargo form of the GitHub Termux command in D9 A. Phone proof after implementation is still the saved `./target/debug/graft selftest` output.

## Acceptance criteria

Host tests must cover at least the following.

1. **Parse:** bare `selftest` is accepted. `--probe` still selects the probe-only command. Help names both.
2. **Extract:** the extract checks in this spec run in a temporary store and do not open `GRAFT_STORE`.
3. **Path policy:** the path-policy checks in this spec run without starting a guest.
4. **Probe:** on aarch64, bare selftest includes the current probe lines. `--probe` stays unchanged. On x86_64, probe and guest checks are `skip`.
5. **Guest checks:** on aarch64, every `guest.*` check in this spec runs through `PtraceBackend::exec` with embedded fixtures and no network.
6. **Exit status:** 0 on pass, 1 on a failed check, 125 on usage or setup failure.
7. **Boundaries:** `oci-core` stays free of ptrace. No `backend-native` crate. `runtime-api` is unchanged (D8 A). `proot` is not required.
8. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance (D9 A): on GitHub Termux, `./target/debug/graft selftest` prints `selftest.result=pass`, `--probe` still passes, and both outputs are saved.

## How this fits the roadmap

Phase 2 exit item 5 is this command. Items 3 and 4 remain unproven phone gates and are not this feature. `ops-android-build` and `ops-device-matrix` stay after this row in the refreshed plan’s remaining-work order. `ptrace-private-net` and `ptrace-sysv-shm` stay later.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `runtime` | #120 | **No-op (D8 A).** `RuntimeSpec` and `RuntimeBackend` stay unchanged. |
| `cli` | #121 | **Implement** parse, host checks, probe inclusion, guest checks, fixtures, help, and tests. Extract and path policy stay calls into `oci-core`. |
| `verify` | #122 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone command as manual. |
| `docs` | #123 | **Update** README, write ADR 020 if the spec record needs an implementation note, and write `docs/learn/cli-selftest.md`. Do not describe Graft as a sandbox. |

There is no separate `oci` or `backend` task. CLI features skip those slugs. Guest fixtures and any tracer-facing selftest helper live with the CLI or `backend-ptrace` as the implementer chooses, without putting ptrace in `oci-core`.

## Teaching (spec-level)

The spec workflow puts the instructional lesson in the implementation PR, on the `docs` task. Do not write the full lesson during spec. Implementation must still include an instructional document with exercises and examples at `docs/learn/cli-selftest.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks.

Learning outline for that later lesson:

- **What it is.** Bare `graft selftest` is one command that re-runs extract, path policy, the device probe, and the native guest checks. `--probe` remains the probe-only report.
- **Where it lives.** Parser and report in `crates/cli`. Extract and `RuntimePath` in `oci-core`. Probe and `PtraceBackend::exec` in `backend-ptrace`.
- **Extract containment.** A tar path is untrusted. Resolve inside the destination. Do not follow a parent symlink out of the root. Whiteouts use the same rule. This is unpack policy, not a sandbox.
- **Runtime path policy.** Guest `/` is the rootfs. `..` stops at the guest root. An absolute symlink restarts at guest `/`. A missing `/system/bin/sh` must not open the host shell.
- **Probe versus guest checks.** The probe measures tracing, regsets, memory, procfs, cancel, and `SIGSYS` with a raw-syscall child. Guest checks measure the tracer while a real ELF runs.
- **dirfd, `dup3`, `O_CLOEXEC`, `close_range`.** The kernel fd table is the source of truth. `dup3` copies a directory fd. `O_CLOEXEC` drops that fd across `execve`. `close_range` can close a span in one call.
- **`O_PATH|O_DIRECTORY`.** An `O_PATH` fd still names a directory for relative opens. The tracer must resolve it without treating it as a readable file.
- **`SCM_RIGHTS`.** The receiver gets an fd with no `open` in that process. `/proc/<tid>/fd` must show it. If that read fails, the check fails rather than guessing.
- **Shebang to a dynamic binary.** `#!` names a guest interpreter. A dynamic interpreter needs the guest loader. `/proc/self/exe` still names the program the user started.
- **Threaded opens.** A worker TID shares the address space and must open a translated guest path.
- **`SIGINT` and `SIGTERM`.** The tracer catches those signals and injects them into the guest leader. A terminal Ctrl-C is `SIGINT`. `graft stop` uses `SIGTERM` on the `proot` path; the native tracer must still deliver `SIGTERM` to a guest.
- **Host versus phone.** Extract and path policy run on a Linux host. Probe and guest checks need aarch64. GitHub Termux is the phone host for the full command.

Include host examples that run extract fixtures, resolve a guest path, and show x86_64 `skip` lines. Include one phone exercise that runs `graft selftest` and explains each group of lines.

The `docs` task also:

- Adds the lesson to `docs/learn/README.md`.
- Updates `README.md` so bare `graft selftest` is a documented command.
- Writes or updates `docs/decisions/020-cli-selftest.md` so it matches the implementation.
- Does not mark `cli-selftest` ✅ during spec.

## Touchpoints

- Likely edits: `crates/cli/src/args.rs`, `crates/cli/src/main.rs`, `crates/cli/src/selftest.rs`, `crates/cli/tests/selftest.rs`, new `crates/cli/tests/device_selftest.rs`, new or reused fixtures under `crates/cli` or `crates/backend-ptrace`.
- Docs edits: `README.md`, `docs/decisions/020-cli-selftest.md`, new `docs/learn/cli-selftest.md`.
- Host tests vs device tests: parse, extract, path policy, and x86_64 skip lines run on any host. Probe and guest checks run on aarch64. The GitHub Termux command is manual.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- Bare `graft selftest` is a usage error.
- `graft selftest --probe` **is** implemented.
- Extract, path policy, `graft run`, and `PtraceBackend::exec` through Unix sockets **are** implemented.
- The plan’s selftest guest list is only partly covered by ignored device tests. `O_CLOEXEC` across exec, `O_PATH|O_DIRECTORY`, a planted runtime symlink escape, `SIGINT`, and `SIGTERM` are not current device-guest assertions.

## Risks

- The x86_64 development machine can run extract and path policy. It cannot run the probe child or aarch64 guests. Skip lines must not be reported as phone proof.
- Embedding the musl loader grows the `graft` binary by about 700 KiB. That is acceptable for a phone selftest that must work offline.
- A planted symlink to `/system/bin/sh` must not follow onto the host during the check. The guest open is the assertion.
- `O_CLOEXEC` and `O_PATH` flag values differ by architecture. Fixtures are aarch64-only, which matches the guest checks.
- Sending `SIGINT` or `SIGTERM` from the selftest process must not kill the selftest itself before the guest result is collected. Catch or ignore those signals in the selftest process while the guest runs, then restore the previous disposition.
- A failed probe on a phone fails `check.probe` and may also fail later guest checks. Report both.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Graft remains a compatibility shim. A passing selftest does not isolate a guest.

## Out of scope

- Changing `graft selftest --probe`
- Pulling Alpine or any registry image as part of selftest
- Replacing the ignored cargo device tests
- Phase 2 exit `apk add curl` and the glibc guest
- `proot` as a selftest backend
- Native `tui` and detach
- Private networking and System V shared memory
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- `ops-android-build` and `ops-device-matrix`
- Marking `cli-selftest` implemented or ✅ in the backlog during spec

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | The user runs `graft selftest` or `graft selftest --probe`. |
| Inputs | No image, no network. Optional `--backend`. Temporary directories only. |
| Outputs | `key=value` lines and exit 0, 1, or 125. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- Extract and path policy run on any Unix host that can build Graft.
- Probe and guest checks run when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, those checks are `skip`, and the command can still exit 0 (D2 A).

## Locked decisions

These are the implementable choices for review. Implementation waits until this spec is accepted.

- **D1. Command surface (option A).** Bare `graft selftest` runs the full suite. `graft selftest --probe` stays the probe-only command.
- **D2. Host versus device (option A).** Extract and path policy run on every host. Probe and native guest checks run on aarch64 Linux or Android. On any other host those checks print `skip`, and the command can still exit 0.
- **D3. Store and network (option A).** Use a temporary directory. Do not open `GRAFT_STORE`. Do not pull an image.
- **D4. Check list (option A).** Include extract, path policy, the existing probe results, Plan Section 5.6 item 5, and Plan Section 4’s fd list.
- **D5. Guest fixtures (option A).** Embed checked-in aarch64 fixtures in the `graft` binary. Reuse existing guests where they already prove a check. Add fixtures for the gaps.
- **D6. Output (option A).** Stable `key=value` lines, `selftest.version=1`, exit 0 / 1 / 125 in the same family as the probe.
- **D7. Backend flag (option A).** `--backend` before `selftest` is accepted and ignored. Guest checks always use the native tracer.
- **D8. Runtime API (option A).** Leave `runtime-api` unchanged.
- **D9. Phone proof (option A).** On GitHub Termux, `./target/debug/graft selftest` after `cargo build -p graft`. Save the output. `apk add curl` and the glibc guest stay later gates.

## Open decisions

None for this feature. Play Store Termux and the 16 KB `ENOEXEC` mapper stay open plan items. They do not change this spec on GitHub Termux.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

-

### Verification

- [ ] How tested
- [ ] What remains manual (including device checks)

### Deviations from spec

- None / list with rationale

### Follow-ups

-

---

## Handoff summary

- Bare `graft selftest` runs extract, path policy, the existing probe, and the native guest checks the plan names. `--probe` stays unchanged.
- Host checks run on every host. Probe and guest checks need aarch64; elsewhere they skip.
- The command uses a temporary directory, embedded fixtures, and no network. It does not start `proot`.
- `runtime-api` stays unchanged. `oci-core` stays free of ptrace. There is no `backend-native` crate.
- Phone proof after implementation is `./target/debug/graft selftest` on GitHub Termux. The lesson is written in the implementation `docs` task, not in this spec.
