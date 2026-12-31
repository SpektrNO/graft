# Handoff: dirfd resolver, guest cwd, fd bookkeeping, and hard-link emulation

**Status:** spec  
**Created:** 2026-12-31  
**Design agent:** spec complete  
**Developer agent:** pending

The parent issue currently points Spec at `README.md`. The `ptrace-vfs` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "dirfd + procfs resolver, `chdir` / `getcwd`, `dup3` / `close_range`, hard-link emulation". The implementable contract is this handoff, plus the design sources named below.

`PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. It rewrites `openat`, `newfstatat`, and `chdir` for absolute paths and for `AT_FDCWD` relative paths. A relative path whose dirfd is not `AT_FDCWD` is cancelled with `-ENOSYS`. `getcwd` and `fchdir` pass through, so a guest that asks for its cwd can see a host path. Ordinary `readlinkat` paths pass through, except the `/proc/.../exe` names that `ptrace-loader-exec` already answers. Hard-link creation still reaches the kernel. `--backend native` is rejected.

The skill’s canonical branch is `feature/ptrace-vfs`. This spec PR uses `cursor/ptrace-vfs-spec`.

Open decisions D1–D12 are listed at the end. Implementation waits until those choices are locked. Recommendations below are proposals, not silent picks.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-vfs` |
| Parent issue | #80 — https://github.com/SpektrNO/graft/issues/80 |
| Open tasks | `spec` (#81, in progress), `oci` (#82), `runtime` (#83), `backend` (#84), `cli` (#85), `verify` (#86), `docs` (#87) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Spec task #81 is in progress. The parent issue #80 stays open until the implementation lands.

## Intent

After this feature, a guest under `PtraceBackend::exec` can open a relative path against a directory fd, read a guest `getcwd`, keep directory fds coherent across `dup3` and `close_range`, and create a hard link that the guest sees as another name for the same file.

## Goal

Prove the dirfd and procfs resolver on a phone before fake root, threads, and Unix sockets. The path slice already translates absolute and `AT_FDCWD` paths. Alpine `sh`, `apk`, and `dpkg` also open relative to a directory fd, ask `getcwd`, duplicate fds, and create hard links. Android refuses hard links for an untrusted app, so the native backend must emulate them. Phase 1 used `proot --link2symlink` for the same refusal. This slice is Phase 2 milestone 5, plus the hard-link emulation the backlog names.

## Scope

In scope for this feature:

- Reverse-map a host path from `/proc/<tid>/fd/<n>` back to a guest path, in `oci-core`.
- Resolve a relative path against that guest directory, still in `oci-core`.
- Lift the path-slice cancel of a non-`AT_FDCWD` relative `openat` or `newfstatat`.
- Translate `fchdir`, emulate `getcwd` with the tracked guest cwd, and keep guest cwd after a successful `chdir` or `fchdir`.
- Observe `dup3` and `close_range` so the next relative open still finds the directory. The exact bookkeeping is D4.
- Detranslate `readlinkat` of `/proc/self/cwd` and `/proc/self/fd/<n>`, and of an ordinary guest symlink, as D6 chooses.
- Hard-link emulation whose on-disk form is D2, including the stat and directory-list patching that form needs.
- The extra path syscalls D1 chooses, so a guest `mkdirat` or `unlinkat` cannot name a host path.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-path-slice`, `ptrace-loader-exec`, `ptrace-vfs`, `ptrace-fake-root`, `ptrace-threads`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decisions 4 and 6, Sections 5.2 and 5.6, Phase 2 milestone 5, and Open decision 4
- [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md), [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md), and [docs/decisions/012-ptrace-loader-exec.md](../decisions/012-ptrace-loader-exec.md)
- [docs/learn/fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md), [docs/learn/virtual-filesystem-and-path-resolution.md](../learn/virtual-filesystem-and-path-resolution.md), [docs/learn/ptrace-path-slice.md](../learn/ptrace-path-slice.md), [docs/learn/ptrace-loader-exec.md](../learn/ptrace-loader-exec.md), [docs/learn/proot-backend.md](../learn/proot-backend.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The loader-exec handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results. The user reported that `device_loader_exec` passed after PR 179.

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
- The probe reads `/proc/<child>/cwd` and is the reason `procfs::cwd` and `procfs::fd_path` already exist.
- `close_range` is allowed on this phone and returned `EINVAL` for the probe’s arguments. A later device can still trap it. SIGSYS repair already returns `-ENOSYS` for a trapped `close_range`.
- `openat`, `newfstatat`, `chdir`, `getcwd`, `fchdir`, `dup3`, `readlinkat`, `linkat`, and `getdents64` were not probe candidates. This spec does not claim a trap result for them.
- This recorded phone is 4 KB. `ops-device-matrix` still collects a 16 KB device.

The probe does not record whether this phone’s app UID can `linkat` inside Termux private storage. Extract already copies when `hard_link` fails with `EACCES` or `EPERM`. This feature must emulate guest `linkat` when the kernel refuses it. D2 chooses the form.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 5 is dirfd + procfs resolver, `chdir` / `getcwd`, and `dup3` / `close_range` (Section 7). The backlog adds hard-link emulation to this row.
2. `/proc/<tid>/fd` and `/proc/<tid>/cwd` are the source of truth for “what host path does this fd name?”. The in-memory table stores only what procfs cannot: guest cwd, guest `/proc/self/exe`, `O_CLOEXEC`, and which fds are directories opened by the guest (Decision 4).
3. `readlink /proc/<tid>/fd/N` returns the host path. Reverse-map it through the bind table, longest prefix, to answer `getcwd` and `readlink` of `/proc/self/fd/N` (Decision 4).
4. `O_PATH` fds still appear in `/proc/<tid>/fd`. Do not `open` through an `O_PATH` fd without `AT_EMPTY_PATH` rules (Decision 4).
5. A deleted file shows as `... (deleted)`. Treat that fd as unusable for new relative opens and return `ENOENT` (Decision 4).
6. Pipes, sockets, and `anon_inode:` have no path. A relative `openat` on those fds fails with `ENOTDIR` (Decision 4).
7. Resolver input for `openat(dirfd, path)`: an absolute path ignores dirfd and resolves from guest `/`; `dirfd == AT_FDCWD` uses guest cwd; otherwise readlink the fd, reverse-map, then resolve (Decision 4).
8. Update guest cwd on successful `chdir` or `fchdir`. On `execve`, drop `CLOEXEC` fds from the virtual side table (Decision 4).
9. If an OEM policy denies reading the child’s `/proc`, fall back to the virtual table and fail the `SCM_RIGHTS` selftest rather than guessing (Decision 4). `SCM_RIGHTS` itself stays with `ptrace-unix-sockets`.
10. Runtime resolution canonicalizes in guest space, follows or refuses the last symlink, applies longest-prefix binds, and keeps `..` from climbing above a bind root or guest `/` (Section 5.2).
11. Hard-link emulation is required. Translating `linkat` paths is not enough. Both names share content and inode, `stat` reports the linked file’s type and link count, and unlinking or renaming one name leaves the others intact. Path resolution must reach the shared file through any of its names (Decision 6).
12. Those calls need exit handling: `linkat`; `unlinkat`, `renameat`, `renameat2`; `newfstatat`, `fstat`, `statx`; `getdents64` (Decision 6).
13. The on-disk representation was left to this spec and the path-slice spec (Open decision 4). Path-slice D2 deferred the format here. D2 below is that choice.
14. `openat2` stays cancelled with `-ENOSYS`. Emulation stays with `ptrace-unix-sockets`.
15. `execveat` stays cancelled with `-ENOSYS`, as `ptrace-loader-exec` D2 locked.
16. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace.
17. The native backend is a compatibility shim. Do not describe Graft as a security sandbox.
18. `--backend native` stays rejected until `cli-backend-select`.
19. `ptrace-private-net` and `ptrace-sysv-shm` start after Phase 2 exit and `cli-backend-select`. They are out of this spec.
20. Seccomp acceleration stays off until native exit tests pass.
21. One TID. An unexpected extra process or thread still ends `exec` with an error until `ptrace-threads`.
22. Repair Decision 6 stubs only on `SIGSYS`. An allowed call keeps the kernel result, as ADR 011 locked.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`.
3. `oci_core::RuntimePath` resolves a guest path against tracked cwd, follows or refuses the last symlink, and applies longest-prefix binds. It has no reverse map and no start directory other than cwd.
4. `PtraceBackend::exec` runs a static or dynamic aarch64 guest or a shebang. The tracer rewrites `openat`, `newfstatat`, `chdir`, and guest `execve`. It answers `readlinkat` of the loader-exec `/proc/.../exe` names.
5. `classify_entry` still cancels a non-`AT_FDCWD` relative `openat` or `newfstatat` with `-ENOSYS`. Every other unnamed syscall passes, including `getcwd`, `fchdir`, `dup3`, `close_range`, `linkat`, `mkdirat`, and ordinary `readlinkat`.
6. `procfs::cwd` and `procfs::fd_path` exist. The tracer does not yet use them for dirfd resolution.
7. Path-slice `read_path` treats an empty path as `ENOENT`. `AT_EMPTY_PATH` is not handled.
8. One TID. Scratch is a remote mapping. `SIGSYS` repair and loader exec stay as implemented.
9. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host.
10. Extract copies a hard-linked file when the host refuses `hard_link`. Container preparation tries to recreate intra-image hard links and copies when that fails. Those copies do not share later writes. Runtime `linkat` is a separate guest call.
11. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked prior decisions

Do not reopen these:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- `openat2` stays cancelled with `-ENOSYS`.
- `execveat` stays cancelled with `-ENOSYS`.
- Repair Decision 6 stubs only on `SIGSYS`.
- One TID. Threads stay with `ptrace-threads`.
- Translate `chdir` and track guest cwd. Path-slice D3 deferred `getcwd` and `fchdir` to this feature.
- Hard-link emulation stays with this feature. Path-slice D2 did not invent a format.
- Loader-exec D6 answers only the `/proc/.../exe` names. Other `readlinkat` paths were left here.
- Path-slice D6 cancelled a non-`AT_FDCWD` relative path. That restriction ends with this feature.

## Proposed resolver contract

These rules follow Decision 4 and Section 5.2. They are the proposed contract if the recommendations are accepted. D1, D3, D5, and D6 can still change which syscalls call them.

### Start directory

For a path-taking call with a dirfd:

1. If the path is absolute, ignore dirfd and start at guest `/`.
2. If `dirfd == AT_FDCWD`, start at the tracked guest cwd.
3. Otherwise `readlink /proc/<tid>/fd/<dirfd>`:
   - a missing fd is `EBADF`
   - a link that ends in ` (deleted)` is `ENOENT`
   - `pipe:[...]`, `socket:[...]`, `anon_inode:...`, and any other link with no filesystem path is `ENOTDIR`
   - a host path reverse-maps to a guest directory (D5). The relative path then resolves from that guest directory.
4. An `O_PATH` directory fd is usable for this reverse map. The tracer does not open a new fd through it except as the guest’s own syscall, after rewrite.

`RuntimePath::resolve` today always starts a relative path at cwd. This feature adds a start directory argument, or an equivalent `resolve_at`.

### Reverse map

`RuntimePath` gains a host-to-guest map:

- Longest matching bind host prefix wins, matching the existing guest-prefix rule.
- Otherwise a host path under `rootfs` becomes the guest path with that prefix removed.
- A host path outside the rootfs and every bind host is a miss (D5).

`/proc/<tid>/cwd` is not the guest cwd. After a successful `chdir`, the kernel cwd is the translated host path. `getcwd` must return the tracked guest string.

### Follow versus nofollow

Keep the path-slice flags, and add the Section 5.2 rows this feature needs:

| Follow the last symlink | Do not follow |
| --- | --- |
| `openat` without `O_NOFOLLOW` | `openat` with `O_NOFOLLOW` |
| `newfstatat` without `AT_SYMLINK_NOFOLLOW` | `newfstatat` with `AT_SYMLINK_NOFOLLOW` |
| `chdir`, `faccessat` | `readlinkat`, `unlinkat`, `renameat` source and dest, `symlinkat` linkpath, `linkat` names |
| `statx` without `AT_SYMLINK_NOFOLLOW` | `statx` with `AT_SYMLINK_NOFOLLOW` |

`symlinkat` stores the target string unchanged. Intermediate symlinks still follow, with the existing cap of 40 and `ELOOP`.

### Empty path

Path-slice `read_path` returns `ENOENT` for an empty string. Linux `openat` with an empty path and `AT_EMPTY_PATH` operates on the dirfd itself. D8 chooses whether this slice implements that.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec` whose entrypoint is a static aarch64 guest, a dynamic aarch64 guest, or a shebang that resolves to one of those. A running guest issues a dirfd path call, `getcwd`, `fchdir`, `dup3`, `close_range`, `linkat`, or another syscall D1 includes. |
| Inputs | The same `RuntimeSpec` fields the path slice reads. `fake_root` and `meta_db` stay unused. `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of reverse-map, dirfd start, `getcwd` bytes, hard-link bookkeeping, and scripted syscall handling run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.

### Spec checks before tracing

Unchanged from loader-exec: missing rootfs, empty argv, non-absolute cwd, a missing bind host, or an unclassifiable entrypoint make `exec` return an error and start no guest.

### Process start and prior slices

Fork, handshake, scratch inject, path rewrite, tracked cwd, `SIGSYS` repair, shebang, `PT_INTERP` rewrite, and `/proc/self/exe` stay. After `PTRACE_EVENT_EXEC`, drop `CLOEXEC` records from the side table. Procfs will already have closed those fds. The remembered guest ELF path stays the loader-exec rule.

### Dirfd `openat` and `newfstatat`

Stop cancelling a relative path whose dirfd is not `AT_FDCWD`. Resolve with the start-directory rule, write the host path into scratch, and point the path register at the slot. Absolute paths still ignore dirfd.

A pipe, socket, or `anon_inode` dirfd with a relative path cancels with `-ENOTDIR`. A deleted file cancels with `-ENOENT`. A bad fd cancels with `-EBADF`. A reverse-map miss follows D5.

### `getcwd` and `fchdir`

`getcwd` (aarch64 17) is emulated. Write the tracked guest cwd plus NUL into the caller’s buffer and return the byte count including NUL, matching the kernel. A short buffer is `ERANGE`. A buffer pointer fault is `EFAULT`. The returned string is the guest cwd, never the host rootfs path.

`fchdir` (aarch64 50) has no path argument. On success, reverse-map the directory the fd names and store that guest path as cwd. If the reverse map misses, D5 applies. A failed `fchdir` leaves cwd unchanged.

`chdir` stays as the path slice implemented it: translate, and on success update tracked guest cwd. A relative `chdir` path resolves against the current guest cwd.

### `dup3` and `close_range`

aarch64 numbers: `dup3` 24, `close_range` 436, `dup` 23, `fcntl` 25, `close` 57.

The plan’s selftest cases include `dup3` then a relative open, and `close_range`. D4 chooses whether those calls pass through or update a virtual table. Either way, after `dup3(old, new)`, a relative open against `new` must see the same directory as `old`. After `close_range` closes a directory fd, a later relative open on that number is `EBADF`.

`dup`, `fcntl(F_DUPFD*)`, and `close` have the same coherence requirement even though the backlog title names `dup3` and `close_range`. Procfs already tracks them if D4-A is accepted.

On the recorded phone `close_range` is allowed. If a later device traps it, ADR 011 repair returns `-ENOSYS` unless D4 chooses emulation.

### `readlinkat`

Keep answering the loader-exec `/proc/.../exe` names with the remembered guest ELF path.

D6 chooses the rest: ordinary symlink targets, `/proc/self/cwd`, `/proc/self/fd/<n>`, and `/proc/<pid>/fd/<n>`.

A `readlinkat` result is not NUL-terminated. Truncate to the buffer size and return the byte count, matching the kernel.

### Hard links

When the guest calls `linkat`:

1. Resolve both names with `NoFollowLast`. A missing source is the kernel’s `ENOENT` after translation, or a cancel if the resolver already knows the miss.
2. Apply D2. If real `linkat` is attempted and succeeds, the guest sees a real hard link.
3. If the kernel returns `EACCES` or `EPERM`, or if D2 always emulates, create the guest-visible second name so both names share content. `stat` of either name reports the shared file’s type, a shared inode, and the updated link count.
4. Directory hard links stay `EPERM`, matching Linux.
5. Unlinking one name leaves the other name and its content. Unlinking the last name removes the file.
6. Renaming one name moves that name and keeps the other names intact.
7. `getdents64` follows D10.

`linkat` flags `AT_SYMLINK_FOLLOW` and `AT_EMPTY_PATH` follow D8 and the kernel’s usual errors when this slice does not add them.

Resolution of a later `openat` of either guest name must reach the shared content.

### Other path syscalls

D1 chooses the set. Until D1 is locked, the minimum this feature must still translate is every path argument of a syscall the hard-link exit handlers touch: `unlinkat`, `renameat`, `renameat2`, `newfstatat`, `fstat`, `statx`, and `getdents64`. `fstat` has no path; it uses the fd. `getdents64` uses the directory fd.

A path the guest cannot see must not create, delete, or stat the host file of the same name.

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

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `RuntimePath::resolve` | function | `backend-ptrace` | Existing cwd-relative resolve stays. |
| `RuntimePath::resolve_at` or equivalent | function | dirfd opens | Resolve `path` from an absolute guest start directory. No ptrace. |
| `RuntimePath::to_guest` or equivalent | function | reverse map | Host path in, guest path out, longest bind host prefix. |
| `Follow` | enum | caller | Unchanged. |

`oci-core` stays free of ptrace. Hard-link recognition that needs only the rootfs files may live here if D2 stores the form on disk. The tracer still owns procfs reads.

### `runtime-api`

No change. `RuntimeSpec` already has the fields this slice reads. Task #83 is a no-op unless a later lock adds a field.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | Path slice, `SIGSYS` repair, loader exec, and this VFS slice. |
| `procfs` | module | tracer | Existing `cwd` and `fd_path`, plus whatever D4 needs. Host-testable reads. |
| `syscalls` | module | tracer | Dirfd rewrite, `getcwd`, `fchdir`, hard-link calls, and the D1 set. |
| `tracer` | module | `exec` | Existing loop plus the new entry and exit handlers. |
| hard-link helper | module or functions | tracer | Host-testable bookkeeping for D2. No ptrace. |

`unsafe` remains denied outside `sys/`. `elf.rs` stays free of ptrace.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_vfs.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `oci-core`:

- A host path under the rootfs reverse-maps to the guest path.
- Longest bind host prefix wins.
- A host path outside the rootfs and binds is a miss.
- `resolve_at` of `hostname` from guest `/etc` finds the same file as `/etc/hostname`.
- `..` from a dirfd start still cannot climb above guest `/` or a bind root.
- Existing resolver tests still pass.

On every host, in `backend-ptrace`, with a scripted tracee:

- A relative `openat` with dirfd 5 is no longer `-ENOSYS`. The scripted procfs link reverse-maps, and the path register points at scratch.
- A pipe dirfd relative `openat` cancels with `-ENOTDIR`.
- A deleted-file dirfd cancels with `-ENOENT`.
- `getcwd` writes the tracked guest cwd, not a host path.
- A successful `fchdir` updates the cwd used by the next `AT_FDCWD` open.
- After a scripted `dup3`, a relative open against the new fd uses the same guest directory.
- `openat2` is still cancelled with `-ENOSYS`.
- `execveat` is still cancelled with `-ENOSYS`.
- `/proc/self/exe` still returns the remembered guest path.
- A trapped `rseq` is still repaired.
- Hard-link bookkeeping: two names share content; `stat` type and link count match D2; unlink of one name leaves the other.

On aarch64 hosts only, a real `exec` of a small guest:

- The path-slice containment check still holds.
- The guest opens a directory, opens a relative name against that fd, prints guest `getcwd` after `chdir`, `dup3`s the directory fd, and opens the relative name again.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_vfs.rs`. One test named `device_vfs`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_vfs -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` containing a known string and the guest D11 chooses. Bind host `/proc` at guest `/proc` so `/proc/self/fd` and `/proc/self/cwd` exist. Do not use `proot` or `--backend native`.
3. Call `PtraceBackend::exec`. The guest opens `/etc`, opens `hostname` relative to that fd, `chdir`s to `/etc`, writes `getcwd`, `dup3`s the directory fd, opens `hostname` against the duplicate, and exits 0. `getcwd` must be `/etc`.
4. A second `exec` creates a hard link, stats both names, unlinks one name, and reads the remaining name. Both stats must show a regular file and a link count of 2 before the unlink. After the unlink the remaining name must still hold the original bytes.
5. A third `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs.
6. If D12 adds `close_range`, the first or a fourth `exec` closes the directory fd with `close_range` and a later relative open of that number must observe `EBADF`.
7. Print `device.page_size`. Assert the results. Print enough to save.

The test needs neither network access nor a pulled image. Keep `device_path_slice`, `device_sigsys`, and `device_loader_exec` as regressions.

## Acceptance criteria

Host tests must cover at least the following.

1. **Reverse map:** rootfs and bind host paths become guest paths; a miss is reported.
2. **Dirfd:** relative `openat` against a directory fd opens the guest file; `AT_FDCWD` still uses tracked cwd; an absolute path still ignores dirfd.
3. **Bad dirfds:** pipe or socket `ENOTDIR`; deleted `ENOENT`; missing fd `EBADF`.
4. **Cwd:** `getcwd` returns the guest cwd; `fchdir` and `chdir` update it only on success.
5. **`dup3`:** a relative open against the duplicate fd sees the same directory.
6. **Hard links:** two names share content; `stat` shows the shared type and link count; unlink or rename of one name leaves the other.
7. **Containment:** a missing guest `/system/bin/sh` does not open the host binary. A D1 path syscall cannot name a host path outside the rootfs and binds.
8. **Prior slices:** `openat2` cancel, `/proc/self/exe`, loader rewrite, and trapped-call repair still hold.
9. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
10. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
11. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_vfs -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. `ptrace-sigsys` repairs Android traps. `ptrace-loader-exec` starts a dynamic guest. This feature is Phase 2 milestone 5 plus hard-link emulation. `ptrace-fake-root` adds virtual credentials. `ptrace-threads` adds clone. `ptrace-unix-sockets` adds `accept` repair, `SCM_RIGHTS`, and `openat2` emulation if a guest needs it. `cli-backend-select` lets `graft run --backend native` call this `exec`. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

Alpine `sh` and Debian `python3` are later gates. They need this slice. They may also need fake root, threads, and Unix sockets. D12 chooses whether this device test stops at the freestanding guest.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #82 | **Implement** reverse map and resolve-from-directory in `oci-core`, with host tests. |
| `runtime` | #83 | **No-op.** `RuntimeSpec` already has the fields this slice reads. |
| `backend` | #84 | **Implement** dirfd rewrite, `getcwd` / `fchdir`, fd bookkeeping, hard-link emulation, and the D1 syscalls in `backend-ptrace`. |
| `cli` | #85 | **Add** `device_vfs`. Leave `--backend native` rejected. |
| `verify` | #86 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #87 | **Update** README, add `docs/decisions/013-ptrace-vfs.md` and `docs/learn/ptrace-vfs.md`, refresh stale status lines in existing lessons. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-vfs.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [fd-and-cwd-tracking.md](../learn/fd-and-cwd-tracking.md) stays the concept note on procfs, dirfds, and guest cwd. The new lesson shows how Graft’s tracer uses that model.
- [virtual-filesystem-and-path-resolution.md](../learn/virtual-filesystem-and-path-resolution.md) is the prerequisite for guest versus host paths and for follow versus nofollow.
- [ptrace-path-slice.md](../learn/ptrace-path-slice.md) is the prerequisite for scratch rewrite and the `AT_FDCWD` cancel this feature lifts.
- [proot-backend.md](../learn/proot-backend.md) already describes `link2symlink`. The new lesson contrasts that form with whichever D2 lock is accepted.
- [ptrace-loader-exec.md](../learn/ptrace-loader-exec.md) is the prerequisite for `/proc/self/exe`, which this feature must leave intact.

Concepts the lesson should cover:

- Why `openat(dirfd, "name")` cannot be translated from the path string alone.
- Why `/proc/<tid>/fd/N` returns a host path, and why Graft reverse-maps it.
- Why pipes and deleted files are `ENOTDIR` and `ENOENT`.
- Why `getcwd` must return the guest cwd.
- Why `dup3` then a relative open is the coherence test.
- Why Android refuses `linkat`, and why a copy is not a hard link.
- How `stat` and `getdents64` hide the emulation form from the guest.
- Why `SCM_RIGHTS` is a later reason procfs stays authoritative.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the dirfd, `getcwd`, and hard-link checks.

The `docs` task also:

- Adds `docs/decisions/013-ptrace-vfs.md` with context, decision, alternatives considered, and consequences.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` and `oci-core` status rows.
- Updates stale status lines in `docs/learn/fd-and-cwd-tracking.md`, `docs/learn/virtual-filesystem-and-path-resolution.md`, `docs/learn/ptrace-path-slice.md`, `docs/learn/ptrace-loader-exec.md`, `docs/learn/scratch-memory.md`, `docs/learn/aarch64-ptrace-tracer.md`, and `docs/learn/graft-cli-and-runtime-backend.md`.

## Touchpoints

- Likely edits: `crates/oci-core/src/runtime_path.rs` and tests, `crates/oci-core/src/lib.rs`, `crates/backend-ptrace/src/syscalls.rs`, `src/tracer.rs`, `src/procfs.rs`, `src/lib.rs`, a hard-link helper, host tests, and new `crates/cli/tests/device_vfs.rs` plus a guest fixture.
- Docs edits: `README.md`, new `docs/decisions/013-ptrace-vfs.md`, new `docs/learn/ptrace-vfs.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: reverse-map, dirfd classification, and hard-link bookkeeping run on any host. Real `exec` runs on aarch64. Android hard-link refusal is observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- Relative `openat` or `newfstatat` with a dirfd other than `AT_FDCWD` returns `-ENOSYS`.
- `RuntimePath` has no reverse map and no resolve-from-directory entry.
- `getcwd`, `fchdir`, `dup3`, `close_range`, `linkat`, and ordinary `readlinkat` are not rewritten.
- `procfs::fd_path` exists and is unused by `exec`.
- Path slice, `SIGSYS` repair, and loader exec **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real dirfd exec needs an aarch64 host or the phone.
- The probe did not measure `linkat`, `getcwd`, or child `/proc/<tid>/fd` reads during `exec`. The device test is the first record of those on the phone.
- If child `/proc` is denied, Decision 4’s virtual-table fallback is incomplete until `dup` / `fcntl` / `close` are tracked. D4 and D7 name that fallback.
- A hard-link form that uses host absolute symlink targets can leak a host path through `readlink` unless D6 detranslates it.
- Extract and container copy may already have turned image hard links into independent copies. Runtime emulation does not restitch those copies.
- Alpine `sh` may still fail after this slice if it needs fake root, threads, or Unix sockets.
- A later guest `execve` that returns `EACCES` on the recorded phone still cannot start a second program, as ADR 012 records.
- One TID is still the rule. A guest that forks ends `exec` with an error until `ptrace-threads`.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- `getdents64` or `stat` patching that misses a backing name leaks the emulation to the guest.

## Out of scope

- Fake root, credential getters, sidecar stat uid/gid patch, `chown`, and `mknod` (`ptrace-fake-root`)
- Threads, clone, and `execve` from a non-leader (`ptrace-threads`)
- Unix sockets, `SCM_RIGHTS`, `accept` as `accept4`, and `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Private networking and System V shared memory (`ptrace-private-net`, `ptrace-sysv-shm`)
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- Restitching extract-time hard-link copies into shared inodes
- Marking `ptrace-vfs` implemented or ✅ in the backlog during spec

## Open decisions

Implementation waits for a lock on each item. The recommendation is the proposed contract if the user accepts it.

### D1. Which path syscalls this slice translates

The backlog title names dirfd, `chdir` / `getcwd`, `dup3` / `close_range`, and hard-link emulation. Decision 6 lists a longer path set. An untranslated `mkdirat("/tmp/x")` today would use the host path.

- **A.** Translate the Decision 6 path set this VFS needs: `openat`, `newfstatat`, `statx`, `fstat`, `faccessat`, `readlinkat`, `mkdirat`, `unlinkat`, `renameat`, `renameat2`, `symlinkat`, `linkat`, `fchmodat`, `utimensat`, `truncate`, `getcwd`, `chdir`, `fchdir`, and `getdents64`. Leave `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` for fake root unless a named test fails. Leave `faccessat2` and `fchmodat2` on the ADR 011 `SIGSYS` path. (Recommended.)
- **B.** Translate only what the backlog title and hard-link exit list require: dirfd `openat` / `newfstatat`, `getcwd` / `fchdir`, `linkat`, `unlinkat`, `renameat`, `renameat2`, `fstat`, `statx`, and `getdents64`. Other path syscalls stay untranslated.
- **C.** Also include `statfs`, `fstatfs`, `inotify_add_watch`, and the xattr path calls.

A stops the obvious host-path leak before Alpine. B is smaller and leaves `mkdirat` able to name a host path. C pulls later or unnamed work forward.

### D2. Hard-link on-disk form

Open decision 4 left this to the spec. Plan Decision 6 requires shared content and inode, a patched `stat`, and resolution through any name. Extract today copies on `EACCES` or `EPERM`, which does not share later writes.

- **A.** Try real `linkat`. On success, keep the kernel result. On `EACCES` or `EPERM`, emulate with proot-style backing files: one shared content file, guest names as symlinks to that file, `stat` / `getdents64` patched so the guest sees a regular file, a shared inode, and the link count. Resolution follows any guest name to the shared content. Guest `readlink` of an emulated name is answered as if the name were not a symlink. (Recommended.)
- **B.** Always emulate, even when the host allows `linkat`.
- **C.** On refusal, copy the file, matching extract. Names do not share later writes.
- **D.** Keep independent copies and replay writes to every name.

A matches Decision 6 when the kernel refuses `link`, and keeps real hard links when the filesystem allows them. B makes host and phone behavior identical and rewrites successful links. C and D fail the shared-content rule.

### D3. Procfs fallback when a child fd link cannot be read

Decision 4 says fall back to the virtual table. The virtual table is incomplete until D4 chooses how fds are recorded.

- **A.** Read procfs first. If the read fails, use the virtual table. If neither names a directory, return `ENOENT` for that relative open and record the miss. (Recommended.)
- **B.** If procfs cannot be read, make `PtraceBackend::exec` return an error and start no guest.
- **C.** Always use the virtual table and treat procfs as a debug check.

A matches Decision 4. B is stricter and fails closed on an OEM denial. C ignores the plan’s source of truth.

### D4. `dup3`, `close_range`, and the rest of the fd calls

Decision 4 says the kernel already tracks `dup`, `dup3`, `fcntl`, `close`, and `close_range`. The backlog still names `dup3` / `close_range`. The recorded phone allows `close_range`.

- **A.** Let allowed `dup`, `dup3`, `fcntl`, `close`, and `close_range` run. The next dirfd lookup re-reads procfs. Keep a side table only for `O_CLOEXEC` and directory-ness. If `close_range` traps, keep the ADR 011 `-ENOSYS` repair. (Recommended.)
- **B.** Intercept those calls and update a virtual table on every success, even when procfs works.
- **C.** Same as A, and if `close_range` traps, emulate it by closing the span in the tracer.

A matches Decision 4 and the recorded phone. B duplicates kernel state. C helps a device that traps `close_range`; this recorded phone does not.

### D5. Reverse-map miss

An inherited stdio fd or a host pts bind can name a path outside the rootfs.

- **A.** A relative open against an fd whose host path does not reverse-map returns `ENOENT`. `fchdir` of that fd returns `ENOENT`. Do not show the host path to the guest. (Recommended.)
- **B.** If the host path is a bind host, reverse-map it. Any other miss passes the host path through to the kernel.
- **C.** Treat a miss as the guest path `/`.

A keeps containment. B can leak a host path. C invents a directory the guest did not open.

### D6. Ordinary `readlinkat`

Loader-exec already answers the `/proc/.../exe` names. Decision 6 also detranslates `/proc/self/cwd` and `/proc/self/fd/*`. A D2-A symlink can contain a host path.

- **A.** Rewrite ordinary `readlinkat` paths. Detranslate a result that is a host path under the rootfs or a bind, including `/proc/self/cwd`, `/proc/self/fd/<n>`, and a D2 backing target. Leave a relative symlink target unchanged. Keep the exe-name answers. (Recommended.)
- **B.** Only detranslate `/proc/self/cwd` and `/proc/self/fd/*`. Ordinary symlink `readlinkat` stays a translated path with a raw kernel result.
- **C.** Leave ordinary `readlinkat` untranslated until a named guest test fails.

A matches Decision 6. B can leak a host path from a D2 symlink. C leaves `readlink` of a guest path able to name a host file.

### D7. Virtual table contents if procfs works

Decision 4 lists guest cwd, guest exe, `O_CLOEXEC`, and directory fds.

- **A.** Store exactly those. On successful `execve`, drop `CLOEXEC` entries. Directory-ness is recorded when the guest opens a directory, and can be re-checked with `fstat` of the fd if needed. (Recommended.)
- **B.** Store a full guest path for every fd the tracer sees opened.

A matches Decision 4. B is the fallback table D3-A needs anyway if procfs fails; building it always is D4-B.

### D8. Empty path and `AT_EMPTY_PATH`

Path-slice `read_path` returns `ENOENT` for an empty path. libc and some guests use `openat(fd, "", AT_EMPTY_PATH)` to reopen an fd.

- **A.** Empty path without `AT_EMPTY_PATH` stays `ENOENT`. Empty path with `AT_EMPTY_PATH` operates on the dirfd and does not walk a guest path. The same rule applies to `fstatat` with `AT_EMPTY_PATH`. (Recommended.)
- **B.** Keep cancelling every empty path with `ENOENT`.

A matches the kernel. B can break a guest that reopens an fd that way.

### D9. `stat` inode and device for an emulated link

Decision 6 says `stat` reports the shared file’s type, inode, and link count.

- **A.** For an emulated link, report the backing file’s `st_ino` and `st_dev`, the shared type, and `st_nlink` equal to the number of guest names. (Recommended.)
- **B.** Report the symlink’s own inode and only patch type and `st_nlink`.

A matches Decision 6. B lets a guest see two inodes for one file.

### D10. `getdents64` and backing names

Decision 6 says hide emulation bookkeeping entries and report the shared file’s type.

- **A.** Hide backing names from `getdents64`. Report each guest name as the shared file’s type. (Recommended.)
- **B.** Patch type only. Leave backing names visible.

A matches Decision 6. B leaks `.l2s.`-style names, or whatever prefix D2 uses, into `ls`.

### D11. Device-test fixture

- **A.** Check in a freestanding static aarch64 guest, in the path-slice style. No network. (Recommended.)
- **B.** Reuse the loader-exec dynamic musl guest.
- **C.** Pull Alpine and run `sh`.

A keeps the device test offline and isolates VFS from the loader. B also proves dirfd after a dynamic start. C is a later Phase 2 gate and needs network.

### D12. How far the device test goes

- **A.** Dirfd relative open, `getcwd` after `chdir`, `dup3` then relative open, hard link plus unlink of one name, and static containment. Add `close_range` to that guest. (Recommended.)
- **B.** Same as A, and also start the loader-exec dynamic guest for the dirfd checks.
- **C.** Alpine `sh` as the device proof.

A matches earlier slice proofs. B is wider and still offline if the musl fixtures stay checked in. C needs a pulled image and later slices.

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

- Lift the dirfd `-ENOSYS` cancel, reverse-map `/proc/<tid>/fd`, return guest `getcwd`, and keep directory fds coherent across `dup3` and `close_range`.
- Emulate hard links so two guest names share content; the on-disk form is open decision D2.
- `oci-core` gains reverse-map and resolve-from-directory. `runtime-api` stays unchanged. `--backend native` stays rejected.
- Open decisions D1–D12 must be locked before implementation. Guest-visible choices include the path-syscall set, the hard-link form, procfs fallback, and `readlinkat` detranslation.
- The docs task writes `docs/learn/ptrace-vfs.md`. Phone proof is ignored `device_vfs`. `ptrace-private-net` and `ptrace-sysv-shm` stay out of this spec.
