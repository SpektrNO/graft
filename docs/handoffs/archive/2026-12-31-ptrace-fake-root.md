# Handoff: Virtual uid 0, sidecar stat patch, and chown / mknod emulation

**Status:** done  
**Created:** 2026-12-31  
**Design agent:** spec complete  
**Developer agent:** implementation complete

The parent issue currently points Spec at `README.md`. The `ptrace-fake-root` row in [docs/feature-backlog.md](../feature-backlog.md) is authoritative: "Virtual uid 0, sidecar stat patch, `chown` / `mknod` emulation". The implementable contract is this handoff, plus the design sources named below.

`PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those. It rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, repairs Android seccomp `SIGSYS`, and answers `/proc/self/exe`. Credential getters still return the app user. A trapped `setuid` still returns `-EPERM` with no virtual-cred update. `newfstatat`, `fstat`, and `statx` still report the real owner. `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` still pass through, so a guest path can name a host file. `RuntimeSpec.fake_root` and `RuntimeSpec.meta_db` are unused. `--backend native` is rejected.

The skill’s canonical branch is `feature/ptrace-fake-root`. This spec PR uses `cursor/ptrace-fake-root-spec`.

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, D7 A, D8 A, D9 A, D10 A, D11 A, D12 A, and D13 A on 2026-12-31. Those choices are locked below. No open decisions remain. The decision record is [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md).

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-fake-root` |
| Parent issue | #88 — https://github.com/SpektrNO/graft/issues/88 |
| Open tasks | None. Spec #89, `oci` (#90), `runtime` (#91), `backend` (#92), `cli` (#93), `verify` (#94), and `docs` (#95) are done. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. Parent feature: #88. The parent issue stays open until implementation lands.

## Intent

After this feature, a guest under `PtraceBackend::exec` with `fake_root` set sees virtual uid 0, reads sidecar ownership from `stat`, and can `chown` or `mknod` even when the app UID cannot apply those changes on the host filesystem.

## Goal

Prove virtual credentials and sidecar metadata on a phone before threads and Unix sockets. Alpine `apk`, Debian `dpkg`, and many package scripts assume they are root, `chown` extracted files, create device nodes, and `stat` owner 0. Phase 1 used `proot -0` for credential presentation. Extract already records uid, gid, mode, and skipped device nodes in sidecar v1. This slice is Phase 2 milestone 6. ADR 013 D1 left `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` here.

## Scope

In scope for this feature:

- Load sidecar v1 from `RuntimeSpec.meta_db` when present, in `oci-core`, with no ptrace.
- Present virtual credentials when `fake_root` is set (plan Section 5.4).
- Patch `newfstatat`, `fstat`, and `statx` exit buffers from the sidecar after the existing hard-link patch.
- Translate `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs`. Emulate `chown` and `mknod` when the real call fails with `EPERM` or `EACCES`.
- Keep sidecar records consistent across create, unlink, rename, chmod, chown, and mknod, according to the locked D11 choice.
- Host tests, an ignored device test that calls the backend directly, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-vfs`, `ptrace-fake-root`, `ptrace-threads`, `ptrace-unix-sockets`, and `cli-backend-select`, and the Phase 2 gate
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decision 6, Sections 4.2, 5.4, and 5.5, and Phase 2 milestone 6
- [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md), [docs/decisions/003-oci-runtime-spec.md](../decisions/003-oci-runtime-spec.md), [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md), and [docs/decisions/013-ptrace-vfs.md](../decisions/013-ptrace-vfs.md)
- [docs/learn/fake-root-and-sidecar-metadata.md](../learn/fake-root-and-sidecar-metadata.md), [docs/learn/layer-extract-and-whiteouts.md](../learn/layer-extract-and-whiteouts.md), [docs/learn/ptrace-vfs.md](../learn/ptrace-vfs.md), [docs/learn/ptrace-sigsys.md](../learn/ptrace-sigsys.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The recorded phone probe below

## Gates and the recorded phone probe

The loader-exec handoff recorded this `graft selftest --probe` result. Every required check passed. This spec does not invent additional probe results. The assignment for this spec reported that `device_vfs` passed after PR 183.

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
- `setuid` is trapped with `SIGSYS`. ADR 011 currently repairs that trap as `-EPERM`.
- `setresuid` is allowed on this phone and returned `0` for the probe’s arguments. A later device can still trap it.
- The other credential setters, `getuid` and its relatives, `capget`, `capset`, `fchownat`, `mknodat`, and `statfs` were not probe candidates. This spec does not claim a trap result for them.
- This recorded phone is 4 KB. `ops-device-matrix` still collects a 16 KB device.

The probe does not record whether this phone’s app UID can `chown` or `mknod` inside Termux private storage. Extract already records ownership when `chown` fails and skips device nodes. This feature tries the real call and emulates when the kernel returns `EPERM` or `EACCES`.

## Requirements from the design plan

These are given and are not open:

1. Phase 2 milestone 6 is fake root, sidecar stat patch, and `chown` / `mknod` emulation (Section 7).
2. When `fake_root` is set, credential getters return the virtual ids. Initially those ids are 0 (Section 5.4).
3. Credential setters that Android traps are completed in the `SIGSYS` handler: update virtual creds and return 0. The real credentials do not change (Section 5.4). ADR 011 currently returns `-EPERM` for a trapped `setuid` and left the virtual-cred update to this feature.
4. `setresuid` may run as a normal syscall. Handle both the syscall path and the `SIGSYS` path (Section 5.4).
5. `capget` reports a fake full set when `fake_root` is set. `capset` returns 0 in virtual state and does not change the real credentials (Decision 6).
6. `fchownat` updates the sidecar and returns 0 when the real call fails with `EPERM` (Section 5.4). Treat `EACCES` the same way extract treats a refused hard link.
7. `newfstatat`, `fstat`, and `statx` exit buffers are patched from the sidecar. A path with no record defaults to `0:0` (Section 5.4).
8. Do not patch host bind mounts that are intentionally the real Termux files unless the bind is marked `fake_root` (Section 5.4). `BindMount` has no such marker today.
9. `mknodat` records the node in the sidecar if the real call fails. The device node does not have to exist as a real host device (Decision 6).
10. Sidecar v1 bytes stay as ADR 002 locked them. Runtime updates rewrite that same format atomically.
11. Sidecar guest paths are relative, with `/` separators and no leading slash. The empty path is the rootfs directory.
12. Extract already recorded inode uid/gid/mode for created nodes, including skipped FIFOs, and kind-2 records for skipped character and block devices. Sockets were not recorded.
13. Container preparation copies the sidecar independently. Phase 2 may update that container copy.
14. `openat2` stays cancelled with `-ENOSYS`. Emulation stays with `ptrace-unix-sockets`.
15. `execveat` stays cancelled with `-ENOSYS`.
16. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`. `oci-core` stays free of ptrace.
17. The native backend is a compatibility shim. Do not describe Graft as a security sandbox or as real root.
18. `--backend native` stays rejected until `cli-backend-select`.
19. `ptrace-private-net` and `ptrace-sysv-shm` start after Phase 2 exit and `cli-backend-select`. They are out of this spec.
20. Seccomp acceleration stays off until native exit tests pass.
21. One TID. An unexpected extra process or thread still ends `exec` with an error until `ptrace-threads`.
22. Repair Decision 6 stubs only on `SIGSYS`. An allowed call keeps the kernel result, except D2 A intercepts an allowed credential setter when `fake_root` is set.
23. Hard-link emulation, dirfd resolution, and guest `getcwd` stay as ADR 013 implemented them. Fake-root `stat` patching runs after the hard-link `stat` patch.

## Established behavior

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, `tui`, and `selftest --probe`. `--backend native` is rejected as not available yet.
2. `RuntimeSpec` already carries `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, and `meta_db`. `BindMount` is `{ host, guest }` with no fake-root marker. `RunOptions.fake_root` defaults to `true`. `graft run` fills both fields and starts `ProotBackend`, which uses `-0` and ignores `meta_db`.
3. `oci_core::read_sidecar` decodes v1. `write_sidecar_atomic` is crate-private. Container preparation already replaces records for `etc/resolv.conf` and `etc/hosts`.
4. `PtraceBackend::exec` ignores `spec.fake_root` and `spec.meta_db`. Spec checks still cover missing rootfs, empty argv, non-absolute cwd, and a missing bind host.
5. `classify_entry` rewrites the ADR 013 D1 A path set. `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` pass through. Credential getters and `capget` / `capset` pass through. `setresuid` is allowed on the recorded phone and is not in the named repair table.
6. Trapped credential setters currently return `-EPERM` with no virtual-cred update. `setresuid` is unlisted, so a later trap would become `-ENOSYS`.
7. `fstat`, `newfstatat`, and `statx` already patch emulated hard links: backing inode and device, regular-file type, and link count. They do not patch uid, gid, or sidecar mode.
8. Extract does not create character or block devices. A kind-2 path is absent from the rootfs unless a later bind or mknod created a node.
9. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host. `device_vfs` sets `fake_root: false` and `meta_db: None`.
10. Earlier features passed `verify` on host tests and recorded phone checks as manual when a phone run was required.

## Locked prior decisions

Do not reopen these:

- Device test only. `graft run --backend native` stays rejected until `cli-backend-select`.
- Scratch is remote `mmap` rewrite and replay. Stack scratch is not the default.
- `openat2` stays cancelled with `-ENOSYS`.
- `execveat` stays cancelled with `-ENOSYS`.
- Repair unnamed traps only on `SIGSYS`, except the allowed credential setters this feature must intercept under D2.
- One TID. Threads stay with `ptrace-threads`.
- Sidecar v1 bytes stay as ADR 002 locked them.
- Hard-link backing files stay `.graft-hl.` names. Fake root does not change that form.
- Path-slice, `SIGSYS` repair, loader exec, and the VFS slice stay.

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `oci-core`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `read_sidecar` | function | backend, tests | Existing v1 decoder. |
| sidecar index | type or functions | fake-root lookup and updates | Load records, look up by guest path (last record wins), replace or remove a path, write atomically. No ptrace. |
| `SidecarRecord` | enum | sidecar | Existing `Inode` and `Device` variants. |
| `RuntimePath::to_guest` | function | `fstat` lookup | Existing reverse map. The sidecar key is the guest path with the leading slash removed. |

`oci-core` stays free of ptrace. The tracer owns procfs reads and the virtual credential table.

### `runtime-api`

No change. `RuntimeSpec.fake_root` and `RuntimeSpec.meta_db` already exist. D5 A leaves `BindMount` unchanged. Task #91 is a no-op.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `PtraceBackend::exec` | `RuntimeBackend` | tests, later CLI | VFS slice plus this identity slice. |
| virtual creds | module or session state | getters and setters | Host-testable uid/gid/groups/fsids. No ptrace. |
| `syscalls` | module | tracer | Identity numbers, leftover path syscalls, and the D1 set. |
| `seccomp` | module | `SIGSYS` | Trapped setters become virtual success when `fake_root` is set. |
| `tracer` | module | `exec` | Existing loop plus identity, sidecar patch, chown, mknod, and statfs handlers. |

`unsafe` remains denied outside `sys/`. `elf.rs` stays free of ptrace.

### `graft` (cli)

No parser change. Add `crates/cli/tests/device_fake_root.rs`. `--backend native` stays rejected.

### Other crates

| Crate | This feature |
|-------|----------------|
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image pull, or network.

On every host, in `oci-core`:

- A v1 sidecar round-trips through the new index.
- Lookup of `etc/hostname` returns the recorded uid, gid, and mode.
- The last record for a path wins.
- An atomic rewrite replaces one path and leaves the others.
- A kind-2 device record keeps type, major, and minor.
- Existing extract and container sidecar tests still pass.

On every host, in `backend-ptrace`, with a scripted tracee:

- With `fake_root` true, `getuid` returns 0 and does not run the real call.
- With `fake_root` false, `getuid` passes through.
- A trapped `setuid` updates virtual creds and returns 0 when `fake_root` is true. It stays `-EPERM` when `fake_root` is false.
- An allowed `setresuid` is cancelled, virtual creds update, and real credentials stay the app user (D2 A).
- `newfstatat` of a sidecar path patches uid, gid, and mode (D3 A). A missing record defaults to `0:0` (D4 A).
- A bind path keeps the kernel owner (D5 A).
- Failed `fchownat` with `EPERM` updates the sidecar and returns 0 to the guest.
- Failed `mknodat` writes a sidecar record and creates a placeholder file (D6 A).
- `statfs` of an absolute guest path is no longer a pass-through of the host path.
- `openat2` is still cancelled with `-ENOSYS`.
- `execveat` is still cancelled with `-ENOSYS`.
- `/proc/self/exe` still returns the remembered guest path.
- A trapped `rseq` is still repaired.
- Hard-link `stat` still reports a regular file, then fake-root uid/gid patching applies.

On aarch64 hosts only, a real `exec` of a small guest:

- The path-slice containment check still holds.
- With `fake_root` true, the guest sees uid 0, stats a sidecar-owned file, `chown`s it, and `mknod`s a character device.

Because the development machine is x86_64, `verify` also type-checks:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

The Android check of `backend-ptrace` needs the NDK C compiler because the crate depends on `oci-core`.

## Device test

File: `crates/cli/tests/device_fake_root.rs`. One test named `device_fake_root`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_fake_root -- --ignored --nocapture
```

Steps inside the test (D12 A):

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Create a temporary rootfs with `/etc/hostname` and the checked-in freestanding static guest. Write a v1 sidecar that records `etc/hostname` as uid 0, gid 0, mode `0o644`. Bind host `/proc` at guest `/proc`. Set `fake_root: true` and `meta_db` to that sidecar. Do not use `proot` or `--backend native`.
3. Call `PtraceBackend::exec`. The guest prints `getuid`, stats `/etc/hostname`, `chown`s that file to uid 0, stats it again, `mknod`s a character device, stats that node, and exits 0. `getuid` must be 0. Both stats of `/etc/hostname` must show owner `0:0`. The device stat must show a character device.
4. A second `exec` runs the existing path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs. A `statfs` or `chown` of that same missing guest path must also observe `ENOENT`, never a host result.
5. Print `device.page_size`. Assert the results. Print enough to save.

The test needs neither network access nor a pulled image. Keep `device_path_slice`, `device_sigsys`, `device_loader_exec`, and `device_vfs` as regressions.

## Acceptance criteria

Host tests must cover at least the following.

1. **Virtual ids:** with `fake_root` true, getters return the virtual ids, initially 0. With `fake_root` false, getters return the kernel ids.
2. **Setters:** a trapped setter with `fake_root` true updates virtual creds and returns 0. Real process credentials stay the app user. Allowed setters are cancelled and take the same virtual update (D2 A). Kernel-like permission checks apply against virtual creds (D8 A).
3. **Capabilities:** while virtual euid is 0, `capget` reports a full set. After a virtual drop from 0, it reports an empty set. `capset` returns 0 and does not change real capabilities (D13 A).
4. **Stat patch:** `newfstatat`, `fstat`, and `statx` show sidecar uid/gid/mode (D3 A), default `0:0` when no record exists (D4 A), and leave bind stats unpatched (D5 A). Hard-link type and link count still hold.
5. **chown:** paths are translated. A refused rootfs `chown` updates the sidecar and returns 0. A later `stat` shows the new owner.
6. **mknod:** paths are translated. A refused rootfs `mknod` writes a sidecar record and a placeholder file (D6 A). A later `stat` shows the recorded type.
7. **statfs:** `statfs` is translated and `fstatfs` uses the fd. Kernel filesystem stats stay (D7 A). An untranslated guest path cannot name a host filesystem.
8. **Sidecar keys:** create, unlink, rename, chmod, chown, and mknod update the sidecar (D11 A).
9. **Containment:** a missing guest `/system/bin/sh` does not open, stat, chown, or statfs the host binary or filesystem.
10. **Prior slices:** dirfd rewrite, `getcwd`, hard links, `openat2` cancel, `/proc/self/exe`, loader rewrite, and trapped-call repair still hold.
11. **CLI:** `--backend native` is still rejected; `graft run` still uses `proot`.
12. **Boundaries:** `oci-core` stays free of ptrace. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `runtime-api` is unchanged.
13. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. Device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_fake_root -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` measured the phone. `ptrace-path-slice` proved rootfs translation for one static guest. `ptrace-sigsys` repairs Android traps. `ptrace-loader-exec` starts a dynamic guest. `ptrace-vfs` added dirfd resolution, guest cwd, and hard links. This feature is Phase 2 milestone 6. `ptrace-threads` adds clone. `ptrace-unix-sockets` adds `accept` repair, `SCM_RIGHTS`, and `openat2` emulation if a guest needs it. `cli-backend-select` lets `graft run --backend native` call this `exec`. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

Alpine `sh` and Debian `python3` are later gates. They need this slice. They may also need threads and Unix sockets. D12 A stops this device test at the freestanding guest.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #90 | **Implement** sidecar index, lookup, and atomic runtime updates in `oci-core`, with host tests. |
| `runtime` | #91 | **No-op.** `RuntimeSpec` already has `fake_root` and `meta_db`. D5 A leaves `BindMount` unchanged. |
| `backend` | #92 | **Implement** virtual creds, sidecar `stat` patch, leftover path translation, `chown` / `mknod` emulation, and `statfs` in `backend-ptrace`. |
| `cli` | #93 | **Add** `device_fake_root`. Leave `--backend native` rejected. |
| `verify` | #94 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual. |
| `docs` | #95 | **Update** README and `docs/learn/ptrace-fake-root.md`, refresh stale status lines in existing lessons, and keep `docs/decisions/014-ptrace-fake-root.md` aligned with the implementation. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-fake-root.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [fake-root-and-sidecar-metadata.md](../learn/fake-root-and-sidecar-metadata.md) stays the concept note. The new lesson shows how Graft’s tracer uses that model.
- [layer-extract-and-whiteouts.md](../learn/layer-extract-and-whiteouts.md) is the prerequisite for sidecar v1.
- [ptrace-vfs.md](../learn/ptrace-vfs.md) is the prerequisite for reverse-map `stat` lookup and the leftover path syscalls.
- [ptrace-sigsys.md](../learn/ptrace-sigsys.md) is the prerequisite for trapped `setuid`.
- [proot-backend.md](../learn/proot-backend.md) already describes `proot -0`. The new lesson contrasts that form with sidecar patching.

Concepts the lesson should cover:

- Why the app user cannot become real root, and why fake root is presentation only.
- Why `stat` of a rootfs file would otherwise show the app UID.
- Why sidecar v1 exists, and why a missing record defaults to `0:0`.
- Why bind mounts keep host metadata unless marked.
- Why `setresuid` must be handled even when the phone allows it.
- Why `chown` can succeed for the guest after `EPERM`.
- Why extract skipped device nodes, and how runtime `mknod` records them.
- Why `statfs` still needs path translation even when the filesystem stats stay real.

Include host examples that run with `sh`, `python3`, or `rustc`, and one phone exercise that runs the device test and explains the uid, `stat`, `chown`, and `mknod` checks.

The `docs` task also:

- Keeps `docs/decisions/014-ptrace-fake-root.md` aligned with the implementation.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` and `oci-core` status rows.
- Updates stale status lines in `docs/learn/fake-root-and-sidecar-metadata.md`, `docs/learn/ptrace-vfs.md`, `docs/learn/ptrace-sigsys.md`, `docs/learn/graft-cli-and-runtime-backend.md`, and `docs/learn/README.md`.

## Touchpoints

- Likely edits: `crates/oci-core/src/extract.rs` and `lib.rs`, a sidecar index, `crates/backend-ptrace/src/syscalls.rs`, `src/tracer.rs`, `src/seccomp.rs`, `src/lib.rs`, a credentials helper, host tests, and new `crates/cli/tests/device_fake_root.rs` plus a guest fixture.
- Docs edits: `README.md`, `docs/decisions/014-ptrace-fake-root.md`, new `docs/learn/ptrace-fake-root.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: sidecar index, virtual creds, and scripted `stat` / `chown` / `mknod` run on any host. Real `exec` runs on aarch64. Android `chown` and `mknod` refusal is observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `fake_root` and `meta_db` are unused by `PtraceBackend::exec`.
- Credential getters return the app user. A trapped `setuid` returns `-EPERM`.
- `stat` reports the real owner. Sidecar records are not read at runtime.
- `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` are not rewritten.
- Path slice, `SIGSYS` repair, loader exec, and VFS **are** implemented.
- `--backend native` is rejected.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, detached containers, and `graft selftest --probe` **are** implemented.

## Risks

- The x86_64 development machine type-checks aarch64 tracer code and runs the scripted tests. Real fake-root exec needs an aarch64 host or the phone.
- The probe did not measure `chown`, `mknod`, `getuid`, or child `stat` during `exec`. The device test is the first record of those on the phone.
- An allowed `setresuid` that is left to the kernel can change the real credentials of the tracee. D2 A cancels that call and updates virtual creds only.
- Extract left kind-2 device paths absent from disk. D6 A creates a placeholder so `stat` can succeed.
- `fstat` of an emulated hard link may name the `.graft-hl.` backing file. Sidecar lookup must use a guest name, or the patch misses.
- A sidecar rewrite that is not atomic can leave `meta_db` unreadable for the next start.
- Alpine `sh` may still fail after this slice if it needs threads or Unix sockets.
- A later guest `execve` that returns `EACCES` on the recorded phone still cannot start a second program, as ADR 012 records.
- One TID is still the rule. A guest that forks ends `exec` with an error until `ptrace-threads`.
- `ops-android-build` is not done, so a phone run uses a native Termux build.
- `getdents64` of `/dev` will not list sidecar-only device nodes unless D6 creates placeholders.

## Out of scope

- Threads, clone, and `execve` from a non-leader (`ptrace-threads`)
- Unix sockets, `SCM_RIGHTS`, `accept` as `accept4`, and `openat2` emulation (`ptrace-unix-sockets`)
- `--backend native` (`cli-backend-select`)
- Private networking and System V shared memory (`ptrace-private-net`, `ptrace-sysv-shm`)
- Seccomp acceleration
- Play Store Termux `/system/bin/linker64` trampoline
- A userspace ELF mapper for 16 KB `ENOEXEC`
- Changing sidecar v1 bytes
- Restitching extract-time hard-link copies into shared inodes
- Marking `ptrace-fake-root` implemented or ✅ in the backlog during spec

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller invokes `PtraceBackend::exec` with a `RuntimeSpec`. A running guest issues a credential call, `capget` / `capset`, a `stat` family call, `chown`, `mknod`, or `statfs`. |
| Inputs | `RuntimeSpec` fields, including `fake_root` and `meta_db`. `graft run` does not select this backend yet. |
| Outputs | The guest's exit status, or an error string. Guest stdio is inherited. Sidecar updates, when enabled, rewrite `meta_db`. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual. |

### Supported hosts

- `exec` runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android`.
- On any other target, `exec` returns `backend-ptrace needs an aarch64 Linux or Android host`.
- Host tests of sidecar index, virtual creds, and scripted syscall handling run on every architecture.
- Real tracer tests of `exec` run on aarch64 hosts only.

### Spec checks before tracing

Unchanged from VFS, plus D10 A: a present but unreadable `meta_db` fails `exec`. `meta_db: None` with `fake_root` true still starts the guest. Missing rootfs, empty argv, non-absolute cwd, a missing bind host, or an unclassifiable entrypoint still make `exec` return an error and start no guest.

### Process start and prior slices

Fork, handshake, scratch inject, path rewrite, tracked cwd, hard links, `SIGSYS` repair, shebang, `PT_INTERP` rewrite, and `/proc/self/exe` stay. When `meta_db` is `Some`, load the sidecar index (D10 A). Initialize virtual creds to 0 when `fake_root` is true. When `meta_db` is `None` and `fake_root` is true, keep sidecar updates in memory only.

### Credential getters

aarch64 numbers: `getuid` 174, `geteuid` 175, `getgid` 176, `getegid` 177, `getresuid` 148, `getresgid` 150, `getgroups` 158.

When `fake_root` is true, cancel these calls and write the virtual result. `getresuid` and `getresgid` write three ids. `getgroups` writes the virtual list and returns the count. A buffer fault is `EFAULT`. When `fake_root` is false, let the kernel run.

Initial virtual state: uid, euid, suid, gid, egid, and sgid are 0. `getgroups` returns one entry, 0. `fsuid` and `fsgid` start at 0.

### Credential setters

aarch64 numbers: `setregid` 143, `setgid` 144, `setreuid` 145, `setuid` 146, `setresuid` 147, `setresgid` 149, `setfsuid` 151, `setfsgid` 152, `setgroups` 159.

When `fake_root` is false, keep ADR 011: a trap returns `-EPERM`, and an allowed call keeps the kernel result.

When `fake_root` is true:

- A trapped setter is completed in the `SIGSYS` handler: apply D8 A, update virtual creds, return 0 or the D8 A errno.
- An allowed setter is cancelled, takes the same virtual update, and returns 0 or the D8 A errno (D2 A). Real credentials stay the app user.
- `setfsuid` and `setfsgid` return the previous virtual fs id, matching Linux.
- `-1` in a `setreuid` / `setresuid` argument leaves that id unchanged, matching Linux.

### Capabilities

aarch64 numbers: `capget` 90, `capset` 91. D13 A: while virtual euid is 0, `capget` reports a full permitted, effective, and inheritable set for the header version the guest asked for. After a virtual drop from 0, report an empty set. `capset` returns 0 and does not change real capabilities.

### Stat patch

Keep the VFS rewrite of `newfstatat`, `statx`, and `fstat`. On a successful exit, first apply the hard-link patch, then the fake-root patch when `fake_root` is true.

Lookup:

1. Reverse-map the host path to a guest path. For `fstat`, reverse-map `/proc/<tid>/fd/<n>`.
2. If that host path is a `.graft-hl.` backing file or an emulated guest name, look up a guest name that points at the shared content.
3. Strip the leading slash to form the sidecar key.
4. If the reverse map lands on a bind, leave kernel uid, gid, and mode (D5 A).
5. If a sidecar record exists, patch uid, gid, and mode (D3 A). A kind-2 record also patches file type and `st_rdev` from major and minor.
6. If no record exists, set uid 0 and gid 0 and keep kernel mode and type (D4 A).

`fstat` of a pipe, socket, or other fd with no path keeps the kernel result.

Compose with hard links: inode, device, type, and `st_nlink` stay the ADR 013 values, then uid/gid/mode are patched.

### chown

aarch64 numbers: `fchownat` 54, `fchown` 55. `chown` and `lchown` are not aarch64 syscalls.

Translate `fchownat` with `NoFollowLast`, or follow when `AT_SYMLINK_NOFOLLOW` is clear. `fchown` uses the fd. Try the real call on the translated host path.

When `fake_root` is true and the path is in the rootfs:

- Success: update the sidecar uid/gid (D11 A) and return 0.
- `EPERM` or `EACCES`: update the sidecar and return 0. Keep the existing mode, or the kernel mode if no record existed.
- Other errors stay the kernel errors.

A bind path keeps the kernel result after translation. Do not fake a successful `chown` of a host bind.

When `fake_root` is false, D9 A still translates the path and returns the kernel result. Identity and `stat` pass through. The sidecar is not written.

`-1` for uid or gid means leave that id unchanged.

### mknod

aarch64 number: `mknodat` 33. Translate the path with `NoFollowLast`. Try the real call.

When `fake_root` is true and the path is in the rootfs, a `EPERM` or `EACCES` follows D6 A: write a sidecar record and create a placeholder regular file so the guest path exists. Character and block devices are kind 2. FIFOs are inode records; create the FIFO with `mkfifo` when the host allows it, matching extract. A later `stat` of a kind-2 placeholder reports the recorded type and `st_rdev`. `unlinkat` removes the placeholder and the sidecar record.

When the real `mknodat` succeeds, still record the sidecar node (D11 A) so a later `stat` can show the guest owner.

A bind path keeps the kernel result after translation.

### statfs

aarch64 numbers: `statfs` 43, `fstatfs` 44. D7 A translates the `statfs` path, lets `fstatfs` use the fd, and keeps the kernel filesystem stats. Do not fake `f_type` unless a later named test fails.

### Sidecar bookkeeping

D11 A:

- Successful `mkdirat`, `openat` create, `symlinkat`, and successful `mknodat` append an inode or device record using the current virtual uid/gid and the resulting mode.
- `unlinkat` removes the record for that guest path. Removing one hard-link name leaves the other names’ records.
- `renameat` and `renameat2` move the record to the new guest path. `RENAME_EXCHANGE` swaps the two records.
- `fchmodat` and a successful kernel `chmod` update the sidecar mode (D3 A).
- Writes are atomic: temp file, then rename, same as extract.

Sidecar keys use the guest path after resolution, not the host path.

### Exit status of `exec`

| Outcome | Result |
|---------|--------|
| Guest exited | `Ok(status)` with the guest's exit code, or `128 + signal` if it was killed |
| Spec or host error | `Err(...)` |
| Tracer failure, failed scratch `mmap`, unexpected thread, unreadable `SIGSYS` siginfo, unreadable required sidecar | `Err(...)`, guest killed and reaped |

`graft run` is unchanged, so CLI exit 125 rules do not apply to this slice yet.

## Locked decisions

The user accepted these on 2026-12-31. Implement them as written. See [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md).

- **D1. Which calls this slice handles (option A).** Handle identity getters and setters, `capget` / `capset`, sidecar `stat` patch on `newfstatat` / `fstat` / `statx`, translate and emulate `fchownat` / `fchown` / `mknodat`, and translate `statfs` / `fstatfs`. Keep sidecar keys consistent under D11 A. Leave `inotify_add_watch` and `fchmod` unless a named test fails. Leave `faccessat2` and `fchmodat2` on the ADR 011 `SIGSYS` path.
- **D2. Allowed credential setters, including `setresuid` (option A).** Never let a setter change real credentials. Cancel an allowed setter, update virtual creds, and return 0. Use the same virtual update on the `SIGSYS` path.
- **D3. Which `stat` fields the sidecar patches (option A).** Patch uid, gid, and mode. A kind-2 record also patches file type and `st_rdev`. Keep inode, size, and times from the kernel after the hard-link patch.
- **D4. `stat` of a rootfs path with no sidecar record (option A).** Default uid 0 and gid 0. Keep kernel mode and type.
- **D5. Host bind mounts (option A).** Do not patch `stat` of a path that reverse-maps to a bind. Rootfs paths are patched. Leave `BindMount` unchanged. `chown` and `mknod` of a bind keep the kernel result after translation.
- **D6. `mknod` when the real call fails (option A).** Write the sidecar record and create a placeholder regular file so the guest path exists. `stat` reports the recorded type. `unlink` removes both.
- **D7. `statfs` and `fstatfs` (option A).** Translate the `statfs` path. `fstatfs` uses the fd. Keep kernel filesystem stats. Do not fake `f_type`.
- **D8. Permission checks on virtual setters (option A).** Use kernel-like checks against virtual creds: a non-root virtual euid can set only ids it already holds. Virtual root can set any id.
- **D9. `fake_root` false (option A).** Pass through identity and `stat`. Still translate leftover path syscalls so a guest cannot name a host path. Do not write the sidecar.
- **D10. `meta_db` when `fake_root` is true (option A).** A present but unreadable sidecar fails `exec`. `meta_db: None` still presents virtual uid 0 and default `stat` `0:0`, and keeps sidecar updates in memory only.
- **D11. Runtime sidecar updates for create, unlink, rename, and chmod (option A).** Record new nodes with the current virtual uid/gid and mode. Move or drop records on rename and unlink. Update mode on chmod.
- **D12. How far the device test goes (option A).** Freestanding static guest: `getuid` 0, sidecar `stat` owner, `chown` then `stat`, `mknod` of a character device then `stat`, and containment of `statfs` / `chown` of a missing `/system/bin/sh`.
- **D13. Capabilities (option A).** While virtual euid is 0, `capget` reports a full set. After a virtual drop from 0, report an empty set. `capset` returns 0 and does not change real capabilities.

No open decisions remain.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

- `oci` (#90): `SidecarIndex` loads v1 records, looks up a guest path with last-record-wins, replaces or removes a path, and rewrites the file atomically.
- `runtime` (#91): no-op. `RuntimeSpec` already has `fake_root` and `meta_db`. `BindMount` is unchanged.
- `backend` (#92): virtual credentials, sidecar `stat` patch after the hard-link patch, leftover path translation, `chown` / `mknod` emulation, and `statfs` translation in `backend-ptrace`. `RuntimePath::maps_to_bind` keeps bind stats unpatched.
- `cli` (#93): added ignored `crates/cli/tests/device_fake_root.rs` and the freestanding `fake_root_guest` fixture. `--backend native` stays rejected.
- `docs` (#95): lesson `docs/learn/ptrace-fake-root.md`, README device-test command, ADR 014 index note, and status lines in the lessons named by the spec.

### Verification

- [x] How tested: `cargo fmt --all -- --check`; `cargo build --workspace --locked`; `cargo test --workspace --locked` (384 passed, 9 ignored device tests); `cargo test --locked -p backend-ptrace --lib` (107 passed); `cargo test --locked -p oci-core --lib sidecar` (3 passed); `cargo check --locked -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu`; `cargo check --locked -p backend-ptrace --all-targets --target aarch64-linux-android` with the NDK C compiler. Acceptance host tests for virtual ids, setters, capabilities helpers, sidecar `stat` patch, bind stats, `chown`, `mknod`, `statfs` rewrite, containment rewrite, prior slices, `--backend native` rejection, and crate boundaries passed. `device_fake_root` is ignored on this x86_64 host. Lesson host examples ran.
- [x] What remains manual: phone run of `cargo test -p graft --test device_fake_root -- --ignored --nocapture`. `device_path_slice`, `device_sigsys`, `device_loader_exec`, and `device_vfs` remain regressions.

### Deviations from spec

- None.

### Follow-ups

- Phone `device_fake_root`, and the earlier `device_path_slice` / `device_sigsys` / `device_loader_exec` / `device_vfs` runs.
- Alpine `sh` and Debian `python3` remain later gates.
- Threads and Unix sockets stay later features.

---

## Handoff summary

- Present virtual uid 0 when `fake_root` is set, patch `stat` from sidecar v1, and emulate `chown` / `mknod` when the app UID cannot apply them.
- Translate the ADR 013 leftovers `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs`, so those calls cannot name a host path.
- `oci-core` gains a sidecar index and atomic runtime updates. `runtime-api` stays unchanged. `--backend native` stays rejected.
- D1–D13 are locked as option A. No open decisions remain.
- The docs task writes `docs/learn/ptrace-fake-root.md`. Phone proof is ignored `device_fake_root`. `ptrace-private-net` and `ptrace-sysv-shm` stay out of this spec.
