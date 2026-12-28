# Handoff: Static absolute-path translation and per-TID scratch slots

**Status:** done  
**Created:** 2026-12-28  
**Design agent:** spec complete  
**Developer agent:** implementation complete

The parent issue currently points Spec at `README.md`. The `ptrace-path-slice` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Static absolute-path translation and per-TID scratch slots, no threads". The implementable contract is this handoff, plus the design sources named below. `PtraceBackend::exec` is still a stub. `scratch`, `tracer`, `syscalls`, `seccomp`, and `elf` are empty modules. `vfs_policy` implements extract-time containment only. `--backend native` is rejected.

The user accepted option A for open decisions 1–6 on 2026-12-28. Those choices are locked below. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-path-slice` |
| Parent issue | #56 — https://github.com/SpektrNO/graft/issues/56 |
| Open tasks | `spec` (#57), `oci` (#58), `runtime` (#59), `backend` (#60), `cli` (#61), `verify` (#62), `docs` (#63) could not be closed from this run (`Resource not accessible by integration`) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Spec task #57 could not be labeled or marked done from this run (`Resource not accessible by integration`). Mark #57 done when a writer token is available. The parent issue #56 stays open until the implementation lands.

## Intent

After this feature, `PtraceBackend::exec` can run one statically linked aarch64 guest against a prepared rootfs, translate that guest's absolute and `AT_FDCWD` paths through scratch slots, and keep a missing guest path from opening the host file of the same name.

## Goal

Prove rootfs translation and scratch memory on a phone before the `SIGSYS` table, the dynamic loader rewrite, and the full VFS. The slice traces one guest thread, rewrites `openat` and `newfstatat` (and `chdir` so the tracked cwd stays guest-visible), and records the host path in a per-TID slot inside a remote anonymous mapping.

## Scope

In scope for this feature:

- A host-testable runtime resolver in `oci-core` that canonicalizes a guest path, follows or refuses the last symlink, and applies longest-prefix binds.
- The first working `PtraceBackend::exec` for a static aarch64 guest.
- Remote `mmap` injection and one scratch slot for the single live TID.
- Path rewrite for `openat` and `newfstatat`, tracked guest cwd, and translated `chdir`.
- Syscall cancel with `NT_ARM_SYSTEM_CALL`, including swallowing a `SIGSYS` caused by a `-1` cancel.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-path-slice`, `ptrace-device-probe`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decisions 2–4 and 6, Sections 3, 5.1, 5.2, 5.3, and 5.6, Phase 2 milestone 2, and Open decision 4
- [docs/decisions/005-cli-run.md](../decisions/005-cli-run.md) and [docs/decisions/009-ptrace-device-probe.md](../decisions/009-ptrace-device-probe.md)
- [docs/learn/scratch-memory.md](../learn/scratch-memory.md), [docs/learn/virtual-filesystem-and-path-resolution.md](../learn/virtual-filesystem-and-path-resolution.md), [docs/learn/fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md), [docs/learn/ptrace-device-probe.md](../learn/ptrace-device-probe.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below, and the user's report that `device_run` passed

## Gates and the recorded phone probe

The user reported a passing Phase 1 device run:

```bash
cargo test -p graft --test device_run -- --ignored --nocapture
```

The user also recorded this `graft selftest --probe` result. Every required check passed.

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

Facts this slice uses from that record:

- The phone is aarch64 Android 17, 4 KB pages, seccomp filter mode.
- A trapped call is observed as entry stop, exit stop, then `SIGSYS`.
- A `-1` cancel raises `SIGSYS` on this phone, so every cancel in this feature swallows that signal and writes the intended `x0` again.
- `openat`, `newfstatat`, and `chdir` are not on the trapped list. They can run after a path rewrite.
- `openat2` is allowed and returns `EINVAL` for the probe's arguments. This slice still cancels `openat2` with `-ENOSYS` so a guest cannot open an untranslated path. Emulation stays with `ptrace-unix-sockets`.
- Remote `mmap` injection was not part of the probe. This feature is the first time Graft injects it.

`ops-device-matrix` still collects a 4 KB and a 16 KB device. This recorded phone is 4 KB.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 2 is one statically linked aarch64 binary, `openat` / `newfstatat` of absolute paths, `AT_FDCWD` relative paths against a tracked cwd, and no threads (Section 7).
2. Scratch is one anonymous mapping per address space, with a private slot per live TID. Rewritten paths are never written below `sp` (Decision 2).
3. Slot size is 8 KiB. The mapping is `PROT_READ|PROT_WRITE`, `MAP_PRIVATE|MAP_ANONYMOUS`, fd `-1`, offset 0. `execve` replaces the address space, so the mapping is allocated again after a successful exec (Decision 2).
4. Cancel writes `-1` through `NT_ARM_SYSTEM_CALL` and always writes the intended result to `x0`. A `SIGSYS` caused by the cancel is swallowed (Decision 3). The recorded phone raises that signal.
5. Runtime `vfs_policy` canonicalizes in guest space: `.`, `..`, and each symlink, with an `ELOOP` cap. Absolute symlink targets restart at guest `/`. Binds match by longest guest prefix. `..` must not climb above a bind root or guest `/` (Section 5.2).
6. Follow the last symlink for `openat` without `O_NOFOLLOW` and for `newfstatat` without `AT_SYMLINK_NOFOLLOW`. Do not follow it when those flags are set (Section 5.2).
7. Phase 2 exit item 2: a static aarch64 binary opens a file inside the rootfs and cannot open `/system/bin/sh` by an absolute guest path that does not exist in the rootfs (Section 5.6).
8. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace (Decision 5, Section 3).
9. The native backend is a compatibility shim. Graft is one binary. Do not describe Graft as a security sandbox (Section 1).
10. Hard-link emulation is required of the native backend, and the plan left the on-disk details to the `ptrace-vfs` and `ptrace-path-slice` specs (Open decision 4). Decision 2 locks deferral of those details to `ptrace-vfs`.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`.
3. Container preparation already fills default device binds, `/proc`, `/sys` when present, stdio pts binds, and user `-v` binds.
4. `backend-ptrace` already has `sys/` (fork, handshake, regsets, `NT_ARM_SYSTEM_CALL`, `GET_SYSCALL_INFO`, wait, kill), `mem.rs`, and `procfs.rs` from the device probe.
5. `PtraceBackend::exec` returns `backend-ptrace is a scaffold stub`.
6. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host.
7. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked decisions

The user accepted D1–D6 as option A on 2026-12-28. Implement them as written. P2, P6, P9, P11–P15 remain as specified with the original proposal.

- **D1. Invocation (was open decision 1, option A).** `PtraceBackend::exec` implements this slice. `graft run --backend native` stays rejected until `cli-backend-select`. The device test calls the backend with a constructed `RuntimeSpec`.
- **D2. Hard-link emulation (was open decision 2, option A).** Hard-link emulation stays with `ptrace-vfs`. This slice does not invent an on-disk link format.
- **D3. `chdir` (was open decision 3, option A).** Translate `chdir` and, on success, update the tracked guest cwd. Defer `getcwd` and `fchdir` to `ptrace-vfs`. The guest starts at `RuntimeSpec.cwd`, which must be an absolute guest path. The child `chdir`s to the translated host cwd before the first guest `execve`.
- **D4. Guest `SIGSYS` (was open decision 4, option A).** This slice swallows only a `SIGSYS` caused by its own `-1` cancel. A guest `SIGSYS` from a trapped syscall is left for `ptrace-sigsys`. The device-test guest uses only syscalls this phone allows, plus `openat` and `newfstatat`.
- **D5. Scratch injection (was open decision 5, option A).** At the first syscall stop after a successful exec, rewrite that syscall into `mmap` (222), run it, record the address, restore the original registers and `syscallno`, and replay the original syscall. Do not point `pc` at a separate `svc`. Stack scratch is not used unless injection fails on a later device.
- **D6. Non-`AT_FDCWD` relative paths (was open decision 6, option A).** `openat` or `newfstatat` with a dirfd other than `AT_FDCWD` and a relative path is cancelled with `-ENOSYS`. Absolute paths ignore dirfd, matching the kernel.

- **P2. Guests.** The initial image must be a statically linked aarch64 ELF (`ET_EXEC` or static `ET_DYN` with no `PT_INTERP`). A shebang, a dynamic interpreter, or a non-aarch64 file makes `exec` return an error before the guest runs. Shebang and `PT_INTERP` stay with `ptrace-loader-exec`.
- **P3. Syscalls rewritten.** `openat` and `newfstatat` for absolute paths and for `AT_FDCWD`. Other path-taking calls stay for later features. `chdir` is covered by D3.
- **P6. Resolver.** Runtime resolution lives in `oci-core` and follows Section 5.2, including symlink walk, `ELOOP` after 40 follows, and longest-prefix binds from `RuntimeSpec.binds`. Missing final components are allowed when the syscall may create or when the kernel itself should report `ENOENT`; the resolver returns the host path the kernel should see, or a guest errno.
- **P9. One address space.** One TID. `PTRACE_O_TRACEEXEC` is set so a successful exec is visible. `TRACECLONE`, `TRACEFORK`, and `TRACEVFORK` stay off. An unexpected extra process or thread ends `exec` with an error and kills the children.
- **P11. Identity and metadata.** `fake_root` and `meta_db` have no effect in this slice. Stat results are the kernel's results for the translated host path.
- **P12. `openat2`.** Cancel with `-ENOSYS`. Do not flatten it to `openat` in this slice.
- **P13. Crate graph.** `backend-ptrace` depends on `oci-core` for the resolver. `runtime-api` types stay unchanged, so task #59 is a no-op.
- **P14. CLI.** No user-visible command change. Task #61 adds the ignored device test and leaves `--backend native` rejected.
- **P15. Completion.** `verify` passes on host tests and the aarch64 type-check. The phone run of the device test is recorded as remaining manual work unless it has already been run.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec` whose entrypoint is a static aarch64 guest. |
| Inputs | `rootfs`, `entrypoint_argv`, `env`, `cwd`, and `binds`. No `proot`. `graft run` does not select this backend yet (D1, P14). |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual (P15). |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of the resolver, path-string reads, scratch layout, and scripted syscall handling run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.

### Spec checks before tracing

`exec` returns an error, and starts no guest, when:

- `rootfs` is not a real directory
- `entrypoint_argv` is empty
- `cwd` is empty or not absolute
- a bind host path is missing
- the resolved guest program is missing, not a regular file, or not a static aarch64 ELF (P2)

The guest program is `entrypoint_argv[0]`, resolved as an absolute guest path (a relative argv0 is resolved against `cwd`). The host path of that file is what the child will `execve`.

### Process start

1. Translate `cwd` and the guest program with the runtime resolver.
2. Fork. The child calls `PTRACE_TRACEME`, raises `SIGSTOP`, then waits to be resumed. Reuse the probe handshake where it still applies: `PR_SET_PDEATHSIG`, `SIGSYS` reset, `setsid`.
3. Parent sets `PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL | PTRACE_O_TRACEEXEC`.
4. Child `chdir`s to the translated host cwd, builds argv and env from the spec, and `execve`s the translated host program. `LD_PRELOAD`, `LD_LIBRARY_PATH`, and Termux hook libraries are not added; the spec env is the guest env.
5. On `PTRACE_EVENT_EXEC`, drop any scratch mapping from the pre-exec image. The first syscall stop of the new address space injects scratch (D5), then the original syscall is handled.
6. Resume with `PTRACE_SYSCALL` until the guest exits.

The parent waits with `waitpid(..., __WALL)`. Syscall stops use `TRACESYSGOOD`. Prefer `PTRACE_GET_SYSCALL_INFO` to tell entry from exit; fall back to the probe classifier when that request fails.

### Path string rules

At a rewritten syscall entry the tracer reads the guest path from tracee memory with `mem.rs`:

- The pointer is the path argument (`x1` for `openat` and `newfstatat`, `x0` for `chdir`).
- Read up to `PATH_MAX` (4096) bytes, stopping at the first NUL.
- A fault is cancelled with `-EFAULT`.
- No NUL in 4096 bytes is cancelled with `-ENAMETOOLONG`.
- An empty path is cancelled with `-ENOENT`.

The original guest bytes stay unchanged.

### Resolver contract

The resolver is a pure function of the rootfs, binds, tracked guest cwd, the guest path bytes, and a follow-last flag. It does not use ptrace.

Inputs:

- Absolute guest path, or relative path plus tracked guest cwd
- `FollowLast` true for `openat` without `O_NOFOLLOW`, `newfstatat` without `AT_SYMLINK_NOFOLLOW`, and `chdir`
- `FollowLast` false when those flags are set

Walk:

1. Start at guest `/` for an absolute path, otherwise at the tracked guest cwd.
2. Apply `.` and `..`. `..` at guest `/` stays at `/`. `..` must not climb above a bind's guest root: after each step, if the current guest path is inside a bind, `..` stops at that bind's guest path.
3. For each existing component that is a symlink, and for the last component when `FollowLast` is true, read the target from the host file that the current guest path maps to. An absolute target restarts at guest `/`. A relative target continues from the symlink's directory.
4. More than 40 follows returns `ELOOP`.
5. After the walk, map the canonical guest path: longest matching bind prefix wins; otherwise join `rootfs` with the guest path.

A canonical guest path that does not exist still maps to that host path, so the kernel can return `ENOENT`. The mapped host path must stay under `rootfs` or under the matched bind host. A result outside those trees is cancelled with `-ENOENT`.

`/system/bin/sh` as a guest path maps under the rootfs, not to the host `/system/bin/sh`, unless a bind says otherwise.

Extract-time helpers in `vfs_policy` stay as they are. Runtime resolution may live in the same module or a sibling module in `oci-core`. It must not follow an absolute symlink target as a host path.

### Syscall handling

Numbers on aarch64: `openat` 56, `newfstatat` 79, `chdir` 49, `mmap` 222, `openat2` 437, `execve` 221, `exit_group` 94.

**Entry, rewritten calls.** Read the path, resolve it, write the host path plus NUL into the TID's scratch slot, point the path register at the slot, and resume. Do not cancel.

**Entry, `openat2`.** Cancel with `-ENOSYS` (P12).

**Entry, other syscalls.** Leave them unchanged, including `read`, `write`, `exit_group`, and `mmap` the guest issues itself.

**Exit, rewritten calls.** Leave `x0` as the kernel wrote it, except for restart codes `-512` and below, which stay untouched (Decision 3). Then release the slot. A successful `chdir` updates the tracked guest cwd to the canonical guest path.

**Cancel path.** Write `-1` through `NT_ARM_SYSTEM_CALL`, write the errno to `x0`, resume. If the next stop after the exit is `SIGSYS` with `si_code == SYS_SECCOMP` and `si_syscall == -1`, swallow it and write the intended `x0` again (recorded phone: cancel `SIGSYS` was raised).

**Guest `SIGSYS`.** If a guest syscall is trapped, this slice does not repair it (D4). The device-test guest must not issue trapped calls.

### Scratch

- One mapping, one slot, 8192 bytes, for the single TID (Decision 2, P9).
- The host path written to the slot is at most `PATH_MAX` bytes plus NUL, which fits in 8 KiB.
- Injection uses the guest's own syscall stop: save registers, set `x8` and `NT_ARM_SYSTEM_CALL` to 222, `x0 = 0`, `x1 = 8192`, `x2 = PROT_READ|PROT_WRITE` (3), `x3 = MAP_PRIVATE|MAP_ANONYMOUS` (0x22), `x4 = -1`, `x5 = 0`, resume, read the mapping address from `x0` at exit, restore the saved registers, and replay the original syscall (D5).
- A failed `mmap` (negative `x0`) makes `exec` return an error and kill the guest.
- The slot is never the guest stack. `sp` is not changed.
- On aarch64 the tracer clears the top byte of guest addresses, as the probe does for bionic heap tags.

### Exit status of `exec`

| Outcome | Result |
|---------|--------|
| Guest exited | `Ok(status)` with the guest's exit code, or `128 + signal` if it was killed |
| Spec or host error | `Err(...)` |
| Tracer failure, failed scratch `mmap`, unexpected thread | `Err(...)`, guest killed and reaped |

`graft run` is unchanged, so CLI exit 125 rules do not apply to this slice yet.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `vfs_policy::resolve_runtime` | function | `backend-ptrace` | Guest path in, host path or errno out. No ptrace. |
| `RuntimePath` | struct | resolver | `rootfs`, bind list, tracked cwd. |
| `Follow` | enum | caller | `FollowLast` or `NoFollowLast`. |

`RuntimePath::resolve(path, follow)` returns `Ok(PathBuf)` or `Err(errno)` where errno is a positive Linux errno such as `ENOENT`, `ELOOP`, `ENAMETOOLONG`, or `EFAULT`.

Keep `normalize_relative` and the extract walk unchanged.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Runs the slice. |
| `scratch` | module | tracer | Mapping address, slot write. |
| `tracer` | module | `exec` | Stop loop, exec event, cancel. |
| `syscalls` | module | tracer | `openat`, `newfstatat`, `chdir`, `openat2`. |

`backend-ptrace` adds a dependency on `oci-core` (P13). `unsafe` remains denied outside `sys/`.

Add to `sys/` what this slice needs and the probe does not yet have: `PTRACE_O_TRACEEXEC`, reading `PTRACE_EVENT_EXEC`, writing a path into a remote slot, and the register rewrite used to inject `mmap`.

`elf` may gain a host-testable check that a file is a static aarch64 ELF with no `PT_INTERP`. That check stays free of ptrace.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_path_slice.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change (P13). |
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `oci-core`:

- Absolute and `AT_FDCWD`-style relative paths map under the rootfs.
- `.` and `..` normalize; `..` at `/` stays at `/`.
- A symlink with an absolute target is resolved from guest `/`, not from the host root.
- A symlink loop returns `ELOOP`.
- Longest bind prefix wins: `/dev/null` beats a shorter `/dev` bind.
- `FollowLast` false leaves a final symlink unfollowed.
- `/system/bin/sh` maps under the rootfs when that guest path is absent as a host path.
- A path that would escape the rootfs or bind host is rejected.

On every host, in `backend-ptrace`, with a scripted tracee:

- Path reads stop at NUL, and a missing NUL or a fault cancel with the errnos above.
- Scratch injection rewrites the first post-exec syscall into `mmap`, records a fake address, and replays the original call.
- `openat` of `/etc/hostname` points `x1` at the slot and leaves the guest string unchanged.
- `openat` of a missing guest path still rewrites under the rootfs; the scripted kernel result is left in `x0`.
- A non-`AT_FDCWD` relative `openat` is cancelled with `-ENOSYS`.
- `openat2` is cancelled with `-ENOSYS`.
- A `-1` cancel followed by `SIGSYS` restores the intended `x0`.
- A successful `chdir` updates the tracked cwd used by the next relative `openat`.
- `elf` rejects a file with `PT_INTERP` and accepts a static aarch64 header.

On aarch64 hosts only, a real `exec` of a small static guest in a temporary rootfs:

- The guest opens `/etc/hostname` and reads the rootfs contents.
- The guest cannot open `/system/bin/sh` unless that path exists in the rootfs.
- A relative open after `chdir` uses the new guest cwd.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

## Device test

File: `crates/cli/tests/device_path_slice.rs`. One test named `device_path_slice`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_path_slice -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` containing a known string, and a static aarch64 guest that this phone can run.
3. Call `PtraceBackend::exec` with that rootfs. Do not use `proot` or `--backend native`.
4. The guest opens `/etc/hostname`, writes the contents to stdout, `chdir`s to `/etc`, opens `hostname` relative to `AT_FDCWD`, and exits 0.
5. A second `exec` runs a guest that tries to open `/system/bin/sh` and must observe `ENOENT` when that path is absent from the rootfs.
6. Assert both results. Print enough to save.

The guest must not call the trapped syscalls listed in the recorded probe. The test needs neither network access nor a pulled image.

## Acceptance criteria

Host tests must cover at least the following.

1. **Resolver:** the `oci-core` cases listed under **Host tests**.
2. **ELF gate:** dynamic or non-aarch64 entrypoints make `exec` fail before tracing.
3. **Rewrite:** scripted `openat` and `newfstatat` replace the path pointer with the scratch slot.
4. **Containment:** a guest path absent from the rootfs does not become the host path of the same name.
5. **Cancel:** `openat2` and a non-`AT_FDCWD` relative path return `-ENOSYS`, and a cancel `SIGSYS` restores `x0`.
6. **Cwd:** `chdir` plus a relative `openat` uses the new guest cwd.
7. **Scratch:** injection records a mapping and does not change `sp`.
8. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
9. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
10. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_path_slice -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. This slice is Phase 2 milestone 2. `ptrace-sigsys` adds the repair table the recorded traps need before glibc or newer musl can start. `ptrace-loader-exec` adds shebang and `PT_INTERP`. `ptrace-vfs` adds dirfds, `getcwd`, and hard-link emulation. `cli-backend-select` lets `graft run --backend native` call this `exec`.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #58 | **Implement** runtime path resolution in `oci-core` with host tests. |
| `runtime` | #59 | **No-op.** `RuntimeSpec` already has the fields this slice reads (P13). |
| `backend` | #60 | **Implement** `exec`, scratch injection, the tracer loop, and the syscall handlers in `backend-ptrace`. |
| `cli` | #61 | **Add** `device_path_slice`. Leave `--backend native` rejected (P14). |
| `verify` | #62 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual (P15). |
| `docs` | #63 | **Update** README, add `docs/decisions/010-ptrace-path-slice.md` and `docs/learn/ptrace-path-slice.md`, refresh stale status lines in existing lessons. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-path-slice.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [scratch-memory.md](../learn/scratch-memory.md) stays the concept note on why rewritten paths need a slot. The new lesson shows how Graft injects the mapping and points a syscall at a slot.
- [virtual-filesystem-and-path-resolution.md](../learn/virtual-filesystem-and-path-resolution.md) stays the concept note on guest versus host paths. The new lesson walks the runtime resolver this feature adds.
- [fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md) stays the later dirfd lesson. The new lesson covers only `AT_FDCWD` and the tracked cwd.
- [ptrace-device-probe.md](../learn/ptrace-device-probe.md) is the prerequisite for the tracer wrappers this slice reuses.

Concepts the lesson should cover:

- Guest paths versus host paths, and why `/system/bin/sh` must not open the phone's shell.
- Canonicalization, symlink follow, `ELOOP`, and longest-prefix binds.
- Follow versus nofollow for `openat` and `newfstatat`.
- Why the rewritten string must live in the tracee, and why it must not sit below `sp`.
- Remote `mmap` injection by rewriting the current syscall and replaying the original.
- Reading a NUL-terminated path from another process.
- Cancelling `openat2` and a dirfd-relative open until later features exist.
- Why a `-1` cancel on this phone raises `SIGSYS`.
- Static ELF versus `PT_INTERP`, and why this milestone refuses a dynamic guest.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the containment check.

The `docs` task also:

- Adds `docs/decisions/010-ptrace-path-slice.md` with context, decision, alternatives considered, and consequences.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` and `oci-core` status rows.
- Updates stale status lines in `docs/learn/scratch-memory.md`, `docs/learn/virtual-filesystem-and-path-resolution.md`, `docs/learn/fd-and-cwd-tracking.md`, `docs/learn/execve-and-dynamic-loaders.md`, `docs/learn/aarch64-ptrace-tracer.md`, and `docs/learn/graft-cli-and-runtime-backend.md`.

## Touchpoints

- Likely edits: `crates/oci-core/src/vfs_policy.rs` and tests, `crates/oci-core/src/lib.rs`, `crates/backend-ptrace/Cargo.toml`, `Cargo.lock`, `crates/backend-ptrace/src/lib.rs`, `src/sys/`, `src/scratch.rs`, `src/tracer.rs`, `src/syscalls.rs`, `src/elf.rs`, and new `crates/cli/tests/device_path_slice.rs`.
- Docs edits: `README.md`, new `docs/decisions/010-ptrace-path-slice.md`, new `docs/learn/ptrace-path-slice.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: the resolver and scripted tracer run on any host. Real `exec` runs on aarch64. Android path translation is observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `PtraceBackend::exec` is a stub. `scratch`, `tracer`, `syscalls`, `seccomp`, and `elf` are empty.
- `vfs_policy` is extract-time only.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- Remote `mmap` injection is unproven on the recorded phone. If it fails, this slice cannot proceed on Decision 2's default, and the stack-scratch fallback would have to be specified.
- The x86_64 development machine type-checks aarch64 tracer code and runs the resolver and scripted tests. Real `exec` needs an aarch64 host or the phone.
- A static guest that still issues a trapped syscall such as `rseq` will die with `SIGSYS` until `ptrace-sigsys`.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Hard-link creation still fails with `EACCES` or `EPERM` until `ptrace-vfs`.
- Binding `/proc` means some guest `/proc` paths reach the host procfs. This slice does not hide those files.

## Out of scope

- The `SIGSYS` repair table (`ptrace-sigsys`)
- Shebang, `PT_INTERP`, and `/proc/self/exe` (`ptrace-loader-exec`)
- dirfd resolution, `getcwd`, `fchdir`, `dup3`, `close_range`, and hard-link emulation (`ptrace-vfs`)
- Fake root and sidecar stat patch (`ptrace-fake-root`)
- Threads (`ptrace-threads`)
- `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Seccomp acceleration
- Marking `ptrace-path-slice` implemented or ✅ in the backlog during spec

## Open decisions

None. The user accepted D1–D6 as option A on 2026-12-28.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

- `crates/oci-core/src/runtime_path.rs`: runtime guest-path resolution.
- `crates/backend-ptrace`: `elf`, `scratch`, `syscalls`, `tracer`, guest spawn, and `PtraceBackend::exec`.
- `crates/cli/tests/device_path_slice.rs`.
- Docs: README, ADR 010, `docs/learn/ptrace-path-slice.md`, and lesson status lines.

### Verification

- [x] `cargo fmt --all -- --check`
- [x] `cargo build --workspace`
- [x] `cargo test --workspace` (device tests ignored)
- [x] `cargo test -p oci-core --lib runtime_path` and `cargo test -p backend-ptrace --lib`
- [x] `cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu`
- [x] aarch64 Linux 6.12 under `qemu-system-aarch64`: path guest `graft-host`/`ok` exit 0; raw 32-bit `AT_FDCWD` guest `atfdcwd-ok` exit 0; clone guest failed `exec` with `unexpected extra process or thread`
- [ ] `cargo check -p backend-ptrace --target aarch64-linux-android` needs the NDK because `oci-core` pulls `ring`
- [ ] Manual: `cargo test -p graft --test device_path_slice -- --ignored --nocapture` on a phone

### Deviations from spec

- Android `cargo check` of `backend-ptrace` now needs a C cross compiler because the crate depends on `oci-core`.
- Pre-exec `chdir` and `execve` of the Graft child are passed through; guest rewrite starts at `PTRACE_EVENT_EXEC`.

### Follow-ups

- Run `device_path_slice` on the recorded phone and confirm remote `mmap` injection there.
- Close task issues when a writer token is available.

---

## Handoff summary

- Runtime path resolution lands in `oci-core`. `PtraceBackend::exec` traces one static aarch64 guest and rewrites `openat`, `newfstatat`, and `chdir`.
- Scratch is a remote anonymous mapping with one 8 KiB slot, injected by turning the first post-exec syscall into `mmap` and replaying the original call.
- A guest path that is absent from the rootfs must not open the host file of the same name, including `/system/bin/sh`.
- `--backend native` stays rejected. The phone proof is an ignored device test that calls the backend directly.
- Phone gates are met: `device_run` passed, and the recorded probe is Android 17, 4 KB pages, cancel `SIGSYS` raised, order `entry,exit,sigsys`. D1–D6 are locked as option A.
