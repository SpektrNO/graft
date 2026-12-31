# Handoff: Unix sockets, `SCM_RIGHTS`, and `openat2` emulation if a guest needs it

**Status:** spec  
**Created:** 2026-12-31  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The `ptrace-unix-sockets` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Unix sockets, `SCM_RIGHTS`, `openat2` emulation if a guest needs it". The implementable contract is this handoff, plus the design sources named below.

`PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. It rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, presents virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar, emulates refused `chown` and `mknod`, repairs Android seccomp `SIGSYS`, follows every TID, keeps per-TID scratch, lets a non-leader thread `execve`, and delivers ordinary signals. Pathname `AF_UNIX` `bind`, `connect`, `sendto`, and `sendmsg` still pass through, so a guest socket node can appear on the host filesystem. `getsockname`, `getpeername`, `accept4`, `recvfrom`, and `recvmsg` still return host paths when the kernel fills a pathname address. Trapped `accept` still returns `-ENOSYS`. `openat2` is still cancelled with `-ENOSYS`. `--backend native` is rejected.

The skill’s canonical branch is `feature/ptrace-unix-sockets`. This spec PR uses `cursor/ptrace-unix-sockets-spec`.

Decisions that need the user are listed under **Open decisions**. Recommended options are named. None of those choices is locked in this spec. Implementation waits until the user accepts them.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-unix-sockets` |
| Parent issue | #104 — https://github.com/SpektrNO/graft/issues/104 |
| Open tasks | `oci` (#106), `runtime` (#107), `backend` (#108), `cli` (#109), `verify` (#110), `docs` (#111). Spec #105 is the current task. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Parent feature: #104. The parent issue stays open until implementation lands.

## Intent

After this feature, a guest under `PtraceBackend::exec` can bind, connect, and exchange pathname Unix sockets inside the guest tree, pass a directory fd with `SCM_RIGHTS` and then `openat` relative to that fd, and handle `accept` according to the locked D2 choice. `openat2` follows the locked D3 choice.

## Goal

Prove pathname Unix sockets and fd passing on a phone after threads. Alpine `sh` and many package scripts talk over `/tmp` sockets. glibc calls `accept`. Plan Decision 4 made `/proc/<tid>/fd` the source of truth because `SCM_RIGHTS` installs an fd with no `open` in the receiver. This slice is Phase 2 milestone 8. ADR 011 left trapped `accept` as `-ENOSYS` here. ADR 010 through ADR 015 left `openat2` cancelled with `-ENOSYS`.

## Scope

In scope for this feature:

- Translate a pathname `AF_UNIX` address on `bind`, `connect`, `sendto`, and `sendmsg`. Detranslate a pathname address on `getsockname`, `getpeername`, `accept4`, `recvfrom`, and `recvmsg`. Cover `sendmmsg` and `recvmmsg` only if the locked D1 choice includes them.
- Leave an abstract address (leading NUL) and an unnamed address (`addrlen` 2) unchanged.
- Leave `AF_INET`, `AF_INET6`, and other non-`AF_UNIX` families unchanged. Containers still share Android’s network.
- Repair trapped `accept` according to the locked D2 choice, and detranslate the peer address `accept` or `accept4` writes.
- Keep `/proc/<tid>/fd` as the source of truth after `SCM_RIGHTS`. A relative `openat` on a received directory fd must reverse-map.
- Keep `openat2` on the locked D3 choice. Incomplete emulation returns `-ENOSYS`.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-threads`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decision 2, Decision 3, Decision 4, Decision 6, Section 5.1, Section 5.5, Section 5.6, and Phase 2 milestone 8
- [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md), [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md), [docs/decisions/012-ptrace-loader-exec.md](../decisions/012-ptrace-loader-exec.md), [docs/decisions/013-ptrace-vfs.md](../decisions/013-ptrace-vfs.md), [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md), and [docs/decisions/015-ptrace-threads.md](../decisions/015-ptrace-threads.md)
- [docs/learn/unix-sockets-and-scm-rights.md](../learn/unix-sockets-and-scm-rights.md), [docs/learn/fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md), [docs/learn/ptrace-vfs.md](../learn/ptrace-vfs.md), [docs/learn/ptrace-sigsys.md](../learn/ptrace-sigsys.md), [docs/learn/ptrace-threads.md](../learn/ptrace-threads.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The loader-exec handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results. The assignment for this spec reported that `device_threads` passed after PR 196.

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
- `accept` traps with `SIGSYS` on this phone. `accept4` was not a probe candidate. This spec does not claim a trap result for `accept4`. Plan Decision 6 and ADR 011 treat `accept4` as the Android accept call.
- `openat2` is allowed on this phone and returned `-EINVAL` for the probe’s empty arguments. Path slice still cancels it so an untranslated open cannot reach a host path.
- `bind`, `connect`, `sendto`, `sendmsg`, `getsockname`, `getpeername`, `recvfrom`, `recvmsg`, `sendmmsg`, and `recvmmsg` were not probe candidates. This spec does not claim a trap result for them.
- The probe did not measure pathname Unix sockets, `sun_path` length, `SCM_RIGHTS`, or `/proc/<tid>/fd` of a received directory fd.
- This recorded phone is 4 KB. `ops-device-matrix` still collects a 16 KB device.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 8 is Unix sockets, `SCM_RIGHTS`, and `openat2` emulation if a guest needs `RESOLVE_IN_ROOT` (Section 7).
2. Translate `bind`, `connect`, `sendto`, and `sendmsg` for `AF_UNIX` pathnames. Detranslate `getsockname`, `getpeername`, `accept`, `recvfrom`, and `recvmsg` (Decision 6).
3. Abstract addresses are not filesystem paths. Do not rewrite a leading-NUL name as a guest path (lesson [unix-sockets-and-scm-rights.md](../learn/unix-sockets-and-scm-rights.md)).
4. `/proc/<tid>/fd` stays the source of truth. `SCM_RIGHTS` is why a syscall-only fd table is the wrong default (Decision 4).
5. `selftest` must cover `SCM_RIGHTS` then a relative open (Decision 4). Phase 2 exit item 5 names `SCM_RIGHTS`.
6. If an OEM policy denies the child’s `/proc/<tid>/fd`, fall back as ADR 013 D3 A already does, and fail the `SCM_RIGHTS` selftest rather than guessing (Decision 4).
7. `pidfd_getfd` stays `-ENOSYS` (Decision 4).
8. `openat2` with `RESOLVE_IN_ROOT` or `RESOLVE_BENEATH` must not be flattened carelessly. If emulation is incomplete, return `ENOSYS` and let libc use `openat` (Section 5.5).
9. Scratch stays remote `mmap` rewrite. Do not write rewritten socket addresses below `sp` (Decision 2).
10. Cancel with `NT_ARM_SYSTEM_CALL` `-1` and always set `x0`. To change `accept` into `accept4`, write `NT_ARM_SYSTEM_CALL` with the new number (Decision 3).
11. Per-TID scratch slots, `waitpid(-1, __WALL)`, clone follow, and signal forwarding stay as ADR 015 locked them.
12. Path rewrite still uses the stopped TID’s cwd and fds.
13. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace.
14. The native backend is a compatibility shim. Do not describe Graft as a security sandbox.
15. `--backend native` stays rejected until `cli-backend-select`.
16. `ptrace-private-net` and `ptrace-sysv-shm` start after Phase 2 exit and `cli-backend-select`. They are out of this spec.
17. Seccomp acceleration stays off until native exit tests pass.
18. Repair Decision 6 stubs only on `SIGSYS`, except a later locked `accept` rewrite. An allowed call keeps the kernel result, except the fake-root intercepts ADR 014 already locked.
19. Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, fake root, and threads stay.
20. `execveat` stays cancelled with `-ENOSYS`.
21. Until `ptrace-private-net`, containers share Android’s network. This slice does not rewrite `AF_INET` or `AF_INET6` addresses.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`. No field names a socket root or an abstract-namespace prefix.
3. `PtraceBackend::exec` follows every TID. Options include `TRACECLONE`, `TRACEFORK`, `TRACEVFORK`, and `TRACEEXEC`. Scratch has one slot per live TID.
4. `classify_entry` rewrites the VFS and fake-root path calls. Socket syscalls other than trapped `accept` pass through. `openat2` and `execveat` cancel with `-ENOSYS`.
5. `seccomp::repair(202)` returns `-ENOSYS`. Host tests `accept_is_enosys` and `trapped_accept_is_repaired_as_enosys` record that ADR 011 rule.
6. `RuntimePath::resolve`, `resolve_at`, and `to_guest` already turn a guest path into a host path and reverse-map a host path. `oci-core` stays free of ptrace.
7. `procfs::classify_fd_link` treats `socket:[…]` as `NoPath`. A directory fd still reverse-maps from its host path.
8. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host. `device_threads` is the latest of those tests.
9. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required. This assignment reports that `device_threads` passed after PR 196.

## Locked prior decisions

Do not reopen these:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- `execveat` stays cancelled with `-ENOSYS`.
- Repair unnamed traps only on `SIGSYS`.
- Sidecar v1 bytes stay as ADR 002 locked them.
- Hard-link backing files stay `.graft-hl.` names.
- Path-slice, `SIGSYS` repair, loader exec, VFS, fake root, and threads stay.
- Guest pids stay the real kernel ids. This feature does not add a pid namespace.
- Procfs stays the source of truth for dirfd lookup. ADR 013 D3 A fallback stays.
- `pidfd_getfd` stays `-ENOSYS`.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

No change unless a later locked choice names a new helper. Path resolution and reverse-map already exist. Task #106 is a no-op in that case.

### `runtime-api`

No change. Task #107 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Threads slice plus this socket slice. |
| `syscalls` | module | tracer | Classify pathname `AF_UNIX` calls. Decode `sockaddr_un`. Abstract and unnamed addresses stay untranslated. Path rewrite still uses the stopped TID’s cwd. |
| `seccomp` | module | `SIGSYS` | Trapped `accept` follows the locked D2 choice. Other named repairs stay. |
| `tracer` | module | `exec` | Read guest `sockaddr` and `msghdr`, write rewritten addresses into that TID’s scratch slot, detranslate returned addresses, and keep `SCM_RIGHTS` on the kernel path. |
| `scratch` | module | tracer | Existing per-TID slots. A rewritten `sockaddr_un` and a rewritten host path must fit. Grow the mapping when they do not, as ADR 012 and ADR 015 already do. |
| `procfs` | module | dirfd lookup | Unchanged source of truth after `SCM_RIGHTS`. |
| `sys` | module | registers, memory, syscall number | `NT_ARM_SYSTEM_CALL` when D2 rewrites `accept` to `accept4`. |

`unsafe` remains denied outside `sys/`. `elf.rs` stays free of ptrace.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_unix_sockets.rs` when the locked D7 choice names that file. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `backend-ptrace`, with scripted or pure helpers:

- An absolute pathname `AF_UNIX` address translates to the host path under the rootfs or a bind.
- A relative pathname `AF_UNIX` address resolves against the stopped process guest cwd.
- An abstract address (leading NUL) is left unchanged.
- An unnamed address (`addrlen` 2) is left unchanged.
- An `AF_INET` address is left unchanged.
- A returned pathname that reverse-maps becomes the guest path. A reverse-map miss follows the locked D5 choice.
- A translated host path that does not fit `sun_path` follows the locked D4 choice.
- `openat2` follows the locked D3 choice. Until that choice is locked, tests keep today’s `-ENOSYS` cancel.
- `execveat` is still cancelled with `-ENOSYS`.
- Trapped `accept` follows the locked D2 choice. Until that choice is locked, tests keep today’s `-ENOSYS` repair.
- A trapped `rseq` is still repaired.
- Fake-root `getuid` still returns 0 when `fake_root` is true.
- `/proc/self/exe` still returns the remembered guest path of the stopped process.
- A syscall exit of `-ERESTARTSYS` leaves registers unchanged.

On aarch64 hosts only, a real `exec` of a small guest:

- The path-slice containment check still holds.
- A guest can bind a pathname socket under `/tmp`, connect to it, and read a guest `getsockname` (D1 and D5).
- A trapped `accept` no longer returns `-ENOSYS` if D2 A or D2 C is locked.
- A child can pass a directory fd with `SCM_RIGHTS`; the parent `openat`s a file relative to that received fd.
- An abstract socket still connects.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_unix_sockets.rs`. One test named `device_unix_sockets`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`. The locked D7 choice sets how far the guest goes.

```bash
cargo test -p graft --test device_unix_sockets -- --ignored --nocapture
```

Steps inside the test (D7 A recommended):

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname`, `/tmp`, and the checked-in freestanding static guest. Bind host `/proc` at guest `/proc`. Set `fake_root: true`. Do not use `proot` or `--backend native`.
3. Call `PtraceBackend::exec`. The guest binds `/tmp/graft.sock`, listens, and a forked child connects. The socket node exists under the rootfs `/tmp`, not as a host path outside the guest tree.
4. `getsockname` of the listening fd returns a guest path. The guest must not observe the host rootfs prefix.
5. The parent `accept`s or `accept4`s according to the locked D2 choice and exchanges one payload byte.
6. The child opens `/etc` and sends that directory fd with `SCM_RIGHTS`. The parent receives the fd, `openat`s `hostname` relative to it, and reads the file. The parent never called `open` on that directory.
7. The guest connects an abstract `AF_UNIX` socket and exchanges one payload byte.
8. `openat2` of `/etc/hostname` follows the locked D3 choice. Until that choice is locked, the guest observes `-ENOSYS`.
9. A second `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs. Binding `/system/bin/graft.sock` must also fail when that guest path does not exist in the rootfs.
10. Print `device.page_size`. Assert the results. Print enough to save.

The test needs neither network access nor a pulled image. Keep `device_path_slice`, `device_sigsys`, `device_loader_exec`, `device_vfs`, `device_fake_root`, and `device_threads` as regressions.

## Acceptance criteria

Host tests must cover at least the following. Items that name a D-number follow the user’s locked choice.

1. **Pathname translate:** `bind`, `connect`, `sendto`, and `sendmsg` rewrite a pathname `AF_UNIX` address to the host path. The socket node is created under the rootfs or a bind.
2. **Pathname detranslate:** `getsockname`, `getpeername`, `accept4`, `recvfrom`, and `recvmsg` rewrite a returned pathname address to the guest path. `accept` does the same after the locked D2 repair.
3. **Abstract and unnamed:** a leading-NUL address and an `addrlen` 2 address are not rewritten.
4. **Other families:** an `AF_INET` or `AF_INET6` address is not rewritten.
5. **Relative pathname:** a relative `sun_path` resolves against the stopped process guest cwd.
6. **`SCM_RIGHTS`:** after `recvmsg`, `/proc/<tid>/fd/<n>` of the received directory fd reverse-maps, and a relative `openat` on that fd succeeds.
7. **`accept`:** trapped `accept` follows D2. Returning `-ENOSYS` is no longer the rule if D2 A or D2 C is locked. The existing host test that expects `-ENOSYS` is updated to match.
8. **`openat2`:** follows D3. Incomplete emulation returns `-ENOSYS`.
9. **`sun_path` length:** a translated host path that does not fit follows D4.
10. **Reverse-map miss:** a returned pathname that does not reverse-map follows D5.
11. **Call set extras:** `sendmmsg` and `recvmmsg` follow D1.
12. **Containment:** a missing guest `/system/bin/sh` does not open. A bind of a missing guest socket path does not create a host node outside the guest tree.
13. **Prior slices:** dirfd rewrite, `getcwd`, hard links, fake root, threads, `/proc/self/exe`, loader rewrite, and trapped-call repair still hold.
14. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
15. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
16. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_unix_sockets -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. `ptrace-sigsys` repairs Android traps. `ptrace-loader-exec` starts a dynamic guest. `ptrace-vfs` added dirfd resolution, guest cwd, and hard links. `ptrace-fake-root` added virtual credentials. `ptrace-threads` follows every TID. This feature is Phase 2 milestone 8. `cli-backend-select` lets `graft run --backend native` call this `exec`. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

Alpine `sh` and Debian `python3` are later gates. They need this slice. D7 A stops this device test at the freestanding guest.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #106 | **No-op** unless a locked choice names a new `oci-core` helper. Path policy and reverse-map already exist. |
| `runtime` | #107 | **No-op.** `RuntimeSpec` needs no new field. |
| `backend` | #108 | **Implement** pathname `AF_UNIX` rewrite, `accept` repair, `SCM_RIGHTS` dirfd follow-up, and the locked `openat2` choice in `backend-ptrace`. |
| `cli` | #109 | **Add** `device_unix_sockets`. Leave `--backend native` rejected. |
| `verify` | #110 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #111 | **Update** README and `docs/learn/ptrace-unix-sockets.md`, refresh stale status lines in existing lessons, and write `docs/decisions/016-ptrace-unix-sockets.md` from the locked choices. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-unix-sockets.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [unix-sockets-and-scm-rights.md](../learn/unix-sockets-and-scm-rights.md) stays the concept note. The new lesson shows how Graft’s tracer rewrites pathname sockets and why procfs stays authoritative after `SCM_RIGHTS`.
- [fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md) is the prerequisite for received fds.
- [ptrace-vfs.md](../learn/ptrace-vfs.md) is the prerequisite for reverse-map and relative `openat`.
- [ptrace-sigsys.md](../learn/ptrace-sigsys.md) is the prerequisite for trapped `accept`.
- [ptrace-threads.md](../learn/ptrace-threads.md) is the prerequisite for a forked child that connects and passes an fd.

Concepts the lesson should cover:

- Why a pathname Unix socket is a filesystem path, and why `bind` must create that node inside the guest tree.
- Why an abstract address is not a guest path.
- Why `getsockname` must not show the host rootfs prefix.
- Why Android traps `accept` and why `accept4` is the repair.
- Why `SCM_RIGHTS` installs an fd with no `open` in the receiver.
- Why `/proc/<tid>/fd` stays the source of truth after that receive.
- Why a translated host path can exceed the 108-byte `sun_path`.
- Why incomplete `openat2` emulation returns `-ENOSYS`.
- Why `AF_INET` stays unchanged until `ptrace-private-net`.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the bind, `getsockname`, `SCM_RIGHTS`, abstract-socket, and containment checks.

The `docs` task also:

- Writes `docs/decisions/016-ptrace-unix-sockets.md` from the locked choices.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` status row.
- Updates stale status lines in `docs/learn/unix-sockets-and-scm-rights.md`, `docs/learn/fd-and-cwd-tracking.md`, `docs/learn/ptrace-vfs.md`, `docs/learn/ptrace-sigsys.md`, `docs/learn/graft-cli-and-runtime-backend.md`, and `docs/learn/README.md`. The concept lesson still says `backend-ptrace` syscall code is a stub; that line is stale.

## Touchpoints

- Likely edits: `crates/backend-ptrace/src/tracer.rs`, `src/syscalls.rs`, `src/seccomp.rs`, `src/scratch.rs`, a sockaddr helper, host tests, and new `crates/cli/tests/device_unix_sockets.rs` plus a guest fixture.
- Docs edits: `README.md`, `docs/decisions/016-ptrace-unix-sockets.md`, new `docs/learn/ptrace-unix-sockets.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: sockaddr classify, abstract-address pass-through, and reverse-map run on any host. Real socket `exec` runs on aarch64. Phone `accept` repair and `SCM_RIGHTS` procfs reads are observed on a device.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- Pathname `AF_UNIX` calls still pass through.
- Returned socket pathnames still show host paths.
- Trapped `accept` still returns `-ENOSYS`.
- `openat2` is still cancelled with `-ENOSYS`.
- Path slice, `SIGSYS` repair, loader exec, VFS, fake root, and threads **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real socket `exec` needs an aarch64 host or the phone.
- The probe did not measure pathname sockets, `accept4`, `sun_path` overflow, or `SCM_RIGHTS`. The device test is the first record of those on the phone.
- A Termux rootfs path plus a guest `/tmp` name often exceeds 108 bytes. Without the locked D4 alias, `bind` fails with `ENAMETOOLONG` or the kernel truncates.
- An untranslated `bind` creates a socket node on the host filesystem. That is a containment leak for this compatibility shim.
- `sendmsg` and `recvmsg` carry both a destination address and ancillary data. Rewriting the address must leave `SCM_RIGHTS` fds intact.
- `msg_namelen` is in-out. Detranslation must write the guest length back.
- `SCM_RIGHTS` can install more than one fd. The next relative open on any received directory fd must reverse-map.
- If `/proc/<tid>/fd` of a received fd cannot be read, ADR 013 D3 A falls back to the side table. A received fd never entered that table through `open`, so the relative open returns `ENOENT` rather than a guessed host path. The device test fails instead of guessing, as Decision 4 requires.
- `socket:[…]` procfs links have no path. A relative `openat` on a socket fd stays `ENOTDIR`.
- Alpine `sh` may still fail after this slice if a later gate needs a call this spec leaves out.
- A later guest `execve` that returns `EACCES` on the recorded phone still cannot start a second program, as ADR 012 records. The threads slice added a userspace start for a later static `execve` that returns `EACCES`.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Abstract sockets stay in the host abstract namespace. Two guests on one phone can collide until a later isolation feature. This spec does not invent a Graft abstract prefix.

## Out of scope

- `--backend native` (`cli-backend-select`)
- Private networking and System V shared memory (`ptrace-private-net`, `ptrace-sysv-shm`)
- Rewriting `AF_INET` or `AF_INET6` addresses
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- Pid namespaces or virtual guest pids
- Changing sidecar v1 bytes
- Restitching extract-time hard-link copies into shared inodes
- `SO_PEERCRED` or `SCM_CREDENTIALS` rewrite, unless a named test fails
- xattr path translation
- Marking `ptrace-unix-sockets` implemented or ✅ in the backlog during spec

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec`. A running guest issues a socket syscall that carries an `AF_UNIX` address, `accept`, `accept4`, `recvmsg` with `SCM_RIGHTS`, or `openat2`. |
| Inputs | `RuntimeSpec` fields. `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of sockaddr classify, abstract pass-through, and reverse-map run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.

### Spec checks before tracing

Unchanged from threads. Missing rootfs, empty argv, non-absolute cwd, a missing bind host, an unclassifiable entrypoint, or an unreadable present `meta_db` when `fake_root` is true still make `exec` return an error and start no guest.

### Process start and prior slices

Fork, handshake, scratch inject, path rewrite, tracked cwd, hard links, `SIGSYS` repair, fake root, shebang, `PT_INTERP` rewrite, `/proc/self/exe`, multi-TID wait, and signal forwarding stay.

### sockaddr_un decode

aarch64 numbers: `socket` 198, `socketpair` 199, `bind` 200, `listen` 201, `accept` 202, `connect` 203, `getsockname` 204, `getpeername` 205, `sendto` 206, `recvfrom` 207, `sendmsg` 211, `recvmsg` 212, `accept4` 242, `recvmmsg` 243, `sendmmsg` 269, `openat2` 437.

`sockaddr_un` is `sun_family` (2 bytes) then `sun_path` (108 bytes). A pathname address has a non-NUL first `sun_path` byte. The path is the bytes up to the first NUL, or 108 bytes if there is no NUL. An abstract address has `sun_path[0] == 0`. An unnamed address has `addrlen == 2`.

Read `addrlen` from the guest. A negative `addrlen`, an `addrlen` larger than 128, or a fault reading the address is `EFAULT` or `EINVAL` as the kernel would report for that call. If `sa_family` is not `AF_UNIX` (1), leave the address unchanged.

A relative pathname resolves against the stopped process guest cwd with the same resolver `openat` uses. `bind` does not follow the last symlink. `connect`, `sendto`, and `sendmsg` follow the last symlink, matching a lookup. The translated host path is written into the stopped TID’s scratch slot, and the syscall’s address pointer is updated to that slot. `addrlen` becomes `2 + host_path_len + 1`.

### Translate in

On entry of `bind`, `connect`, `sendto`, and `sendmsg`, if the address is a pathname `AF_UNIX` address, rewrite it. `sendto` and `sendmsg` with a null address pointer pass through. `sendmsg` also follows D1 when the locked choice includes `sendmmsg`.

`listen`, `shutdown`, `setsockopt`, `socket`, and `socketpair` pass through.

A `bind` of a guest path that does not exist as a parent directory returns the resolver errno. A `bind` must not create a node outside the rootfs and binds.

### Detranslate out

On successful exit of `getsockname`, `getpeername`, `accept`, `accept4`, `recvfrom`, and `recvmsg`, if the kernel wrote a pathname `AF_UNIX` address, reverse-map the host path and write the guest path back. Update the guest `addrlen`. A reverse-map miss follows D5. An abstract or unnamed result stays unchanged.

`recvmsg` with `MSG_CMSG_CLOEXEC` keeps that flag. The kernel already applies it to received fds.

### accept

The recorded phone traps `accept`. ADR 011 currently returns `-ENOSYS`. This slice replaces that repair with the locked D2 choice. An allowed `accept` on a later device still detranslates the peer address. `accept4` keeps the kernel result after detranslation. `accept4` flags pass through.

Changing `accept` into `accept4` writes `NT_ARM_SYSTEM_CALL` with 242 and sets the flags argument to 0 unless the guest already called `accept4`. Do not poke `x8` alone.

### SCM_RIGHTS

`sendmsg` and `recvmsg` run on the kernel after any pathname rewrite. The tracer does not copy fds itself. After a successful `recvmsg` that installed fds, the next dirfd lookup of those fds reads `/proc/<tid>/fd/<n>` and reverse-maps as ADR 013 already does. A received directory fd must support a relative `openat`.

`pidfd_getfd` stays `-ENOSYS`.

### openat2

`openat2` follows the locked D3 choice. `open_how` is read from guest memory. A fault is `EFAULT`. `RESOLVE_IN_ROOT` and `RESOLVE_BENEATH` must not be flattened into a plain `openat` if that changes lookup rules. Incomplete emulation returns `-ENOSYS`.

### Exit status of `exec`

Unchanged from threads: return when the original guest process exits or is killed, then kill and reap remaining traced descendants.

| Outcome | Result |
|---------|--------|
| Waited guest exited | `Ok(status)` with the guest's exit code, or `128 + signal` if it was killed. Remaining traced descendants are then killed and reaped. |
| Spec or host error | `Err(...)` |
| Tracer failure, failed scratch `mmap`, lost TID, unreadable `SIGSYS` siginfo, unreadable required sidecar | `Err(...)`, traced tree killed and reaped |

`graft run` is unchanged, so CLI exit 125 rules do not apply to this slice yet.

## Open decisions

The user needs to choose these. Recommended options are marked. This spec does not lock them.

- **D1. Which socket calls this slice rewrites, besides the Decision 6 names.**
  - **A (recommended).** Rewrite the Decision 6 names, and also `accept4`. Leave `sendmmsg` and `recvmmsg` on the kernel path unless a named guest test fails. Plan Decision 6 does not list those two. A later leak can add them.
  - **B.** Rewrite only `bind`, `connect`, `getsockname`, and `accept` / `accept4`. Leave `sendto`, `sendmsg`, `getpeername`, `recvfrom`, and `recvmsg` addresses untranslated.
  - **C.** Also translate and detranslate `sendmmsg` and `recvmmsg`, matching a fuller proot set.
- **D2. How trapped `accept` is repaired.**
  - **A (recommended).** At the `accept` entry stop, rewrite the call to `accept4` with flags 0 by writing `NT_ARM_SYSTEM_CALL`, then detranslate the peer address on exit. ADR 011 left this here. glibc calls `accept`. Returning `-ENOSYS` would break a glibc server of any socket family.
  - **B.** Keep ADR 011: trapped `accept` returns `-ENOSYS`. Only `accept4` detranslates. A static guest that calls `accept4` works; glibc `accept` fails.
  - **C.** Let `accept` trap, then on `SIGSYS` inject `accept4` and write the result. Same guest-visible result as A, with a later repair path.
- **D3. Whether this slice emulates `openat2`.**
  - **A (recommended).** Keep cancelling `openat2` with `-ENOSYS`. The backlog says emulate only if a guest needs it. No named guest in this slice needs `RESOLVE_IN_ROOT`. Incomplete emulation already returns `ENOSYS` so libc uses `openat`.
  - **B.** If `resolve` is 0, translate the path and re-issue as `openat` with the `openat` flags. If any `resolve` bit is set, return `-ENOSYS`.
  - **C.** Emulate `RESOLVE_IN_ROOT` and `RESOLVE_BENEATH` in the resolver, and return `-ENOSYS` for any other `resolve` bit.
- **D4. What happens when the translated host path does not fit `sun_path` (108 bytes).**
  - **A (recommended).** Bind or connect through a short alias path that fits `sun_path`, remember the guest path, and detranslate the alias back to that guest path. Termux store paths plus a guest socket name often exceed 108 bytes. Returning `ENAMETOOLONG` would make ordinary `/tmp` sockets fail on a phone.
  - **B.** Return `-ENAMETOOLONG` when the host path does not fit. No alias table.
  - **C.** Truncate the host path to 107 bytes. Two long paths could then collide, and detranslation would be ambiguous.
- **D5. What a returned pathname does when reverse-map misses.**
  - **A (recommended).** Replace the address with an unnamed `AF_UNIX` address (`addrlen` 2) so the guest does not observe a host path. ADR 013 D5 A already refuses to show a host path on a dirfd miss.
  - **B.** Leave the host path in the guest buffer.
  - **C.** Fail the syscall with `-ENOENT` after the kernel succeeded.
- **D6. `SO_PEERCRED` and `SCM_CREDENTIALS` while `fake_root` is set.**
  - **A (recommended).** Leave the kernel credentials. Plan Decision 6 does not name these calls. Patch them only if a named guest test fails. Fake root stays presentation of getters, setters, and `stat`.
  - **B.** Rewrite peer uid and gid to the virtual ids when `fake_root` is true.
  - **C.** Rewrite peer uid and gid to 0 whenever `fake_root` is true, ignoring a later virtual drop.
- **D7. How far the device test goes.**
  - **A (recommended).** Freestanding static guest: pathname `bind` plus `connect` under guest `/tmp`, guest `getsockname`, `accept` or `accept4` payload, `SCM_RIGHTS` then relative `openat`, one abstract-socket exchange, `openat2` according to D3, and containment of a missing `/system/bin/sh` plus a bind of a missing guest socket path.
  - **B.** Pathname `bind` and `connect` only. No `SCM_RIGHTS` and no `accept` check on the phone.
  - **C.** Also run a pulled Alpine or Python guest that opens a Unix socket.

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

- Translate pathname `AF_UNIX` addresses into the guest tree, detranslate returned names, pass abstract sockets through, and keep `SCM_RIGHTS` on procfs dirfd lookup.
- Trapped `accept` is no longer left as `-ENOSYS` unless the user picks D2 B. `openat2` stays `-ENOSYS` if the user picks D3 A.
- `oci-core` and `runtime-api` stay unchanged unless a locked choice names a helper. `--backend native` stays rejected.
- D1–D7 are open, each with a recommended option. Implementation waits for the user to lock them.
- The docs task writes `docs/learn/ptrace-unix-sockets.md`. Phone proof is ignored `device_unix_sockets`. `ptrace-private-net` and `ptrace-sysv-shm` stay out of this spec.
