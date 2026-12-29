# Handoff: Android seccomp SIGSYS repair

**Status:** spec  
**Created:** 2026-12-29  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The `ptrace-sigsys` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Android seccomp `SIGSYS` repair so blocked calls return `-ENOSYS` or a virtual result, and swallow `SIGSYS` from a `-1` cancel". The implementable contract is this handoff, plus the design sources named below. `PtraceBackend::exec` already runs one static aarch64 guest and rewrites absolute and `AT_FDCWD` paths. `seccomp.rs` is still a stub. A guest `SIGSYS` whose `si_syscall` is not `-1` is delivered to the guest today. `--backend native` is rejected.

Open decisions D1–D11 are listed at the end. Implementation waits until those choices are locked. Recommendations below are proposals, not silent picks.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-sigsys` |
| Parent issue | #64 — https://github.com/SpektrNO/graft/issues/64 |
| Open tasks | `spec` (#65), `oci` (#66), `runtime` (#67), `backend` (#68), `cli` (#69), `verify` (#70), `docs` (#71) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Spec task #65 could not be labeled, commented, or closed from this run (`Resource not accessible by integration`). Mark #65 done when a writer token is available. The parent issue #64 stays open until the implementation lands.

## Intent

After this feature, a static aarch64 guest under `PtraceBackend::exec` survives Android seccomp traps: a blocked call returns `-ENOSYS` or the errno Decision 6 names, `SIGSYS` is not delivered to the guest, and a `SIGSYS` caused by a `-1` cancel is still swallowed.

## Goal

Prove the `SIGSYS` bridge on a phone before the dynamic loader, the full VFS, and fake root. Glibc thread start issues `set_robust_list` and `rseq` with signals blocked, so an in-process handler cannot save it. The ptrace stop still happens. This slice repairs those traps for the one static guest the path slice already traces.

## Scope

In scope for this feature:

- A host-testable repair table in `backend-ptrace` `seccomp.rs`.
- Handling of `SIGSYS` with `si_code == SYS_SECCOMP` in the path-slice tracer.
- Swallowing a cancel `SIGSYS` (`si_syscall == -1`) and restoring the intended `x0`.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-path-slice`, `ptrace-sigsys`, `ptrace-loader-exec`, `ptrace-vfs`, `ptrace-fake-root`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decisions 3 and 6, Sections 5.5 and 5.6, and Phase 2 milestone 3
- [docs/decisions/009-ptrace-device-probe.md](../decisions/009-ptrace-device-probe.md) and [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md)
- [docs/learn/syscall-cancel-and-sigsys.md](../learn/syscall-cancel-and-sigsys.md), [docs/learn/ptrace-device-probe.md](../learn/ptrace-device-probe.md), [docs/learn/ptrace-path-slice.md](../learn/ptrace-path-slice.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The path-slice handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results.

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

Trapped with `SIGSYS`: `set_robust_list`, `rseq`, `futex_waitv`, `io_uring_setup`, `name_to_handle_at`, `accept`, `setuid`, `chroot`, `mount`.

Allowed: `openat2` (`-22`), `faccessat2` (`-22`), `fchmodat2` (`-22`), `close_range` (`-22`), `clone3` (`-22`), `unshare` (`-22`), `bpf` (`-22`), `userfaultfd` (`-22`), `pidfd_getfd` (`-9`), `landlock_create_ruleset` (`-38`), `setresuid` (`0`).

The probe candidate list is the 20 names in `backend-ptrace` `CANDIDATES`. Calls that are not on that list were not measured.

Facts this feature uses from that record:

- The phone is aarch64 Android 17, 4 KB pages, seccomp filter mode.
- A trapped call is observed as entry stop, exit stop, then `SIGSYS`.
- A `-1` cancel raises `SIGSYS` on this phone.
- `openat`, `newfstatat`, and `chdir` were not probe candidates. The path slice already rewrites them, and they are not on the trapped list above.
- `openat2` is allowed and returns `EINVAL` for the probe's arguments. The path slice still cancels `openat2` with `-ENOSYS`. That lock stays.
- `setresuid` is allowed and returned `0` for the probe's arguments (`-1, -1, -1`).
- `landlock_create_ruleset` is allowed and already returned `-ENOSYS` (`-38`).
- Remote `mmap` injection is used by the path slice. Whether `device_path_slice` has passed on this phone is still recorded as remaining manual work.

`ops-device-matrix` still collects a 4 KB and a 16 KB device. This recorded phone is 4 KB.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 3 is the `SIGSYS` bridge: blocked syscalls return `-ENOSYS` or the virtual result, and a `SIGSYS` caused by a `-1` cancel is swallowed (Section 7).
2. On Linux 4.8 and later the ptrace entry stop happens before seccomp. Under `PTRACE_SYSCALL` a blocked call produces an entry stop, an exit stop, then `SIGSYS` (Decision 3). The recorded phone matches that order.
3. Cancel writes `-1` through `NT_ARM_SYSTEM_CALL` and always writes the intended `x0`. A cancel `SIGSYS` is swallowed and `x0` is written again (Decision 3).
4. `SIGSYS` with `si_code == SYS_SECCOMP` is a first-class event. Read `si_syscall`, emulate or return `-ENOSYS`, suppress the signal, set `x0` (Decision 3, Section 5.5).
5. `seccomp.rs` owns a table from syscall number to action (Section 5.5).
6. If the tracer cancelled this syscall with `-1`, swallow the signal and restore the intended result. Do not treat it as an unknown trapped syscall (Section 5.5).
7. Unknown trapped syscalls become `ENOSYS`, and the number is logged once. A guest that treats `SIGSYS` as fatal should never see the signal (Section 5.5).
8. Decision 6 names the calls that must return `ENOSYS` or `EPERM` so libc can fall back. "ENOSYS" means `-ENOSYS`. "Stub" means a specific errno without running the call.
9. `rseq` and `set_robust_list` must not kill the guest. Glibc thread start depends on them (Decision 6).
10. Incomplete `openat2` emulation returns `ENOSYS` so libc can use `openat` (Section 5.5). The path slice already cancels `openat2`. Emulation stays with `ptrace-unix-sockets`.
11. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace.
12. The native backend is a compatibility shim. Do not describe Graft as a security sandbox.
13. Seccomp acceleration stays off until native exit tests pass.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`.
3. `PtraceBackend::exec` runs one static aarch64 guest, injects an 8 KiB scratch slot, rewrites `openat`, `newfstatat`, and `chdir`, and cancels `openat2` and non-`AT_FDCWD` relative paths with `-ENOSYS`.
4. The tracer already swallows a `SIGSYS` with `si_syscall == -1` after its own cancel and restores `x0`. Any other guest `SIGSYS` is resumed with `SIGSYS` and delivered.
5. One TID. An unexpected extra process or thread ends `exec` with an error.
6. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host.
7. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked prior decisions

Do not reopen these. They stay as option A from `ptrace-path-slice`:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Hard-link emulation stays with `ptrace-vfs`.
- Translate `chdir` and track guest cwd. `getcwd` and `fchdir` stay with `ptrace-vfs`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- Non-`AT_FDCWD` relative `openat` or `newfstatat` returns `-ENOSYS`.
- `openat2` stays cancelled with `-ENOSYS`. Do not flatten it to `openat` in this slice.

Path-slice D4 said this slice swallowed only a cancel `SIGSYS`. That restriction ends with this feature. Guest seccomp `SIGSYS` is now repaired.

## Proposed repair rules

These rows follow Decision 6 and Section 5.5. Where a row changes a guest-visible result and the plan leaves a choice, the matching open decision is named. Do not implement a guest-visible choice until that decision is locked.

### Stop order and cancel

On a `SIGSYS` stop:

1. Read siginfo. If `si_code != SYS_SECCOMP`, resume with `SIGSYS` and deliver it. That signal is not a seccomp trap.
2. If `si_syscall == -1` and this tracer just cancelled a syscall, swallow the signal, write the remembered `x0`, and resume with signal 0. This is the path-slice cancel path. Keep it.
3. If `si_syscall == -1` with no pending cancel, treat it as an unknown trapped syscall (D11).
4. Otherwise look up `si_syscall` in the repair table, write the chosen `x0`, and resume with signal 0. Do not deliver `SIGSYS`.

`SECCOMP_RET_TRAP` rolls `x0` back to the original first argument. Always write the intended result at the `SIGSYS` stop.

Leave restart codes (`-512` and below) alone when a real syscall exits with them. Do not invent a restart code as a fake return.

### Table for the recorded phone traps

aarch64 numbers: `set_robust_list` 99, `rseq` 293, `futex_waitv` 449, `io_uring_setup` 425, `name_to_handle_at` 264, `accept` 202, `setuid` 146, `chroot` 51, `mount` 40.

| Syscall | Recorded | Proposed `x0` | Source |
|---------|----------|---------------|--------|
| `set_robust_list` | trapped | `-ENOSYS` | Decision 6 |
| `rseq` | trapped | `-ENOSYS` | Decision 6 |
| `futex_waitv` | trapped | `-ENOSYS` | Decision 6 |
| `io_uring_setup` | trapped | `-ENOSYS` | Decision 6 |
| `name_to_handle_at` | trapped | `-ENOSYS` | Decision 6 |
| `accept` | trapped | D3 | Unix-socket emulation is a later feature |
| `setuid` | trapped | D4 | Fake root is a later feature |
| `chroot` | trapped | `-EPERM` | Decision 6 |
| `mount` | trapped | `-EPERM` | Decision 6 |

### Table for Decision 6 names that this phone did not trap, or that the probe did not measure

Apply a named action only when that call actually raises `SIGSYS` (D1). When the call is allowed, leave the kernel result.

| Syscall | aarch64 | If trapped | Notes |
|---------|---------|------------|-------|
| `clone3` | 435 | `-ENOSYS` | Allowed on the recorded phone (`-22`). Threads stay with `ptrace-threads`. |
| `io_uring_enter`, `io_uring_register` | 426, 427 | `-ENOSYS` | Not probe candidates |
| `open_by_handle_at` | 265 | `-ENOSYS` | Not a probe candidate |
| `faccessat2`, `fchmodat2` | 439, 452 | D7 | Allowed on the recorded phone (`-22`) |
| `openat2` | 437 | not reached | Path slice cancels at entry (locked) |
| `umount2`, `pivot_root`, `unshare`, `setns` | 39, 41, 97, 268 | `-EPERM` | `unshare` allowed on the recorded phone (`-22`) |
| `fsopen`, `fsconfig`, `fsmount`, `move_mount`, `open_tree` | 430–434 | `-EPERM` | Not probe candidates |
| `bpf`, `userfaultfd` | 280, 282 | `-ENOSYS` | Allowed on the recorded phone (`-22`) |
| `landlock_create_ruleset`, `landlock_add_rule`, `landlock_restrict_self` | 444–446 | `-ENOSYS` | `landlock_create_ruleset` allowed and already `-38` |
| `perf_event_open` | 241 | `-ENOSYS` | Not a probe candidate |
| `pidfd_getfd` | 438 | D8 | Allowed on the recorded phone (`-9`) |
| guest `ptrace` | 117 | `-EPERM` if it traps | Usually allowed; D9 |
| `seccomp(SECCOMP_MODE_FILTER)` | 277 | `-EPERM` if it traps | D9 |
| `setgid`, `setreuid`, `setregid`, `setresgid`, `setgroups`, `setfsuid`, `setfsgid` | 144, 145, 143, 149, 159, 151, 152 | D4 | Not probe candidates. `setresuid` was allowed. |

`statx` is translated and run when the kernel has it. This slice does not add a `statx` path handler. If a future device traps `statx`, D11 applies.

### Calls this slice still passes through

`read`, `write`, `futex`, `mmap`, `mprotect`, `brk`, `exit`, `exit_group`, `getpid`, and the other Decision 6 pass-throughs stay unchanged unless a later measurement shows a leak.

Path-slice entry handling stays: rewrite `openat`, `newfstatat`, and `chdir`; cancel `openat2` and a non-`AT_FDCWD` relative path with `-ENOSYS`.

### Virtual result

The backlog says a blocked call returns `-ENOSYS` or a virtual result. Section 5.5 names `VirtualCred` as a table action. Fake-root credential emulation is `ptrace-fake-root`. D4 decides what a trapped credential setter returns in this slice. Credential getters are not on the recorded trap list. This slice does not emulate `getuid` and the other getters.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec` whose entrypoint is a static aarch64 guest. The guest, or the kernel filter, raises a seccomp `SIGSYS`. |
| Inputs | The same `RuntimeSpec` fields the path slice reads. `fake_root` and `meta_db` stay unused (D4). `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of the repair table and scripted `SIGSYS` handling run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.
- On aarch64 Linux without Android's filter, the new guest calls may run and return the kernel's own result. The guest must still exit 0 if those results are `ENOSYS`, `EPERM`, or another ordinary errno. The test asserts that the process was not killed by `SIGSYS`.

### Spec checks before tracing

Unchanged from the path slice: missing rootfs, empty argv, non-absolute cwd, missing bind host, or a non-static aarch64 entrypoint make `exec` return an error and start no guest.

### Process start and path slice

Unchanged: fork, handshake, `PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL | PTRACE_O_TRACEEXEC`, translated cwd, static start, scratch inject, path rewrite, tracked cwd.

### `SIGSYS` handling

At a `SIGSYS` stop the tracer reads `si_code` and `si_syscall` through the existing siginfo wrapper.

| Case | Action |
|------|--------|
| `si_code == SYS_SECCOMP` and `si_syscall == -1` and a cancel result is pending | Swallow. Restore that `x0`. Resume with 0. |
| `si_code == SYS_SECCOMP` and a table row exists | Write that row's `x0`. Resume with 0. Do not deliver `SIGSYS`. |
| `si_code == SYS_SECCOMP` and no table row | Write `-ENOSYS`. Log the number once (D10). Resume with 0. |
| `si_code != SYS_SECCOMP` | Resume with `SIGSYS`. |
| siginfo cannot be read | `exec` returns an error and kills the guest. |

Do not resume a repaired trap with `SIGSYS`.

### Exit status of `exec`

| Outcome | Result |
|---------|--------|
| Guest exited | `Ok(status)` with the guest's exit code, or `128 + signal` if it was killed |
| Spec or host error | `Err(...)` |
| Tracer failure, failed scratch `mmap`, unexpected thread, unreadable `SIGSYS` siginfo | `Err(...)`, guest killed and reaped |

`graft run` is unchanged, so CLI exit 125 rules do not apply to this slice yet.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

No change. Runtime path resolution already exists. Task #66 is a no-op.

### `runtime-api`

No change. `RuntimeSpec` already has the fields this slice reads. Task #67 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Path slice plus `SIGSYS` repair. |
| `seccomp` | module | tracer | Repair table. Host-testable. No ptrace. |
| `Repair` | enum | `seccomp` | At least `Enosys`, `Eperm`, and `Deliver` or equivalent. `VirtualCred` appears only if D4 chooses it. |
| `seccomp::repair(nr)` | function | tracer | Syscall number in, action and `x0` out. Unknown trapped numbers return `Enosys`. |
| `tracer` | module | `exec` | Existing loop plus guest `SIGSYS` repair. |
| `syscalls` | module | tracer | Path-slice entry rules stay. |

`unsafe` remains denied outside `sys/`. `sys/` may gain nothing new if the existing `sigsys` reader already returns `si_code` and `si_syscall`.

`seccomp.rs` must not call ptrace. The tracer applies the table.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_sigsys.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `backend-ptrace`:

- `repair(99)` and `repair(293)` return `-ENOSYS` (`set_robust_list`, `rseq`).
- `repair(40)` and `repair(51)` return `-EPERM` (`mount`, `chroot`).
- `repair` of an unknown number returns `-ENOSYS`.
- A scripted trapped `rseq` produces entry, exit, `SIGSYS`, then resume with signal 0 and `x0 == -ENOSYS`. The guest is not delivered `SIGSYS`.
- A scripted trapped `mount` writes `-EPERM` and swallows `SIGSYS`.
- A `-1` cancel followed by `SIGSYS` restores the intended `x0`.
- A `SIGSYS` with `si_code != SYS_SECCOMP` is resumed with `SIGSYS`.
- Path-slice rewrite of `openat` still points the path register at the scratch slot.
- `openat2` is still cancelled with `-ENOSYS`.
- After accepting D3 and D4, add tests for `accept` and `setuid` that match the locked `x0`.

On aarch64 hosts only, a real `exec` of a small static guest:

- The path-slice guest still opens `/etc/hostname` and cannot open a missing `/system/bin/sh`.
- A guest that issues `set_robust_list` and `rseq` is not killed by `SIGSYS` and can still open a translated path.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_sigsys.rs`. One test named `device_sigsys`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_sigsys -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` containing a known string, and a static aarch64 guest this phone can run.
3. Call `PtraceBackend::exec` with that rootfs. Do not use `proot` or `--backend native`.
4. The guest issues `set_robust_list` and `rseq` with the same harmless arguments the probe uses, then opens `/etc/hostname`, writes the contents to stdout, and exits 0.
5. A second `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs.
6. Assert both results. Print enough to save. A death by `SIGSYS` fails the test.

The test needs neither network access nor a pulled image. Keep `device_path_slice` as the path-slice regression; this test adds the trapped calls that slice forbade.

## Acceptance criteria

Host tests must cover at least the following.

1. **Table:** `rseq` and `set_robust_list` map to `-ENOSYS`. `mount` and `chroot` map to `-EPERM`. An unknown number maps to `-ENOSYS`.
2. **Repair:** a scripted seccomp `SIGSYS` is swallowed and `x0` is the table result.
3. **Cancel:** a `-1` cancel `SIGSYS` still restores the intended `x0`.
4. **Delivery:** a `SIGSYS` that is not `SYS_SECCOMP` is delivered.
5. **Path slice:** `openat` rewrite, `openat2` cancel, and containment still hold.
6. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
7. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
8. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_sigsys -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. This feature is Phase 2 milestone 3. `ptrace-loader-exec` adds shebang and `PT_INTERP`. `ptrace-vfs` adds dirfds, `getcwd`, and hard-link emulation. `ptrace-fake-root` adds virtual credentials. `ptrace-unix-sockets` adds `accept` repair and `openat2` emulation if a guest needs it. `cli-backend-select` lets `graft run --backend native` call this `exec`.

Alpine `sh` and Debian `python3` are later gates. They need this bridge, and they also need the loader rewrite.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #66 | **No-op.** Path resolution already lives in `oci-core`. |
| `runtime` | #67 | **No-op.** `RuntimeSpec` already has the fields this slice reads. |
| `backend` | #68 | **Implement** the repair table and `SIGSYS` handling in `backend-ptrace`. |
| `cli` | #69 | **Add** `device_sigsys`. Leave `--backend native` rejected. |
| `verify` | #70 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #71 | **Update** README, add `docs/decisions/011-ptrace-sigsys.md` and `docs/learn/ptrace-sigsys.md`, refresh stale status lines in existing lessons. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-sigsys.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [syscall-cancel-and-sigsys.md](../learn/syscall-cancel-and-sigsys.md) stays the concept note on cancel and `SIGSYS`. The new lesson shows how Graft's table repairs a trapped call.
- [ptrace-device-probe.md](../learn/ptrace-device-probe.md) is the prerequisite for the recorded trap list and the observed stop order.
- [ptrace-path-slice.md](../learn/ptrace-path-slice.md) is the prerequisite for the tracer loop this feature extends.
- [fake-root-and-sidecar-metadata.md](../learn/fake-root-and-sidecar-metadata.md) stays the later credential lesson. This lesson names the trapped setters and the errno this slice returns, once D4 is locked.

Concepts the lesson should cover:

- Why Android reports a blocked syscall as `SIGSYS` with `si_code == SYS_SECCOMP`.
- Why the tracer, not a guest handler, must repair the trap: glibc issues `set_robust_list` and `rseq` with signals blocked.
- Entry stop, exit stop, then `SIGSYS`, matching the recorded phone.
- Why a `-1` cancel can raise `SIGSYS`, and why `x0` must be written again.
- `ENOSYS` as "this call is not available, libc may fall back" versus `EPERM` as "refused".
- Why the table is data: the allowlist changes by Android release, and this phone's probe is one record.
- Why `openat2` stays cancelled even though this phone allowed it.
- Why fake-root success and `accept` re-issue are later features.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the `rseq` / `set_robust_list` check.

The `docs` task also:

- Adds `docs/decisions/011-ptrace-sigsys.md` with context, decision, alternatives considered, and consequences.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` status row.
- Updates stale status lines in `docs/learn/syscall-cancel-and-sigsys.md`, `docs/learn/ptrace-device-probe.md`, `docs/learn/ptrace-path-slice.md`, `docs/learn/aarch64-ptrace-tracer.md`, `docs/learn/fake-root-and-sidecar-metadata.md`, `docs/learn/execve-and-dynamic-loaders.md`, and `docs/learn/graft-cli-and-runtime-backend.md`.

## Touchpoints

- Likely edits: `crates/backend-ptrace/src/seccomp.rs`, `src/tracer.rs`, `src/lib.rs`, host tests in those modules, and new `crates/cli/tests/device_sigsys.rs` plus a freestanding guest fixture if the path-slice guest cannot issue the trapped calls.
- Docs edits: `README.md`, new `docs/decisions/011-ptrace-sigsys.md`, new `docs/learn/ptrace-sigsys.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: the table and scripted `SIGSYS` path run on any host. Real `exec` runs on aarch64. Android traps are observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `seccomp.rs` is a stub.
- Guest `SIGSYS` other than cancel `si_syscall == -1` is delivered.
- Path slice `exec`, resolver, scratch, and cancel swallow **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real traps need the phone or an aarch64 host with a trap filter.
- `device_path_slice` on the recorded phone is still listed as remaining manual work. This feature's device test depends on the same start and scratch path.
- A later Android release can trap a call this phone allowed, or allow a call this phone trapped. The table must follow `SIGSYS`, not a frozen copy of this one probe, except where a locked entry cancel already exists (`openat2`).
- Returning `-ENOSYS` from `accept` lets a static guest survive. A later glibc server still needs `accept` re-issued as `accept4`.
- Returning `-EPERM` or `-ENOSYS` from `setuid` lets the guest survive. Fake root later returns 0 and updates virtual ids. That change is guest-visible and belongs to `ptrace-fake-root`.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- An allowed `clone3` that creates a thread still ends `exec` with an error until `ptrace-threads`.

## Out of scope

- Shebang, `PT_INTERP`, and `/proc/self/exe` (`ptrace-loader-exec`)
- dirfd resolution, `getcwd`, `fchdir`, `dup3`, `close_range`, and hard-link emulation (`ptrace-vfs`)
- Fake root, credential getters, and sidecar stat patch (`ptrace-fake-root`)
- Threads (`ptrace-threads`)
- Unix sockets, `SCM_RIGHTS`, `accept` as `accept4`, and `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Seccomp acceleration
- Full Decision 6 path translation (`faccessat`, `mkdirat`, `readlinkat`, and the rest)
- Marking `ptrace-sigsys` implemented or ✅ in the backlog during spec

## Open decisions

Implementation waits for a lock on each item. The recommendation is the proposed contract if the user accepts it.

### D1. When to apply a Decision 6 stub

A trapped call is visible as `SIGSYS`. Some Decision 6 stubs (`clone3`, `unshare`, `bpf`, `userfaultfd`, `faccessat2`) were allowed on the recorded phone and returned a kernel errno.

- **A.** Repair only on `SIGSYS`. An allowed call keeps the kernel result. (Recommended.)
- **B.** Also cancel those names at syscall entry with the Decision 6 errno, even when the device allows them.

A matches this feature's backlog text and uses the device's real filter. B changes allowed calls such as `clone3` (`-22`) into `-ENOSYS` and is guest-visible.

### D2. `io_uring_*` and handle calls when a later device allows them

Decision 6 says these calls are a translation bypass if allowed through. The recorded phone trapped `io_uring_setup` and `name_to_handle_at`.

- **A.** Same as D1-A: repair on `SIGSYS` only in this slice. An allowed bypass stays a later leak. (Recommended for this milestone.)
- **B.** Cancel `io_uring_setup`, `io_uring_enter`, `io_uring_register`, `name_to_handle_at`, and `open_by_handle_at` at entry with `-ENOSYS` even when allowed.

B is guest-visible on a device that allows those calls. It is closer to Decision 6's bypass rule.

### D3. Trapped `accept`

The recorded phone traps `accept`. Decision 6 lists `accept` under Unix-socket detranslation. Returning `-ENOSYS` breaks glibc servers of any socket family. Re-issuing `accept4` is the usual compatibility repair. Unix sockets are a later feature.

- **A.** On `SIGSYS`, return `-ENOSYS`. Survive this slice. Leave `accept4` re-issue to `ptrace-unix-sockets`. (Recommended for this milestone.)
- **B.** On `SIGSYS`, return `-EPERM`.
- **C.** On `SIGSYS`, re-issue `accept4` now, without pathname detranslation.

A and B only need to keep a static guest alive. C is guest-visible success and pulls socket work forward.

### D4. Trapped credential setters, including `setuid`

The recorded phone traps `setuid`. Decision 6 and Section 5.4 say setters update virtual creds and return 0 when `fake_root` is set. Fake root is a later feature. The path slice left `fake_root` with no effect. Returning 0 while `getuid` still returns the app uid is inconsistent.

- **A.** On `SIGSYS`, return `-ENOSYS`.
- **B.** On `SIGSYS`, return `-EPERM`. Do not update virtual creds. Fake root later returns 0. (Recommended.)
- **C.** On `SIGSYS`, return 0 and do not track virtual creds.
- **D.** Implement `VirtualCred` in this slice.

B matches "refused" for a call the app cannot complete. A may make libc retry. C and D change guest-visible identity and belong with fake root unless the user wants that now.

Allowed `setresuid` on this phone returned `0` for the probe's `-1, -1, -1` arguments. Under D1-A that kernel result stays. Do not intercept allowed `setresuid` in this slice.

### D5. `clone3` when it traps

The recorded phone allowed `clone3`. Decision 6 says `clone3` returns `ENOSYS` so glibc falls back to `clone`. Threads are a later feature.

- **A.** If `clone3` traps, return `-ENOSYS`. If it is allowed, leave the kernel result (D1-A). (Recommended.)
- **B.** Always cancel `clone3` with `-ENOSYS` at entry, including on this phone.

B is guest-visible on the recorded phone.

### D6. Mount and namespace traps

Decision 6 names `-EPERM` for `mount`, `umount2`, `pivot_root`, `chroot`, `unshare`, `setns`, and the new mount API. proot emulates success for some of those calls. The recorded phone trapped `mount` and `chroot` and allowed `unshare` (`-22`).

- **A.** If the call traps, return `-EPERM`. If it is allowed, leave the kernel result. (Recommended.)
- **B.** Emulate success for `mount`, `chroot`, `unshare`, and `setns`.

B is guest-visible success and is not what Decision 6 wrote.

### D7. Trapped `faccessat2` and `fchmodat2`

The recorded phone allowed both (`-22`). Decision 6 says `ENOSYS` when the policy traps them. Section 5.5 also allows re-issuing `faccessat` after translating the path. This slice does not yet rewrite `faccessat` or `fchmodat`.

- **A.** If trapped, return `-ENOSYS` so libc can fall back to `faccessat` or `fchmodat`. (Recommended.)
- **B.** If trapped, translate the path and re-issue the older call.

B needs path handlers this slice does not otherwise add.

### D8. `pidfd_getfd`

Decision 4 says stub it with `ENOSYS`. The recorded phone allowed it and returned `-EBADF` (`-9`) for the probe's arguments.

- **A.** Repair only if it traps, with `-ENOSYS`. Leave the allowed kernel result. (Recommended.)
- **B.** Always cancel `pidfd_getfd` with `-ENOSYS` at entry.

B is guest-visible on the recorded phone.

### D9. Guest `ptrace` and `seccomp(SECCOMP_MODE_FILTER)`

Decision 6 names `-EPERM` so nested tracing cannot hide calls, and so a guest filter cannot hide syscalls from the tracer. Those calls are usually allowed, so `SIGSYS` may never fire.

- **A.** Leave them for a later slice unless they trap. If they trap, the table returns `-EPERM`. (Recommended for this milestone.)
- **B.** Cancel guest `ptrace` and `seccomp(SECCOMP_MODE_FILTER)` at entry with `-EPERM` now.

B is guest-visible on every host, including aarch64 Linux with no Android filter.

### D10. Logging an unknown trapped syscall

Section 5.5 says the number is logged once. `PtraceBackend::exec` is a library call today.

- **A.** Write one line to stderr the first time each unknown number is repaired, for example `graft-ptrace: trapped syscall N repaired as ENOSYS`. (Recommended.)
- **B.** Keep a counter the device test can print, and write nothing during a normal `exec`.
- **C.** Do not log in this slice. Repair still returns `-ENOSYS`.

A matches the plan. The exact line format can vary if the docs task records it.

### D11. Unknown trapped syscall default

Section 5.5 says unknown trapped syscalls become `ENOSYS`. Decision 6 names `-EPERM` for some calls the probe never tried.

- **A.** Unknown `SIGSYS` returns `-ENOSYS`, including an unlisted name. Named Decision 6 `EPERM` rows still return `-EPERM` when those numbers are in the table. (Recommended.)
- **B.** Unknown `SIGSYS` returns `-EPERM`.

A matches Section 5.5. libc often treats `ENOSYS` as "try an older call".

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

- Repair Android seccomp `SIGSYS` in the existing static-guest tracer: swallow the signal, write `-ENOSYS` or the Decision 6 errno, and keep swallowing a `-1` cancel `SIGSYS`.
- `seccomp.rs` becomes the host-testable repair table. `oci-core` and `runtime-api` stay unchanged. `--backend native` stays rejected.
- Recorded phone traps used by this spec: `set_robust_list`, `rseq`, `futex_waitv`, `io_uring_setup`, `name_to_handle_at`, `accept`, `setuid`, `chroot`, `mount`. Allowed results stay as recorded.
- Open decisions D1–D11 must be locked before implementation. Guest-visible choices include `accept`, `setuid`, and whether allowed Decision 6 stubs are cancelled at entry.
- The docs task writes `docs/learn/ptrace-sigsys.md`. Phone proof is ignored `device_sigsys`.
