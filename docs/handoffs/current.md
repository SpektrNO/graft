# Handoff: Shebang, PT_INTERP rewrite, and /proc/self/exe

**Status:** done  
**Created:** 2026-12-29  
**Design agent:** spec complete  
**Developer agent:** implementation complete

The parent issue currently points Spec at `README.md`. The `ptrace-loader-exec` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Shebang, `PT_INTERP` rewrite to the guest loader with `--argv0`, `/proc/self/exe`". The implementable contract is this handoff, plus the design sources named below. `PtraceBackend::exec` already runs one static aarch64 guest, rewrites absolute and `AT_FDCWD` paths, and repairs Android seccomp `SIGSYS`. `elf.rs` accepts a static aarch64 ELF and rejects `PT_INTERP`. A shebang entrypoint is rejected as not ELF. Guest `execve` is not intercepted. `readlinkat` is not rewritten. `--backend native` is rejected.

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, D7 A, D8 A, D9 A, D10 A, D11 A, and D12 A on 2026-12-29. Those choices are locked below. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-loader-exec` |
| Parent issue | #72 — https://github.com/SpektrNO/graft/issues/72 |
| Open tasks | none. Spec #73 was already closed. Closed in this run: `oci` (#74, no-op), `runtime` (#75, no-op), `backend` (#76), `cli` (#77), `verify` (#78). `docs` (#79) closes with this completion. Parent #72 stays open. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Spec task #73 is closed. The parent issue #72 stays open until the implementation lands.

## Intent

After this feature, `PtraceBackend::exec` can start a shebang script or a dynamic aarch64 guest: the guest loader runs from the rootfs, `argv[0]` stays the original guest name, and `readlink` of `/proc/self/exe` returns the guest program path.

## Goal

Prove loader-mediated exec on a phone before the full VFS, fake root, and threads. Kernel `execve` of a guest dynamic binary opens `PT_INTERP` in the host namespace. `/lib/ld-musl-aarch64.so.1` is a guest path. The tracer therefore execs the translated guest loader and remembers the guest program path. musl is the first proof. glibc uses the same rewrite and is the later Phase 2 gate.

## Scope

In scope for this feature:

- Host-testable ELF and shebang inspection in `backend-ptrace` `elf.rs`, including the `PT_INTERP` path.
- Classification and rewrite of the initial entrypoint and of guest `execve`.
- Shebang resolution in guest space, with a recursion cap.
- `PT_INTERP` rewrite to the guest loader with `--argv0`.
- Remembering the guest ELF path and answering `readlinkat` of `/proc/self/exe` and `/proc/<pid>/exe`.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-path-slice`, `ptrace-sigsys`, `ptrace-loader-exec`, `ptrace-vfs`, `ptrace-fake-root`, `ptrace-threads`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decisions 2 and 4, Sections 5.2, 5.3, and 5.6, Phase 2 milestone 4, and Open decisions 1 and 2
- [docs/decisions/009-ptrace-device-probe.md](../decisions/009-ptrace-device-probe.md), [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md), and [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md)
- [docs/learn/execve-and-dynamic-loaders.md](../learn/execve-and-dynamic-loaders.md), [docs/learn/ptrace-path-slice.md](../learn/ptrace-path-slice.md), [docs/learn/ptrace-sigsys.md](../learn/ptrace-sigsys.md), [docs/learn/scratch-memory.md](../learn/scratch-memory.md), [docs/learn/fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The path-slice and SIGSYS handoffs recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results.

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
- Path-slice `execve` of a mode `755` static guest under Termux app storage returned `EACCES` (errno 13). The child then maps a static ELF with no `PT_INTERP`. That fallback is recorded in ADR 010.
- `device_path_slice` and `device_sigsys` on this phone are still listed as remaining manual work.
- This recorded phone is 4 KB. A 16 KB `ENOEXEC` result has not been recorded. `ops-device-matrix` still collects that device.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 4 is loader exec: shebang, then `PT_INTERP` rewrite to the guest loader with `--argv0`, then `/proc/self/exe` readlink. musl first, glibc second (Section 7).
2. Kernel `execve` of a guest dynamic binary asks the kernel to open `PT_INTERP` in the host namespace. Rewrite so the guest loader runs (Section 5.3).
3. Both musl and glibc loaders accept `--argv0`. Without it, `argv[0]` becomes the pathname argument passed to the loader, and BusyBox multi-call dispatch breaks (Section 5.3).
4. After exec, the kernel’s `/proc/self/exe` names the loader. The tracer remembers the guest program path and answers `readlink` of `/proc/self/exe` and `/proc/<pid>/exe` with that path (Section 5.3). aarch64 has `readlinkat`, not `readlink`.
5. Detranslate `AT_EXECFN` only if a guest test shows the auxv path is what the runtime uses. Add that patch when a test fails, not before (Section 5.3).
6. Shebang: cap recursion, resolve the interpreter in guest space, then apply the ELF rule to that interpreter (Section 5.3).
7. A static binary: exec the translated host path directly. Static guests still need `/proc/self/exe` if they look themselves up (Section 5.3).
8. After a successful exec, the scratch mapping is gone and is allocated again. Failed exec keeps the old mapping (Decision 2). Grow the slot by remapping if `execve` argv exceeds the slot (Decision 2, D7).
9. `execve` replaces the address space. Drop the mapping on `PTRACE_EVENT_EXEC` and allocate again at the next stop (Decision 2). A userspace start still signals start with `SIGSTOP`, as ADR 010 records.
10. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `elf.rs` stays host-testable and free of ptrace. `oci-core` stays free of ptrace.
11. The native backend is a compatibility shim. Do not describe Graft as a security sandbox.
12. Play Store Termux stays unsupported in v1 (Open decision 1). Every guest `execve` through `/system/bin/linker64` is out of scope.
13. Do not write a userspace ELF mapper unless a 16 KB probe shows stock `linux/arm64` images fail `execve` with `ENOEXEC` while the interpreter is present (Open decision 2). If guest loader `execve` returns `ENOEXEC`, this feature reports that errno and stops. It does not add a mapper.
14. Seccomp acceleration stays off until native exit tests pass.
15. `--backend native` stays rejected until `cli-backend-select`.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`.
3. `oci_core::RuntimePath` resolves a guest path, follows or refuses the last symlink, and applies longest-prefix binds.
4. `PtraceBackend::exec` runs one static aarch64 guest. The parent resolves the entrypoint to a host path, requires `elf::is_static_aarch64`, and the child `chdir`s and `execve`s that host path. Those pre-exec calls are not rewritten as guest paths.
5. The tracer injects an 8 KiB scratch slot, rewrites `openat`, `newfstatat`, and `chdir`, cancels `openat2` and non-`AT_FDCWD` relative paths with `-ENOSYS`, and repairs seccomp `SIGSYS`.
6. One TID. An unexpected extra process or thread ends `exec` with an error.
7. `classify_entry` passes every syscall it does not name, including `execve` (221) and `readlinkat` (78).
8. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host. Current ptrace fixtures are freestanding static guests.
9. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked prior decisions

Do not reopen these. They stay as locked by `ptrace-path-slice` and `ptrace-sigsys`:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Hard-link emulation stays with `ptrace-vfs`.
- Translate `chdir` and track guest cwd. `getcwd` and `fchdir` stay with `ptrace-vfs`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- Non-`AT_FDCWD` relative `openat` or `newfstatat` returns `-ENOSYS`.
- `openat2` stays cancelled with `-ENOSYS`.
- Repair Decision 6 stubs only on `SIGSYS`. An allowed call keeps the kernel result.
- One TID. Threads stay with `ptrace-threads`.

Path-slice P2 said a shebang, a dynamic interpreter, or a non-aarch64 file makes `exec` return an error before the guest runs. That restriction ends with this feature.

## Locked rewrite

The plan’s sketch is:

```text
execve(host_path_of_guest_loader,
       [loader, "--argv0", original_argv0, host_path_of_program, args...],
       env)
```

D3 and D4 lock the argv this slice actually writes. The path slice already rewrites the guest’s absolute `openat`. After the loader starts, it opens the program and its libraries with `openat`. Those opens are guest paths. The program path in argv is therefore the guest path, so that rewrite still finds the file. The `execve` pathname itself is a host path, because the kernel opens that file before the new image runs. argv[0] of the rewritten exec is the guest interpreter path.

Locked vector:

```text
execve(host_path_of_guest_loader,
       [guest_interpreter_path, "--argv0", original_argv0, guest_path_of_program, args...],
       env)
```

Keep the original remaining args. `env` stays the guest env.

### Classification order

For a resolved host file:

1. If the first two bytes are `#!`, parse a shebang (D5), resolve the interpreter in guest space, and repeat. Recursion cap is 4. Overflow is `ELOOP`.
2. If the file is a 64-bit little-endian aarch64 ELF with `PT_INTERP`, read that interpreter path, resolve it in guest space with `Follow::FollowLast`, and rewrite with the locked vector.
3. If the file is a static aarch64 ELF with no `PT_INTERP`, exec the translated host path directly and record the guest path (D8).
4. Otherwise the exec fails with the errno the kernel would use: `ENOENT` if missing, `ENOEXEC` if the format is unknown, `EACCES` if the mode has no execute bit.

A missing interpreter is `ENOENT` for a guest `execve`. Initial start of a missing entrypoint still makes `PtraceBackend::exec` return an error and start no guest, matching the current spec checks.

A relative `execve` path, including a relative shebang interpreter, is resolved against tracked guest cwd (D5, D12).

### `/proc/self/exe`

The remembered path is the guest path of the ELF that was executed, after shebang resolution (D6, D8). `readlinkat` of `/proc/self/exe`, `/proc/<guest-pid>/exe`, `/proc/thread-self/exe`, and `/proc/<guest-pid>/task/<tid>/exe` writes that guest path into the caller’s buffer, truncated to the buffer size, and returns the byte count, matching the kernel. A buffer pointer fault is `EFAULT`. Other `readlinkat` paths stay with `ptrace-vfs`.

Do not patch `AT_EXECFN` in this slice unless a named guest test fails (plan requirement 5).

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec` whose entrypoint is a static aarch64 guest, a dynamic aarch64 guest, or a shebang script whose interpreter resolves to one of those. A running guest issues `execve` or `readlinkat`. |
| Inputs | The same `RuntimeSpec` fields the path slice reads. `fake_root` and `meta_db` stay unused. `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of ELF inspection, shebang parse, argv rewrite, and scripted `execve` / `readlinkat` handling run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.
- On aarch64 Linux, a dynamic guest may run if a matching loader is present in the test rootfs.

### Spec checks before tracing

Unchanged: missing rootfs, empty argv, non-absolute cwd, or a missing bind host make `exec` return an error and start no guest. The static-only entrypoint check is replaced by the classification order above. The parent classifies the resolved file. For a dynamic ELF it builds the rewritten argv and the child execs the host path of the guest loader (D1).

A relative `entrypoint_argv[0]` is still joined to `RuntimeSpec.cwd` before resolve, matching the path slice.

### Process start and path slice

Fork, handshake, `PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL | PTRACE_O_TRACEEXEC`, translated cwd, scratch inject, path rewrite, tracked cwd, and `SIGSYS` repair stay. After `PTRACE_EVENT_EXEC`, scratch is cleared and injected again. Grow the mapping when the rewritten paths or argv do not fit 8 KiB (D7). The remembered guest ELF path is updated only after a successful exec (D6).

Initial start: on `EACCES`, if the file the child was told to exec has no `PT_INTERP` and an execute bit, reuse the userspace start (D9). A userspace start still signals start with `SIGSTOP`.

### Guest `execve`

aarch64 `execve` is 221. At entry the tracer reads the path and the argv pointers from the tracee. It resolves the path with `Follow::FollowLast` (relative paths against tracked guest cwd, D12), classifies the host file, and either:

- rewrites the pathname register to a scratch host path and, for a dynamic ELF, rewrites argv with the locked vector, or
- cancels with the guest errno.

`execve` of a path the guest cannot see must not run a host binary of the same name. Containment for `/system/bin/sh` stays.

aarch64 `execveat` is 281. Cancel it with `-ENOSYS` (D2). Add `execveat` when a named guest needs it.

### Failed exec

A failed `execve` returns to the guest. The old image, scratch mapping, cwd, and remembered `/proc/self/exe` stay. Initial start that never reaches a successful exec still makes `PtraceBackend::exec` return an error.

Later guest `execve`: if the rewritten call returns `EACCES`, return `EACCES` to the guest (D9). A phone that denies `execve` cannot yet exec a second program. Document that limit.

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

No resolver change is required. `RuntimePath::resolve` already follows the last symlink and already resolves a relative path against tracked cwd. Task #74 is a no-op. `oci-core` stays free of ptrace.

### `runtime-api`

No change. `RuntimeSpec` already has the fields this slice reads. Task #75 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Path slice, `SIGSYS` repair, and loader exec. |
| `elf` | module | exec, tests | Host-testable. Returns static, `PT_INTERP` path, shebang, or error. No ptrace. |
| `inspect` or equivalent | function | `elf` | Classify bytes or a host path. |
| `rewrite_argv` or equivalent | function | tracer | Build the `--argv0` vector. Host-testable. |
| `tracer` | module | `exec` | Existing loop plus `execve`, shebang, and `/proc/self/exe`. |
| `syscalls` | module | tracer | Path-slice entry rules plus `execve`, `execveat` cancel, and `readlinkat` of the D6 names. |

`unsafe` remains denied outside `sys/`. `sys/load.rs` reuses the userspace start for a loader with no `PT_INTERP` when initial `execve` returns `EACCES` (D9). It must still refuse a file that itself has `PT_INTERP`.

`elf.rs` must not call ptrace. The tracer applies the rewrite.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_loader_exec.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `backend-ptrace`:

- A static aarch64 header is still accepted. A shebang file is classified as a script, not rejected as "not an ELF file" at the inspect layer. The path-slice helper may stay as a wrapper if tests still need it.
- A header with `PT_INTERP` returns that interpreter string.
- A non-aarch64 ELF is rejected.
- Shebang parse returns the interpreter and the optional argument. A missing newline or an empty interpreter is an error.
- Recursion past cap 4 fails with `ELOOP`.
- Argv rewrite inserts `--argv0` and the original `argv[0]`. BusyBox-style `argv[0] = "sh"` is preserved. The program path in the rewritten argv is the guest path.
- A scripted dynamic `execve` points the pathname register at the host path of the guest loader.
- A scripted static `execve` still points at the translated host path and does not insert `--argv0`.
- A scripted relative `execve` resolves against tracked guest cwd.
- `execveat` is cancelled with `-ENOSYS`.
- A scripted `readlinkat` of `/proc/self/exe` returns the remembered guest path.
- A scripted `readlinkat` of `/proc/<pid>/exe`, `/proc/thread-self/exe`, and `/proc/<pid>/task/<tid>/exe` returns the same guest path.
- A scripted `readlinkat` of another path is not answered as `/proc/self/exe`.
- Path-slice rewrite of `openat` still points the path register at the scratch slot.
- `openat2` is still cancelled with `-ENOSYS`.
- A trapped `rseq` is still repaired.

On aarch64 hosts only, a real `exec` of a small guest:

- The path-slice static guest still opens `/etc/hostname` and cannot open a missing `/system/bin/sh`.
- The checked-in dynamic musl guest, and a shebang that names it, start, print the original `argv[0]`, and exit 0.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_loader_exec.rs`. One test named `device_loader_exec`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_loader_exec -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` containing a known string, the checked-in dynamic musl guest, and the musl loader it names (D10). Bind host `/proc` at guest `/proc` so `readlinkat` of `/proc/self/exe` reaches the kernel link. Do not use `proot` or `--backend native`.
3. Call `PtraceBackend::exec` with a dynamic entrypoint. The guest writes the original `argv[0]`, the `readlinkat` result for `/proc/self/exe`, and the hostname, then exits 0. `argv[0]` must not be the loader path.
4. A second `exec` starts a shebang script whose interpreter is that dynamic guest. The script must run.
5. A third `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs.
6. Print `device.page_size` from `getconf PAGE_SIZE` or the probe helper. If loader `execve` returns `ENOEXEC`, fail and save that output. Do not add a mapper.
7. Assert the results. Print enough to save.

The test needs neither network access nor a pulled image. Alpine `sh` and glibc stay later gates (D11). Keep `device_path_slice` and `device_sigsys` as regressions. The docs task records the musl license and rebuild commands for the vendored loader.

## Acceptance criteria

Host tests must cover at least the following.

1. **Inspect:** static aarch64, `PT_INTERP` path, shebang interpreter, and non-aarch64 rejection.
2. **Rewrite:** dynamic exec runs the guest loader host path and keeps original `argv[0]` through `--argv0`.
3. **Shebang:** interpreter is resolved in guest space; recursion past the cap fails; the host `/bin/sh` is not used.
4. **`/proc/self/exe`:** `readlinkat` returns the remembered guest ELF path.
5. **Static:** a static guest still starts, and `readlinkat` of `/proc/self/exe` returns that guest path.
6. **Containment:** a missing guest `/system/bin/sh` does not exec the host binary.
7. **Path slice and SIGSYS:** `openat` rewrite, `openat2` cancel, and trapped-call repair still hold.
8. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
9. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged. `elf.rs` stays free of ptrace.
10. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_loader_exec -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. `ptrace-sigsys` repairs Android traps. This feature is Phase 2 milestone 4. `ptrace-vfs` adds dirfds, `getcwd`, and hard-link emulation. `ptrace-fake-root` adds virtual credentials. `ptrace-threads` adds clone. `ptrace-unix-sockets` adds `accept` repair and `openat2` emulation if a guest needs it. `cli-backend-select` lets `graft run --backend native` call this `exec`.

Alpine `sh` and Debian `python3` are later gates. They need this rewrite. They may also need later VFS calls. This slice's device test stops at the musl fixture (D11).

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #74 | **No-op.** Path resolution already lives in `oci-core`, including relative paths against tracked cwd. |
| `runtime` | #75 | **No-op.** `RuntimeSpec` already has the fields this slice reads. |
| `backend` | #76 | **Implement** shebang, `PT_INTERP` rewrite, guest `execve`, and `/proc/self/exe` in `backend-ptrace`. |
| `cli` | #77 | **Add** `device_loader_exec`. Leave `--backend native` rejected. |
| `verify` | #78 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #79 | **Update** README, add `docs/decisions/012-ptrace-loader-exec.md` and `docs/learn/ptrace-loader-exec.md`, refresh stale status lines in existing lessons. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-loader-exec.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [execve-and-dynamic-loaders.md](../learn/execve-and-dynamic-loaders.md) stays the concept note on shebang, `PT_INTERP`, and `/proc/self/exe`. The new lesson shows how Graft's rewrite is built.
- [ptrace-path-slice.md](../learn/ptrace-path-slice.md) is the prerequisite for guest versus host paths and the static-only start this feature extends.
- [ptrace-sigsys.md](../learn/ptrace-sigsys.md) is the prerequisite for traps a dynamic musl or glibc guest may raise.
- [scratch-memory.md](../learn/scratch-memory.md) is the prerequisite for where rewritten paths and argv live.
- [fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md) already names guest `/proc/self/exe` as state procfs does not give.

Concepts the lesson should cover:

- Why the kernel opens `PT_INTERP` in the host namespace.
- Static ELF versus `PT_INTERP` versus shebang.
- Why `--argv0` exists, and how BusyBox uses `argv[0]`.
- Why the `execve` pathname is a host path while later loader `openat` calls are guest paths.
- Why `/proc/self/exe` names the loader after the rewrite, and why the tracer answers with the guest program path.
- Why `AT_EXECFN` is left alone until a test fails.
- Shebang resolution in guest space, including `/bin/sh -> /bin/busybox`.
- Why 16 KB `ENOEXEC` is a probe, not a mapper, in this slice.
- Why `execve` `EACCES` on Android app storage matters for a dynamic start.

Include host examples that run with `sh`, `python3`, `readelf`, or `rustc`, and one phone exercise that runs the device test and explains the `argv[0]` and `/proc/self/exe` checks.

The `docs` task also:

- Adds `docs/decisions/012-ptrace-loader-exec.md` with context, decision, alternatives considered, and consequences.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` status row.
- Updates stale status lines in `docs/learn/execve-and-dynamic-loaders.md`, `docs/learn/ptrace-path-slice.md`, `docs/learn/ptrace-sigsys.md`, `docs/learn/scratch-memory.md`, `docs/learn/fd-and-cwd-tracking.md`, `docs/learn/aarch64-ptrace-tracer.md`, and `docs/learn/graft-cli-and-runtime-backend.md`.

## Touchpoints

- Likely edits: `crates/backend-ptrace/src/elf.rs`, `src/syscalls.rs`, `src/tracer.rs`, `src/lib.rs`, `src/sys/child.rs`, `src/sys/load.rs`, host tests in those modules, and new `crates/cli/tests/device_loader_exec.rs` plus the checked-in dynamic musl guest and loader.
- Docs edits: `README.md`, new `docs/decisions/012-ptrace-loader-exec.md`, new `docs/learn/ptrace-loader-exec.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: inspect, shebang, and argv rewrite run on any host. Real `exec` runs on aarch64. Android `EACCES` and page size are observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `elf.rs` accepts a static aarch64 ELF and rejects `PT_INTERP`. A shebang is "not an ELF file".
- The parent refuses a non-static entrypoint before the guest runs.
- Guest `execve` and `readlinkat` are not intercepted.
- `sys/load.rs` maps only a static ELF with no `PT_INTERP`.
- Path slice `exec`, resolver, scratch, cancel swallow, and `SIGSYS` repair **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real dynamic exec needs an aarch64 host or the phone.
- The recorded phone returned `EACCES` for static app-data `execve`. A rewritten exec of the guest loader can hit the same denial. D9 reuses the userspace start for the initial loader. A later guest `execve` that returns `EACCES` is returned to the guest, so a second program may fail on that phone.
- The rewritten argv passes the guest path of the program (D3), so the loader's later `openat` still goes through the path-slice rewrite.
- `device_path_slice` and `device_sigsys` on the recorded phone are still remaining manual work. This feature's device test depends on the same start and scratch path.
- A 16 KB kernel can reject a guest ELF with `ENOEXEC`. That result has not been recorded. This slice reports it and does not add a mapper.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- Alpine `sh` may still fail after this rewrite if the shell needs `getcwd`, dirfd opens, or other calls that stay with `ptrace-vfs`.
- glibc may issue `clone` during loader or libc start. One TID is still the rule. A thread ends `exec` with an error until `ptrace-threads`.

## Out of scope

- dirfd resolution, `getcwd`, `fchdir`, `dup3`, `close_range`, and hard-link emulation (`ptrace-vfs`)
- Fake root, credential getters, and sidecar stat patch (`ptrace-fake-root`)
- Threads (`ptrace-threads`)
- Unix sockets, `SCM_RIGHTS`, `accept` as `accept4`, and `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- `AT_EXECFN` auxv patch, unless a named guest test fails
- Full Decision 6 path translation (`faccessat`, `mkdirat`, `readlinkat` of ordinary paths, and the rest), except the `/proc/self/exe` names this feature answers
- Marking `ptrace-loader-exec` implemented or ✅ in the backlog during spec

## Locked decisions

The user accepted these on 2026-12-29. Implement them as written.

- **D1. Initial start of a dynamic or shebang entrypoint (option A).** The parent classifies the resolved file. For a dynamic ELF it builds the rewritten argv and the child execs the host path of the guest loader. Later guest `execve` uses the same classifier.
- **D2. `execveat` (option A).** Handle `execve` in this slice. Cancel `execveat` with `-ENOSYS`. Add `execveat` when a named guest needs it.
- **D3. Program path placed in the rewritten argv (option A).** `execve` pathname is the host path of the guest loader. The program path in argv is the guest path, so the existing `openat` rewrite finds the file. argv[0] of the rewritten exec is the guest interpreter path.
- **D4. `--argv0` vector (option A).** Use `[guest_interpreter_path, "--argv0", original_argv0, guest_path_of_program, args...]`. Keep the original remaining args. `env` stays the guest env.
- **D5. Shebang parse and recursion cap (option A).** Follow Linux: optional spaces after `#!`, interpreter token, one optional argument (the rest of the line), interpreter resolved in guest space, relative interpreter resolved against guest cwd, recursion cap 4, overflow `ELOOP`.
- **D6. Which `/proc` names get the remembered path (option A).** Remember the guest path of the ELF that ran, after shebang. Answer `readlinkat` of `/proc/self/exe`, `/proc/<guest-pid>/exe`, `/proc/thread-self/exe`, and `/proc/<guest-pid>/task/<tid>/exe`. Bind host `/proc` in the device test. Other `readlinkat` paths stay with `ptrace-vfs`.
- **D7. Scratch size for rewritten argv (option A).** Grow the mapping when the rewritten paths or argv do not fit.
- **D8. Static guests and `/proc/self/exe` (option A).** Record the guest path for a static start too, and answer the D6 names.
- **D9. `execve` `EACCES` on Android app storage (option A).** Initial start: on `EACCES`, if the file the child was told to exec has no `PT_INTERP` and an execute bit, reuse the userspace start. Later guest `execve`: if the rewritten call returns `EACCES`, return `EACCES` to the guest. Document that a phone which denies `execve` cannot yet exec a second program.
- **D10. Device-test fixture (option A).** Check in a small dynamic aarch64 guest and the musl loader it names, with the license recorded. The device test installs both. No network.
- **D11. How far the device test goes (option A).** Device proof is the D10 musl fixture: dynamic start, original `argv[0]`, `/proc/self/exe`, shebang to that guest, and static containment. Host tests still build the same rewrite for a glibc `PT_INTERP` string. Alpine `sh` and glibc stay later gates.
- **D12. Guest `execve` of a relative path (option A).** Resolve a relative `execve` path against tracked guest cwd, matching `AT_FDCWD` `openat`.

No open decisions remain.

---

## Implementation result

### Changes

- `oci` (#74) and `runtime` (#75): no-ops. `oci-core` and `runtime-api` are unchanged.
- `backend` (#76): `elf.rs` inspects static ELF, `PT_INTERP`, and shebang. `exec.rs` classifies a guest path, applies shebang in guest space, and builds the `--argv0` vector. The tracer rewrites guest `execve`, cancels `execveat` with `-ENOSYS`, answers the D6 `/proc/.../exe` names, and grows scratch when rewritten argv does not fit. Vendored musl 1.2.5 loader and a freestanding dynamic guest live in `crates/backend-ptrace/fixtures/`.
- `cli` (#77): added ignored `crates/cli/tests/device_loader_exec.rs`. `--backend native` stays rejected.
- `docs` (#79): ADR 012, lesson `docs/learn/ptrace-loader-exec.md`, README device-test commands, and status lines in the lessons named by the spec.

### Verification

- [x] How tested: `cargo fmt --all -- --check`; `cargo build --workspace --locked`; `cargo test --workspace --locked` (346 passed, 7 ignored device tests); `cargo test --locked -p backend-ptrace --lib` (79 passed); `cargo check --locked -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu`. Acceptance host tests for inspect, rewrite, shebang, `/proc/self/exe`, static start, containment, path slice, SIGSYS, `--backend native` rejection, and crate boundaries passed. qemu-aarch64-static started the vendored guest through the musl loader with `--argv0`.
- [x] What remains manual: phone run of `cargo test -p graft --test device_loader_exec -- --ignored --nocapture`. `device_path_slice` and `device_sigsys` remain manual on the recorded phone. The `aarch64-linux-android` check was not run: the NDK is not installed on this host.

### Deviations from spec

- None.

### Follow-ups

- Phone `device_loader_exec`, and the earlier `device_path_slice` / `device_sigsys` runs.
- Alpine `sh` and glibc remain later gates.
- A later guest `execve` that returns `EACCES` on the recorded phone cannot yet start a second program.

---

## Handoff summary

- Start a shebang or dynamic aarch64 guest under `PtraceBackend::exec`: exec the guest loader from the rootfs, keep original `argv[0]` with `--argv0`, and answer `/proc/self/exe` with the guest ELF path.
- `elf.rs` becomes the host-testable inspector for static, `PT_INTERP`, and shebang. `oci-core` and `runtime-api` stay unchanged. `--backend native` stays rejected.
- D1–D12 are locked as option A: parent classifies and the child execs the guest loader; `execveat` returns `-ENOSYS`; argv carries the guest program path and `--argv0`; shebang follows Linux with cap 4; `/proc/self/exe` and the related names return the guest ELF path; scratch grows; initial `EACCES` reuses the userspace start; later `EACCES` returns to the guest; the device test uses a checked-in musl fixture.
- Plan requirements that are already given: musl first, no auxv patch until a test fails, no 16 KB mapper, Play Store Termux unsupported, Graft is not a sandbox.
- The docs task writes `docs/learn/ptrace-loader-exec.md`. Phone proof is ignored `device_loader_exec`.
