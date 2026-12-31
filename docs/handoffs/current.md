# Handoff: Threads, clone races, execve from a non-leader thread, and signals

**Status:** spec  
**Created:** 2026-12-31  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The `ptrace-threads` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Threads, clone races, `execve` from a non-leader thread, signals". The implementable contract is this handoff, plus the design sources named below.

`PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. It rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, presents virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar, emulates refused `chown` and `mknod`, repairs Android seccomp `SIGSYS`, and answers `/proc/self/exe`. It still traces one TID. An extra process or thread ends `exec` with `unexpected extra process or thread` and kills the tree. `waitpid` waits only on the original child pid. Ptrace options are `TRACESYSGOOD`, `EXITKILL`, and `TRACEEXEC`. `TRACECLONE`, `TRACEFORK`, and `TRACEVFORK` stay off. Scratch is one 8 KiB slot. `clone` and `clone3` pass through. `--backend native` is rejected.

The skill’s canonical branch is `feature/ptrace-threads`. This spec PR uses `cursor/ptrace-threads-spec`.

Decisions that need the user are listed under **Open decisions**. Recommended options are named. None of those choices is locked in this spec. Implementation waits until the user accepts them.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-threads` |
| Parent issue | #96 — https://github.com/SpektrNO/graft/issues/96 |
| Open tasks | `oci` (#98), `runtime` (#99), `backend` (#100), `cli` (#101), `verify` (#102), `docs` (#103). Spec #97 is the current task. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Parent feature: #96. The parent issue stays open until implementation lands.

## Intent

After this feature, a guest under `PtraceBackend::exec` can create threads and, according to the locked D1 choice, child processes; the tracer follows every new TID, keeps per-TID syscall and scratch state, lets a non-leader thread `execve`, and delivers ordinary signals, including `SIGINT` and `SIGTERM`.

## Goal

Prove multi-task tracing on a phone before Unix sockets. Alpine `sh` forks. glibc starts threads. `make -j` races clone stops. Phase 2 exit item 5 names threaded opens and `SIGINT` / `SIGTERM`. This slice is Phase 2 milestone 7. ADR 014 left one TID here.

## Scope

In scope for this feature:

- Wait for every traced TID with `waitpid(-1, ..., __WALL)`.
- Enable the ptrace options D1 needs, set the same options on each new TID, and keep a pending-stop map for a child stop that arrives before the clone, fork, or vfork event.
- Give each live TID per-thread syscall state and a private scratch slot. Share one mapping inside a `CLONE_VM` group. Allocate a new mapping for a new address space.
- Handle `execve` from a non-leader thread: surviving TID becomes the leader, vanished TIDs drop, scratch is allocated again after `PTRACE_EVENT_EXEC`.
- Deliver ordinary signals. Repair `SIGSYS` as ADR 011 and ADR 014 already do. Leave kernel restart codes alone.
- Host tests, an ignored device test that calls the backend directly, an ADR after the user locks decisions, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-fake-root`, `ptrace-threads`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decision 2, Decision 3, Decision 4, Decision 6, Section 5.1, Section 5.3, and Phase 2 milestone 7
- [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md), [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md), [docs/decisions/012-ptrace-loader-exec.md](../decisions/012-ptrace-loader-exec.md), [docs/decisions/013-ptrace-vfs.md](../decisions/013-ptrace-vfs.md), and [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md)
- [docs/learn/signals-and-threads.md](../learn/signals-and-threads.md), [docs/learn/scratch-memory.md](../learn/scratch-memory.md), [docs/learn/aarch64-ptrace-tracer.md](../learn/aarch64-ptrace-tracer.md), [docs/learn/ptrace-fake-root.md](../learn/ptrace-fake-root.md), [docs/learn/ptrace-sigsys.md](../learn/ptrace-sigsys.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The loader-exec handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results. The assignment for this spec reported that `device_fake_root` passed after PR 185.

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

Facts this feature uses from that record:

- The phone is aarch64 Android 17, 4 KB pages, seccomp filter mode.
- `clone3` is allowed on this phone and returned `-EINVAL` for the probe’s empty arguments. A later device can still trap it.
- `clone`, `fork`, `vfork`, `wait4`, `waitid`, `kill`, and signal syscalls were not probe candidates. This spec does not claim a trap result for them.
- `rseq` and `set_robust_list` trap. Glibc thread start needs those repairs, which ADR 011 already provides.
- This recorded phone is 4 KB. `ops-device-matrix` still collects a 16 KB device.
- The probe did not measure `TRACECLONE`, a child `SIGSTOP` race, or signal delivery during `exec`.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 7 is threads, clone races, `execve` from a non-leader thread, and signals (Section 7).
2. Inject one anonymous mapping per address space (`CLONE_VM` group). Give each live TID a private slot. Slot index is a dense id of the TID inside the `mm`. A TID keeps its slot from syscall entry until that TID’s syscall-exit stop (Decision 2).
3. `execve` replaces the address space. Drop the mapping on `PTRACE_EVENT_EXEC` and allocate again at the next stop. A failed `execve` keeps the old mapping (Decision 2).
4. `fork` / `clone` without `CLONE_VM` gets a new `mm` and a new mapping. `CLONE_VM` shares the mapping and the slot table (Decision 2).
5. Do not write rewritten paths below `sp`. Stack scratch is not the default (Decision 2).
6. Cancel with `NT_ARM_SYSTEM_CALL` `-1` and always set `x0`. Do not synthesize `-ERESTARTSYS` / `-ERESTARTNOINTR` / `-ERESTART_RESTARTBLOCK`. If a real syscall exits with one of those, leave registers alone so `SA_RESTART` works (Decision 3).
7. `/proc/<tid>/fd` and `/proc/<tid>/cwd` stay the source of truth. Reads use the TID that stopped (Decision 4).
8. Loop with `waitpid(-1, &status, __WALL)` (Section 5.1).
9. Per-TID state is at least `Running` and `InSyscall { nr, orig_args, skip }`, plus a pending-stop map for a child `SIGSTOP` that arrives before `PTRACE_EVENT_CLONE` / `FORK` (Section 5.1).
10. One tracer thread owns all mutation. Tracee threads may run in parallel (Section 5.1).
11. `CLONE_VFORK` means the parent waits until the child execs or exits. The tracer must not assume the parent is runnable during that window (plan lesson notes; Section 5.1).
12. `openat2` stays cancelled with `-ENOSYS`. Emulation stays with `ptrace-unix-sockets`.
13. `execveat` stays cancelled with `-ENOSYS`.
14. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace.
15. The native backend is a compatibility shim. Do not describe Graft as a security sandbox.
16. `--backend native` stays rejected until `cli-backend-select`.
17. `ptrace-private-net` and `ptrace-sysv-shm` start after Phase 2 exit and `cli-backend-select`. They are out of this spec.
18. Seccomp acceleration stays off until native exit tests pass.
19. Repair Decision 6 stubs only on `SIGSYS`. An allowed call keeps the kernel result, except the fake-root intercepts ADR 014 already locked.
20. Fake-root credentials, sidecar `stat` patch, and `chown` / `mknod` stay as ADR 014 implemented them. This slice makes that state follow threads and child processes according to the locked D3 choice.
21. Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, and fake root stay.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`. No field names a thread or process limit.
3. `PtraceBackend::exec` starts one guest child. The child calls `setsid`, `PTRACE_TRACEME`, and `SIGSTOP`. The parent sets `TRACESYSGOOD | EXITKILL | TRACEEXEC`.
4. `GuestChild::wait` calls `waitpid(self.pid, ..., __WALL)`. Register, memory, resume, and procfs helpers use that same original pid.
5. After the guest has started, `task_count() > 1` makes `exec` return `unexpected extra process or thread` and kill the tree. `descendant_count` counts `/proc/<pid>/task` plus other processes whose parent is that pid.
6. `classify_entry` does not name `clone` or `clone3`. Both pass through. A trapped `clone3` returns `-ENOSYS`. An allowed `clone3` is not cancelled at entry. The existing host test `allowed_clone3_is_not_cancelled_at_entry` and `extra_task_kills_the_tree` record that one-TID rule.
7. Scratch is `SLOT_COUNT = 1`. The mapping grows when a rewritten `execve` does not fit. `slot_addr` returns the base.
8. Session state is one set of syscall flags, one pending cancel, one guest cwd, one `exe_guest`, one `VirtualCreds`, and one sidecar index. `is_exe_name` compares `/proc/<pid>/exe` against `self.tracee.pid()`, which is the original child.
9. Ordinary ptrace signal stops currently resume with that signal, except startup `SIGSTOP`. `SIGSYS` with `si_code == SYS_SECCOMP` is repaired. The tracer does not catch `SIGINT` or `SIGTERM` in the Graft process. The guest child left the terminal process group with `setsid`, so a terminal Ctrl-C does not reach that child by process group.
10. `backend-proot` forwards `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` when `si_code` is not `SI_KERNEL`.
11. Guest `execve` is rewritten for the one TID. A later guest `execve` that returns `EACCES` still returns that errno to the guest, as ADR 012 records.
12. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host. `device_fake_root` is the latest of those tests.
13. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked prior decisions

Do not reopen these:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- `openat2` stays cancelled with `-ENOSYS`.
- `execveat` stays cancelled with `-ENOSYS`.
- Repair unnamed traps only on `SIGSYS`.
- Sidecar v1 bytes stay as ADR 002 locked them.
- Hard-link backing files stay `.graft-hl.` names.
- Path-slice, `SIGSYS` repair, loader exec, VFS, and fake root stay.
- Guest pids stay the real kernel ids. This feature does not add a pid namespace.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

No change. Path resolution, reverse-map, and the sidecar index already exist. Task #98 is a no-op unless a later locked choice names a new helper.

### `runtime-api`

No change. Task #99 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Fake-root slice plus this multi-task slice. |
| per-TID table | module or session state | tracer loop | Host-testable `Running` / `InSyscall`, pending-stop map, dense scratch slot. No ptrace in the bookkeeping helpers. |
| `syscalls` | module | tracer | `clone` / `clone3` classification and flag decode. Path rewrite still uses the stopped TID’s cwd and fds. |
| `seccomp` | module | `SIGSYS` | Existing table. A trap on a non-leader TID is repaired for that TID. |
| `tracer` | module | `exec` | `waitpid(-1, __WALL)`, clone/fork/vfork events, per-TID rewrite, non-leader `execve`, and signal delivery. |
| `scratch` | module | tracer | More than one slot. Grow the mapping when the live TID count needs it. |
| `sys` | module | wait, options, event messages | `PTRACE_O_TRACECLONE` and, if D1 requires them, `TRACEFORK` / `TRACEVFORK`. `PTRACE_GETEVENTMSG` for the new TID. Wait returns the stopped TID. |

`unsafe` remains denied outside `sys/`. `elf.rs` stays free of ptrace.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_threads.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `backend-ptrace`, with scripted or pure helpers:

- A pending `SIGSTOP` for an unknown TID is stored. The matching clone or fork event then applies that stop.
- A clone event with no pending stop creates per-TID state and waits for the new TID’s first stop.
- Two TIDs in one `CLONE_VM` group receive different scratch slots. Each slot stays reserved until that TID’s exit stop.
- A TID’s syscall state is not advanced by another TID’s stop.
- `clone` flags decode `CLONE_VM`, `CLONE_THREAD`, and `CLONE_VFORK` from the aarch64 `clone` argument.
- `clone3` flags decode from a `clone_args` buffer whose first field is `flags`.
- A trapped `clone3` is still repaired as `-ENOSYS`.
- An allowed `clone3` is not cancelled at entry.
- `openat2` is still cancelled with `-ENOSYS`.
- `execveat` is still cancelled with `-ENOSYS`.
- `/proc/self/exe` still returns the remembered guest path of the stopped process.
- A trapped `rseq` is still repaired.
- Fake-root `getuid` still returns 0 when `fake_root` is true.
- A syscall exit of `-ERESTARTSYS` leaves registers unchanged.

On aarch64 hosts only, a real `exec` of a small guest:

- The path-slice containment check still holds.
- The guest can create the tasks D1 accepts, open a file from more than one TID, and exit 0.
- A non-leader `execve` replaces the thread group and the surviving guest still sees guest paths.
- An ordinary signal reaches a guest handler, according to D4.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_threads.rs`. One test named `device_threads`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_threads -- --ignored --nocapture
```

Steps inside the test follow D7. The recommended D7 A steps are:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` and the checked-in freestanding static guest. Bind host `/proc` at guest `/proc`. Set `fake_root: true`. Do not use `proot` or `--backend native`.
3. Call `PtraceBackend::exec`. The guest starts a `CLONE_VM | CLONE_THREAD` thread. Both TIDs `openat` `/etc/hostname` and write a result line. The leader joins. `gettid` of the worker differs from `getpid`. The open succeeds.
4. If D1 includes processes: the guest forks, the child writes its own result, the parent `wait4`s, and both lines appear.
5. A worker thread that is not the leader `execve`s a second static image in the same rootfs. That image writes a result and exits 0. Sibling threads are gone.
6. The guest installs a handler and receives the signal D4 names. The handler runs.
7. A second `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs. A child or thread that tries the same open must also observe `ENOENT`.
8. Print `device.page_size`. Assert the results. Print enough to save.

The test needs neither network access nor a pulled image. Keep `device_path_slice`, `device_sigsys`, `device_loader_exec`, `device_vfs`, and `device_fake_root` as regressions.

## Acceptance criteria

Host tests must cover at least the following. Where a criterion names a D item, apply the option the user locks.

1. **Multi-TID wait:** `exec` follows every TID D1 accepts. An extra accepted task no longer ends `exec` with `unexpected extra process or thread`.
2. **Clone race:** a child `SIGSTOP` that arrives before the clone, fork, or vfork event is held in the pending-stop map and applied when the event arrives. The new TID is not left stopped forever.
3. **Scratch:** `CLONE_VM` threads share one mapping and use distinct slots. A new address space gets a new mapping. `execve` drops the old mapping and allocates again. Failed `execve` keeps the old mapping.
4. **Per-TID rewrite:** a relative `openat` on a worker TID uses that TID’s dirfd and the process guest cwd. Two TIDs in flight do not overwrite each other’s rewritten paths.
5. **Non-leader `execve`:** a successful `execve` from a non-leader drops sibling TID state, keeps the execing TID as the new leader, rewrites the path, and answers `/proc/self/exe` with the new guest path. A failed `execve` leaves every thread in place.
6. **clone3:** follow D2. A trap stays `-ENOSYS` unless D2 chooses otherwise. An allowed `clone3` that creates a task is followed like `clone`.
7. **Signals:** ordinary signals are delivered according to D4. `SIGSYS` repair still swallows seccomp traps and cancel `SIGSYS`. Restart codes are left alone.
8. **Shared process state:** threads in one group share guest cwd, fd table, virtual creds, sidecar, and `/proc/self/exe`, according to D3. A forked child copies or shares that state according to D3.
9. **Exit of `exec`:** follow D6. A worker `exit` does not end `exec` while the process still lives. `exit_group` or death of the waited guest ends `exec` with that status.
10. **Containment:** a missing guest `/system/bin/sh` does not open from the leader, a worker thread, or a child process.
11. **Prior slices:** dirfd rewrite, `getcwd`, hard links, fake root, `openat2` cancel, `/proc/self/exe`, loader rewrite, and trapped-call repair still hold.
12. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
13. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
14. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_threads -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. `ptrace-sigsys` repairs Android traps. `ptrace-loader-exec` starts a dynamic guest. `ptrace-vfs` added dirfd resolution, guest cwd, and hard links. `ptrace-fake-root` added virtual credentials. This feature is Phase 2 milestone 7. `ptrace-unix-sockets` adds `accept` repair, `SCM_RIGHTS`, and `openat2` emulation if a guest needs it. `cli-backend-select` lets `graft run --backend native` call this `exec`. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

Alpine `sh` and Debian `python3` are later gates. They need this slice. D7 A stops this device test at the freestanding guest.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #98 | **No-op.** Path policy and the sidecar index already exist. |
| `runtime` | #99 | **No-op.** `RuntimeSpec` needs no new field. |
| `backend` | #100 | **Implement** multi-TID wait, clone-race handling, per-TID scratch, non-leader `execve`, and signal delivery in `backend-ptrace`. |
| `cli` | #101 | **Add** `device_threads`. Leave `--backend native` rejected. |
| `verify` | #102 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #103 | **Update** README and `docs/learn/ptrace-threads.md`, refresh stale status lines in existing lessons, and write `docs/decisions/015-ptrace-threads.md` from the locked choices. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-threads.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [signals-and-threads.md](../learn/signals-and-threads.md) stays the concept note. The new lesson shows how Graft’s tracer follows every TID.
- [scratch-memory.md](../learn/scratch-memory.md) is the prerequisite for per-TID slots.
- [aarch64-ptrace-tracer.md](../learn/aarch64-ptrace-tracer.md) is the prerequisite for `waitpid`, ptrace options, and per-TID state.
- [ptrace-fake-root.md](../learn/ptrace-fake-root.md) is the prerequisite for virtual creds that threads in one group must share.
- [ptrace-sigsys.md](../learn/ptrace-sigsys.md) is the prerequisite for `rseq` and `set_robust_list` at thread start.

Concepts the lesson should cover:

- Why a TID is what `waitpid` reports, and why `getpid` returns the TGID.
- Why `CLONE_VM` shares scratch mapping and still needs a private slot per TID.
- Why a child `SIGSTOP` can arrive before `PTRACE_EVENT_CLONE`.
- Why `waitpid` must use `-1` and `__WALL` once more than one TID exists.
- Why `execve` from a worker kills sibling threads and replaces the address space.
- Why the guest child called `setsid`, and why the tracer must forward `SIGINT` / `SIGTERM`.
- Why a syscall restart code must not be overwritten.
- Why `clone3` may run on this phone and still needs the same follow-up as `clone`.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the thread, fork, non-leader `execve`, and signal checks.

The `docs` task also:

- Writes `docs/decisions/015-ptrace-threads.md` after the user locks D1–D8.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` status row.
- Updates stale status lines in `docs/learn/signals-and-threads.md`, `docs/learn/scratch-memory.md`, `docs/learn/aarch64-ptrace-tracer.md`, `docs/learn/ptrace-fake-root.md`, `docs/learn/graft-cli-and-runtime-backend.md`, and `docs/learn/README.md`.

## Touchpoints

- Likely edits: `crates/backend-ptrace/src/tracer.rs`, `src/scratch.rs`, `src/syscalls.rs`, `src/procfs.rs`, `src/lib.rs`, `src/sys/` wait and options, a per-TID helper, host tests, and new `crates/cli/tests/device_threads.rs` plus a guest fixture.
- Docs edits: `README.md`, new `docs/decisions/015-ptrace-threads.md` after lock, new `docs/learn/ptrace-threads.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: pending-stop, slot assignment, and flag decode run on any host. Real multi-TID `exec` runs on aarch64. Phone `TRACECLONE` and signal delivery are observed on a device.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- An extra process or thread still ends `exec` with an error.
- `waitpid` still waits only on the original pid.
- Scratch still has one slot.
- `clone` and `clone3` still pass through with no follow-up attach options.
- Register and procfs helpers still use the original child pid.
- Path slice, `SIGSYS` repair, loader exec, VFS, and fake root **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real multi-TID exec needs an aarch64 host or the phone.
- The probe did not measure `TRACECLONE`, the child-stop race, or forwarded `SIGINT` during `exec`. The device test is the first record of those on the phone.
- `GuestChild::wait` today waits only on the original pid. A new TID can stop without the current loop seeing it.
- Live helpers bind registers, memory, and `/proc/<tid>/fd` to the original pid. A worker TID’s rewrite would otherwise read the leader’s registers.
- `is_exe_name` currently matches `/proc/<leader>/exe`. A forked child needs its own remembered guest path.
- One `VirtualCreds` and one guest cwd are correct for threads only if D3 shares them inside the thread group.
- The guest child called `setsid`. Without tracer forwarding, Ctrl-C may never reach the guest.
- `inject_mmap` currently waits without naming a TID. Multi-TID inject must not consume another thread’s stop.
- An allowed `clone3` that creates a thread will currently kill the tree after the extra-task check.
- Alpine `sh` may still fail after this slice if it needs Unix sockets.
- A later guest `execve` that returns `EACCES` on the recorded phone still cannot start a second program, as ADR 012 records.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Android may cap threads or processes for the app UID. This spec does not invent a Graft thread limit.

## Out of scope

- Unix sockets, `SCM_RIGHTS`, `accept` as `accept4`, and `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Private networking and System V shared memory (`ptrace-private-net`, `ptrace-sysv-shm`)
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- Pid namespaces or virtual guest pids
- Changing sidecar v1 bytes
- Restitching extract-time hard-link copies into shared inodes
- Marking `ptrace-threads` implemented or ✅ in the backlog during spec

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec`. A running guest issues `clone`, `clone3`, `fork`, `vfork`, `execve` from any live TID, `exit`, `exit_group`, `wait4`, `waitid`, or receives a signal. |
| Inputs | `RuntimeSpec` fields. `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of pending-stop, slot assignment, and flag decode run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.

### Spec checks before tracing

Unchanged from fake root. Missing rootfs, empty argv, non-absolute cwd, a missing bind host, an unclassifiable entrypoint, or an unreadable present `meta_db` when `fake_root` is true still make `exec` return an error and start no guest.

### Process start and prior slices

Fork, handshake, scratch inject, path rewrite, tracked cwd, hard links, `SIGSYS` repair, fake root, shebang, `PT_INTERP` rewrite, and `/proc/self/exe` stay. After the initial `SIGSTOP`, set `TRACESYSGOOD | EXITKILL | TRACEEXEC` and the D1 follow options. Resume the leader with `PTRACE_SYSCALL`.

### Wait loop

`wait` returns the stopped TID, the decoded `WaitStatus`, and the ptrace event. Use `waitpid(-1, ..., __WALL)`. A stop for a TID with no table entry goes to the pending-stop map unless the stop is a death of an already reaped task.

When a `PTRACE_EVENT_CLONE`, `FORK`, or `VFORK` arrives, read the new TID from `PTRACE_GETEVENTMSG`, create its state, set the same ptrace options on that TID, and apply any pending stop. Resume both TIDs according to their own state.

Death of a non-leader thread drops that TID’s state and scratch slot. Death of a process follows D6.

### clone and clone3

aarch64 numbers: `clone` 220, `clone3` 435.

`clone` flags are the first argument. `clone3` flags are the first `u64` of the `clone_args` buffer. A fault reading `clone3` args is `EFAULT`.

Both calls otherwise run on the kernel, subject to D2. The tracer does not rewrite clone flags. Nested pid namespaces are out of scope.

On successful task creation the kernel reports the matching ptrace event because the follow options are set. The parent’s clone exit returns the new TID, or 0 in the child, as the kernel already does.

`CLONE_VFORK` keeps the parent blocked in the kernel until the child execs or exits. The tracer continues to service the child.

### Per-TID syscall state

Each TID has its own `expecting_exit`, pending cancel, cancel `SIGSYS` wait, and scratch slot. Path rewrite reads paths from that TID’s memory. Dirfd lookup uses `/proc/<tid>/fd/<n>` for the stopped TID. Guest cwd is process state under D3.

`inject_mmap` for a new address space runs on the TID that needs the mapping. Stops of other TIDs during that inject are queued, not consumed as the mmap exit.

### execve from a non-leader

`execve` rewrite stays the ADR 012 classifier. Any live TID may call it. On `PTRACE_EVENT_EXEC`, drop sibling TIDs in that thread group, drop the old mapping, remember the new guest path for the surviving process, drop `CLOEXEC` side-table entries, and allocate scratch again at the next stop. A failed `execve` does not raise `PTRACE_EVENT_EXEC` and leaves the group unchanged.

`/proc/self/exe`, `/proc/<pid>/exe`, `/proc/thread-self/exe`, and `/proc/<pid>/task/<tid>/exe` answer with the remembered guest path of the stopped TID’s process.

### Signals

`SIGSYS` repair stays per stopped TID. Startup `SIGSTOP` before the guest has started still starts a userspace-mapped guest. After start, a ptrace signal-delivery stop resumes with that signal unless the tracer is injecting or suppressing it under D4.

Leave `-ERESTARTSYS` and the other restart codes unchanged at syscall exit.

`exit` 93 and `exit_group` 94 pass through. The tracer notices the death stops.

`kill`, `tkill`, `tgkill`, `rt_sigaction`, `rt_sigprocmask`, `rt_sigreturn`, `wait4`, `waitid`, `getpid`, `gettid`, and `getppid` pass through. Guest pids stay real.

### Exit status of `exec`

| Outcome | Result |
|---------|--------|
| Waited guest exited | `Ok(status)` with the guest's exit code, or `128 + signal` if it was killed. Remaining traced descendants follow D6. |
| Spec or host error | `Err(...)` |
| Tracer failure, failed scratch `mmap`, lost TID, unreadable `SIGSYS` siginfo, unreadable required sidecar | `Err(...)`, traced tree killed and reaped |

`graft run` is unchanged, so CLI exit 125 rules do not apply to this slice yet.

## Open decisions

The user needs to choose these. Recommended options are marked. This spec does not lock them.

- **D1. Which new tasks this slice follows.**
  - **A (recommended).** Follow threads (`CLONE_VM` with or without `CLONE_THREAD`), `fork` / `clone` without `CLONE_VM`, and `vfork`. Enable `TRACECLONE`, `TRACEFORK`, and `TRACEVFORK`. Alpine `sh` forks. Plan Section 5.1 names all three options.
  - **B.** Follow threads only. A guest `fork` still ends `exec` with an error.
  - **C.** Follow threads and `fork`. Leave `vfork` as an error until a later slice.
- **D2. `clone3`.**
  - **A (recommended).** Keep ADR 011: a trapped `clone3` returns `-ENOSYS`; an allowed `clone3` keeps the kernel result. If that allowed call creates a task, follow it with the same event path as `clone`. Decode flags from the guest `clone_args`.
  - **B.** Cancel every `clone3` at entry and return `-ENOSYS`, so libc falls back to `clone`.
  - **C.** Rewrite an allowed `clone3` into `clone` before the kernel runs it.
- **D3. Which state threads and child processes share.**
  - **A (recommended).** Threads in one group share guest cwd, virtual creds, sidecar, `O_CLOEXEC` side table, and remembered `/proc/self/exe`. A forked child copies cwd, virtual creds, sidecar view, and the parent’s remembered exe, then owns its own copies. The sidecar file stays one `meta_db`; writes stay atomic.
  - **B.** Give every TID its own cwd and virtual creds, including threads.
  - **C.** Share cwd and creds across fork as well as threads.
- **D4. Signal delivery.**
  - **A (recommended).** Keep delivering a ptrace signal-delivery stop by resuming with that signal, except `SIGSYS` repair and the pre-start `SIGSTOP`. Also catch `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` in the tracer and inject each caught signal into the guest, matching `backend-proot`’s forwarded set. The guest child called `setsid`, so a terminal signal does not reach it by process group. Phase 2 exit names `SIGINT` and `SIGTERM`.
  - **B.** Only resume ptrace signal stops. Do not catch signals in the Graft process.
  - **C.** Catch and inject only `SIGINT` and `SIGTERM`.
- **D5. Which TID receives a process-directed injected signal.**
  - **A (recommended).** Inject into the current thread-group leader. Thread-directed signals the guest sends itself stay kernel-delivered and appear as ptrace stops.
  - **B.** Inject into every live TID of that group.
  - **C.** Inject into the TID that most recently stopped.
- **D6. When `exec` returns, and what happens to leftover descendants.**
  - **A (recommended).** Return when the original guest process exits or is killed. Then kill and reap remaining traced descendants. A shell that has already waited for its children is the usual case; leftover children should not outlive `exec`.
  - **B.** Wait until every traced descendant has exited, then return the original process’s status.
  - **C.** Return when the original process exits and leave descendants running.
- **D7. How far the device test goes.**
  - **A (recommended).** Freestanding static guest: thread create plus `openat` from both TIDs, `fork` plus `wait4` if D1 includes processes, non-leader `execve`, one delivered signal, and containment of `/system/bin/sh` from a worker or child.
  - **B.** Threads and signals only. No `fork` and no non-leader `execve` on the phone.
  - **C.** Also run Alpine `sh -c` from a pulled image.
- **D8. Scratch growth when the live TID count rises.**
  - **A (recommended).** Start with enough slots for the current live TIDs of that `mm`, at least one. When a new TID needs a slot and the mapping is full, inject a larger anonymous mapping, copy live slot bytes, and use the new base. Slot size stays 8 KiB. Decision 2 already requires per-TID slots; this choice is only the grow rule.
  - **B.** Preallocate a fixed large slot count at the first mapping, and fail `exec` if the guest exceeds it.
  - **C.** Keep one slot and serialize every rewritten syscall across TIDs.

No open decision is locked. Implementation starts after the user accepts a choice for each item.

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

- Follow every guest TID: clone races, per-TID scratch slots, `execve` from a non-leader thread, and ordinary signals. One TID is no longer the rule.
- `waitpid(-1, __WALL)`, pending-stop map, and `TRACECLONE` (plus fork/vfork if D1 A) replace the extra-task kill.
- `oci-core` and `runtime-api` stay unchanged. `--backend native` stays rejected.
- D1–D8 are open, each with a recommended option. Implementation waits for the user to lock them.
- The docs task writes `docs/learn/ptrace-threads.md`. Phone proof is ignored `device_threads`. `ptrace-private-net` and `ptrace-sysv-shm` stay out of this spec.
