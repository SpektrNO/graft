# Design Plan: Rust Userspace OCI Runner for Unrooted Android (Termux, aarch64)

Audience: implementers and reviewers of Graft. This is the design plan: locked decisions, phases, exit criteria, and non-goals. Where a choice has shipped, the text names the decision record. Non-goals stay: Graft is a compatibility shim, no root, aarch64 only, no `dockerd` / image build / Compose / Docker CNI plugin API in v1 or v2. Until `ptrace-private-net`, containers share Android’s network namespace. Private networking and System V shared memory are later backlog features in [feature-backlog.md](./feature-backlog.md).

Landed on `main`: Phase 1 (pull, extract, runtime spec, `proot` run, `graft run`), Phase 2 milestones 1 through 8, and `--backend native` for a foreground `graft run`. Still ahead: Phase 2 exit gates that remain unproven, bare `graft selftest`, the 16 KB build pin and device matrix, optional seccomp acceleration, and the later backlog rows named below.

---

## Decisions

These answers lock the seven refinement questions. Each choice names the evidence that would reopen it.

### 1. Build and distribution target

**Ship `aarch64-linux-android` (bionic), dynamically linked, PIE.** Do not ship `aarch64-unknown-linux-musl`.

Reasons:

- Termux’s `rustc` already targets `aarch64-linux-android`. A musl static binary is a Linux userspace binary, not an Android one.
- Android’s loader path expects PIE (`ET_DYN`) with interpreter `/system/bin/linker64`. A plain musl static `ET_EXEC` is rejected (`unexpected e_type: 2`). A musl static-PIE still fails bionic TLS alignment (`PT_TLS` align 8 vs bionic’s 64) and then conflicts with `linker64` doing process setup.
- musl DNS reads `/etc/resolv.conf`, which Android does not provide. bionic `getaddrinfo` goes through netd. The runner’s own image pulls need that path.
- `ptrace` request numbers and `NT_PRSTATUS` come from the Linux UAPI and are the same under bionic and musl. The failure mode of musl is process startup, DNS, and CA lookup, not the ptrace ABI.
- TLS for the pull client is a userspace problem on both libcs. Bundle Mozilla roots (`webpki-roots`) or read Termux’s `$PREFIX/etc/tls/cert.pem`. Do not depend on `rustls-platform-verifier` (it does not work in Termux) and do not look for `/etc/ssl/certs`.

Pitfalls that remain even on the Android target:

- Link with `-Wl,-z,max-page-size=16384` so the runner itself loads on 16 KB page devices. NDK r28 defaults to this; pin it anyway. `ops-android-build` is still the backlog row for that pin on the Graft binary. Checked-in guest fixtures already use the flag. A phone build today is a native Termux build.
- `std::net` DNS works on the Android target. A pure-Rust resolver that hardcodes `/etc/resolv.conf` does not.
- Guest containers are a separate DNS problem: generate `$ROOTFS/etc/resolv.conf` (see Phase 1).

Reopen musl only if a bionic build cannot `ptrace` a child on the target device **and** a carefully patched static-PIE musl binary can. That combination has not been the observed failure mode.

Supported host for v1: F-Droid or GitHub Termux. README first-run uses `./scripts/setup-termux.sh` ([ADR 019](./decisions/019-termux-setup.md)). The original plan treated F-Droid / GitHub Termux (`targetSdkVersion` 28, SELinux domain `untrusted_app_27`) as able to `execve` files in app-private storage. The recorded phone is Android 17 and returns `EACCES` for `execve` of an app-data guest. The native backend maps that guest in userspace ([ADR 010](./decisions/010-ptrace-path-slice.md), [ADR 012](./decisions/012-ptrace-loader-exec.md), [ADR 015](./decisions/015-ptrace-threads.md), [ADR 018](./decisions/018-later-native-exec.md)). That mapper answers `EACCES`. It is not the 16 KB `ENOEXEC` mapper, and it does not close the Play Store decision. Play Store Termux (`targetSdk` ≥ 29) cannot `execve` app-data files; the `/system/bin/linker64` trampoline used by `termux-exec` is a separate product decision (see Open decisions).

Minimum validation matrix: one Android 12–14 phone on a 4 KB kernel, and one 16 KB page emulator or device (`getconf PAGE_SIZE` → 16384). Android 11 with kernel 5.4 is best-effort if `PTRACE_TRACEME` works. One phone probe is recorded: Android 17, 4 KB pages. `ops-device-matrix` still collects the 4 KB and 16 KB set. No 16 KB probe is recorded.

### 2. Scratch memory

**Inject one anonymous mapping per address space (`CLONE_VM` group). Give each live TID a private slot inside it. Do not write rewritten paths below `sp`.**

This choice has landed in the native tracer. Remote `mmap` injection succeeded on aarch64 Linux under qemu ([ADR 010](./decisions/010-ptrace-path-slice.md)). Slot growth for live TIDs is recorded in [ADR 015](./decisions/015-ptrace-threads.md).

proot’s `alloc_mem` lowers `sp`, writes the host path, then restores `sp` and leaves the string below the stack pointer. aarch64 has no red zone, so that region is fair game for a signal frame or a compiler spill. It also only works because proot often resumes with `PTRACE_CONT` and skips the exit stop. This runner needs the string to stay valid until the kernel has copied it, including across threads that are running while another TID is stopped.

Layout:

- At the first syscall stop of a new `mm`, the tracer forces a remote `mmap`: save registers, set `x8 = __NR_mmap` (222), `x0 = 0`, `x1 = slot_count * slot_size`, `x2 = PROT_READ|PROT_WRITE`, `x3 = MAP_PRIVATE|MAP_ANONYMOUS`, `x4 = -1`, `x5 = 0`, set `pc` to an `svc #0` the tracer controls **or** rewrite the current syscall into `mmap` and replay the original syscall afterward. Record the returned address on the `mm` group.
- Slot size: 8 KiB is enough for two `PATH_MAX` strings plus a small argv rewrite. Grow by remapping if `execve` argv exceeds the slot.
- Slot index = dense id of the TID inside the `mm`, not the raw TID. A TID’s slot stays reserved from syscall entry until that TID’s syscall-exit stop. Other threads may run; they use other slots.
- `execve` replaces the address space. Drop the mapping on `PTRACE_EVENT_EXEC` and allocate again at the next stop. Failed `execve` keeps the old mapping.
- `fork`/`clone` without `CLONE_VM` gets a new `mm` and a new mapping. `CLONE_VM` shares the mapping and the slot table.
- Never use the scratch page as the guest stack. Keep `sp` 16-byte aligned at all times (proot’s own aarch64 loader has already been bitten by a misaligned `sp`).

Fallback if remote `mmap` injection is unreliable on an OEM kernel: aligned stack scratch that **keeps `sp` lowered until syscall exit**, then restores it. That serializes poorly with signals and is not the default.

Evidence that changes this: remote `mmap` injection fails on a device where proot still runs. Then adopt the exit-restored stack method and add a signal-during-syscall selftest.

### 3. `NT_ARM_SYSTEM_CALL` and syscall cancel

**Cancel by writing syscall number `-1` through `NT_ARM_SYSTEM_CALL` (`0x404`), then writing the intended return value into `x0` via `NT_PRSTATUS`. Always set `x0`. Never cancel by poking `x8`.**

This choice has landed. The recorded phone raises `SIGSYS` on a `-1` cancel, and the tracer swallows that signal ([ADR 009](./decisions/009-ptrace-device-probe.md), [ADR 011](./decisions/011-ptrace-sigsys.md)).

Kernel behavior that matters (arm64 `el0_svc_common`, stable since the regset was added in 2014; present on Android 11–16 kernels in the supported set):

- The number the kernel dispatches is `pt_regs.syscallno`, not the current value of `x8`. `PTRACE_SETREGSET` of `NT_PRSTATUS` updates GPRs and does not retarget the syscall.
- Setting `syscallno` to `-1` (`NO_SYSCALL`) skips the call. If the tracer does not also set `x0`, the tracee can observe the original first argument as the “return value”. The kernel’s own skip path defaults a bare `syscall(-1)` to `-ENOSYS`; a tracer skip must still write the value it wants.
- A skipped call still produces a syscall-exit stop when the tracer is using `PTRACE_SYSCALL`. Handle that exit as “already completed”; do not run the real handler’s exit path against a skipped call unless the skip was “emulate and return”.
- Do not synthesize `-ERESTARTSYS` / `-ERESTARTNOINTR` / `-ERESTART_RESTARTBLOCK` (`-512` …) as a fake return. Those values are kernel-internal restart codes. If a real syscall exits with one of them, leave registers alone so the kernel can restart. Clobbering `x0` or `pc` at that exit stop breaks `SA_RESTART`.
- `PTRACE_GET_SYSCALL_INFO` (Linux 5.3) is the clean way to tell entry from exit. It is missing on kernel 4.19, which still exists on some Android 12 upgrades. Implement a register fallback: `PTRACE_O_TRACESYSGOOD` plus a per-TID “expecting exit” bit. Use `GET_SYSCALL_INFO` when the probe succeeds.
- `PTRACE_SYSEMU` on arm64 is also 5.3+. Do not require it.
- seccomp and ptrace order flipped in Linux 4.8. On Linux 4.8 and later, the ptrace syscall-entry stop happens before seccomp. Android app policy uses `SECCOMP_RET_TRAP`, which becomes `SIGSYS`. Under `PTRACE_SYSCALL`, a blocked call therefore produces an entry stop and then `SIGSYS`, with the skipped call’s exit stop in between. The tracer must handle `SIGSYS` (`si_code == SYS_SECCOMP`) as a first-class event: read `si_syscall`, emulate or return `-ENOSYS`, suppress the signal, set `x0`. An in-process `SIGSYS` handler cannot save glibc, because glibc issues `set_robust_list` and `rseq` with signals blocked. The ptrace stop still happens.
- Cancelling a syscall by setting its number to `-1` can itself raise `SIGSYS`, because seccomp runs after the entry stop and `-1` is not on Android’s allowlist. The tracer must swallow that signal. `SECCOMP_RET_TRAP` also rolls back `x0`, so the tracer must keep the intended result past the exit stop and restore it after swallowing the signal. The device probe must confirm both the entry-stop-then-`SIGSYS` order and whether a `-1` cancel raises `SIGSYS`.

Order at a cancel:

1. `GETREGSET NT_PRSTATUS`.
2. `SETREGSET NT_ARM_SYSTEM_CALL` with `int32 -1`.
3. Set `regs[0]` to the `i64` result (`0` or `-errno`).
4. `SETREGSET NT_PRSTATUS`.
5. `PTRACE_SYSCALL`.
6. If the cancel raises `SIGSYS`, swallow the signal and write the intended result to `x0` again.

Reading the syscall number at entry: prefer `GET_SYSCALL_INFO`, else `x8` from `NT_PRSTATUS` (it matches `syscallno` at entry if nothing has rewritten it yet). To *change* the number to a different real syscall, write `NT_ARM_SYSTEM_CALL` with the new number; writing `x8` alone is not sufficient.

Evidence that changes this: a supported device kernel where `NT_ARM_SYSTEM_CALL` returns `EIO`/`EINVAL`. Then probe `PTRACE_SET_SYSCALL`, which exists only when `CONFIG_COMPAT` is enabled, and treat a kernel with neither as unsupported.

### 4. Virtual `fd_table`

**`/proc/<tid>/fd` and `/proc/<tid>/cwd` are the source of truth for “what host path does this fd name?”. The in-memory table stores only what procfs cannot: guest cwd, guest `/proc/self/exe`, `O_CLOEXEC`, and which fds are directories opened by the guest.**

This choice has landed in `ptrace-vfs` ([ADR 013](./decisions/013-ptrace-vfs.md)). If the procfs read fails, the tracer falls back to the virtual table.

Why a pure virtual table is the wrong default:

- `SCM_RIGHTS` installs an fd in the receiver with no `open` syscall in that process. A table updated only on syscalls misses it.
- `pidfd_getfd` does the same. Stub it with `ENOSYS` in v2 so the miss cannot happen; still treat procfs as authoritative.
- `close_range` closes a span in one call. Emitting one virtual close per fd is extra state; `close_range` is also blocked on some Android 12 policies and raises `SIGSYS` after its entry stop.
- `dup`, `dup3`, `fcntl(F_DUPFD*)` and `O_CLOEXEC` are easy to get subtly wrong. The kernel already tracks them.

What procfs does not give:

- The guest path. `readlink /proc/<tid>/fd/N` returns the **host** path. Reverse-map it through the bind table (longest prefix) to answer `getcwd` and `readlink` of `/proc/self/fd/N`.
- `O_PATH` fds still appear in `/proc/<tid>/fd`, so dirfd resolution can use them. Do not `open` through an `O_PATH` fd yourself without `AT_EMPTY_PATH` rules.
- Deleted files show as `... (deleted)`. Treat that as unusable for new relative opens and return `ENOENT`.
- Pipes, sockets, and `anon_inode:` have no path. Relative `openat` on those fds must fail with `ENOTDIR`, matching the kernel.
- Android mounts `/proc` with `hidepid=2`. Same-UID children remain visible. The tracer is the parent, so reading the child’s `cwd` and `fd` directory is the expected case. If an OEM policy denies it, fall back to the virtual table and fail the `SCM_RIGHTS` selftest rather than guessing.

Resolver input for `openat(dirfd, path)`:

- `path` absolute → ignore dirfd, resolve from guest `/`.
- `dirfd == AT_FDCWD` → guest cwd.
- otherwise `readlink /proc/<tid>/fd/<dirfd>`, reverse-map to a guest directory, then resolve.

Update guest cwd on successful `chdir`/`fchdir`. On `execve`, drop `CLOEXEC` fds from the virtual side table; procfs will already have dropped them.

`selftest` must cover: `dup3` then relative open, `O_CLOEXEC` across exec, `SCM_RIGHTS` then relative open, `close_range`, and `openat` with `O_PATH|O_DIRECTORY`. Bare `graft selftest` is still `cli-selftest` and is not available yet. Device tests cover parts of that list.

### 5. Crates

Keep the graph small enough to compile on a phone, and assume the release build is a cross compile. A full dependency rebuild on a low-RAM phone is a secondary path, not the design center. The workspace `rust-version` is 1.87.

| Role | Choice | Why |
| --- | --- | --- |
| Syscall / process | `libc` for ptrace, wait, and raw syscalls inside `backend-ptrace::sys` only | `nix` 0.31+ `getregset` / `NT_PRSTATUS` are cfg-gated to `target_env = gnu/musl`. They do not compile for `aarch64-linux-android`. |
| Safe POSIX helpers | `rustix` with the **libc** backend, or plain `std` + `libc` | Do not use rustix `linux_raw` on Android: it bypasses bionic and is the wrong default for this target. |
| HTTP | `ureq` + `rustls` | Sync, no Tokio. `reqwest` pulls an async runtime the CLI does not need. |
| Hash | `sha2` | Digest while streaming blobs. |
| Tar / gzip | `tar`, `flate2` with the `rust_backend` | Avoid a C zlib if the phone build matters. |
| zstd | `ruzstd` (decode only) | Pull never compresses. The `zstd` crate builds C. |
| Manifests | `serde` + `serde_json` | OCI and Docker schema 2. |
| Sidecar | Custom length-prefixed binary, version byte, written atomically | Not SQLite (C, and more than this index needs). Not `bincode` unless a format break is acceptable; the sidecar is read by Phase 2 and should stay boring. |
| Errors | `thiserror` in libraries; `anyhow` only in `cli` | |
| CLI | `lexopt` or a hand parser | `clap` derive is compile-time cost for little gain. |

The shipped CLI uses a hand-written parser ([ADR 005](./decisions/005-cli-run.md)). The screen later added `ratatui` and `crossterm` ([ADR 007](./decisions/007-graft-tui.md)).

Avoid: `openssl`, `native-tls`, `tokio`, `reqwest`, `rusqlite`, anything that needs `pkg-config`.

Registry auth: Docker Hub anonymous pulls need the `WWW-Authenticate` bearer challenge. Implement that before any other registry feature. Authenticated pulls later added `GRAFT_REGISTRY_USER`, `GRAFT_REGISTRY_PASSWORD`, and `GRAFT_REGISTRY_HOST` ([ADR 006](./decisions/006-registry-credentials.md)). Those credentials stay out of the guest environment.

### 6. Syscall coverage gaps

Section 2c of the preliminary plan is a starting set, not a sufficient one. The native backend fails Alpine `apk` or Debian `apt` if any of the following are missing. “ENOSYS” means the tracer returns `-ENOSYS` (via cancel or via `SIGSYS` emulation) so libc falls back. “Stub” means return a specific errno without running the call.

**Must translate or emulate (path or identity):**

- `openat`, `openat2` (on many Android releases it raises `SIGSYS` after the entry stop — emulate or `ENOSYS`). Current native code cancels `openat2` with `-ENOSYS` ([ADR 016](./decisions/016-ptrace-unix-sockets.md)).
- `newfstatat`, `statx`, `fstat`, `statfs`, `fstatfs`
- `faccessat`, `faccessat2`
- `readlinkat` (and detranslate the result when the target is a host path, especially `/proc/self/exe`, `/proc/self/cwd`, `/proc/self/fd/*`)
- `mkdirat`, `unlinkat`, `renameat`, `renameat2`, `symlinkat`, `linkat` (see hard-link emulation below)
- `fchmodat`, `fchmodat2`, `fchmod`, `fchownat`, `fchown`, `utimensat`, `truncate`
- `getcwd`, `chdir`, `fchdir`
- `execve`, `execveat`. Current native code translates `execve` and cancels `execveat` with `-ENOSYS` until a named guest needs the call ([ADR 012](./decisions/012-ptrace-loader-exec.md)).
- `dup`, `dup3`, `fcntl`, `close`, `close_range`
- `getdents64` does not take a path, but `apk`/`dpkg` depend on the directory fd being the translated one
- `bind`, `connect`, `sendto`, `sendmsg` for `AF_UNIX` pathnames; detranslate `getsockname`, `getpeername`, `accept`, `recvfrom`, `recvmsg`
- `getuid`, `geteuid`, `getgid`, `getegid`, `getresuid`, `getresgid`, `getgroups`
- `setuid`, `setgid`, `setreuid`, `setregid`, `setresuid`, `setresgid`, `setgroups`, `setfsuid`, `setfsgid` — these are on the Android app blocklist and raise `SIGSYS` after the entry stop. Update virtual creds and return 0. `setresuid` is allowed by the AOSP blocklist comment and may run as a normal syscall; handle both paths.
- `capget` / `capset`: report a fake full set for `capget` when `fake_root`; `capset` returns 0 in virtual state and does not change the real credentials
- `mknodat`: record the node in the sidecar if the real call fails; do not require the device node to exist

**Hard-link emulation:** The native backend must emulate hard links. Android refuses them for untrusted apps with `EACCES` or `EPERM`, Phase 1 relies on `proot --link2symlink`, and `dpkg` uses hard links. Translating the paths of `linkat` is not enough. To the guest, `linkat` must add another name for the same file: both names share content and inode, `stat` reports the linked file’s type and link count, and unlinking or renaming one name leaves the others intact. Path resolution must reach the shared file through any of its names. These calls need exit handling:

- `linkat`: report the result of the emulated link.
- `unlinkat`, `renameat`, `renameat2`: keep the emulated links and their count consistent when a name is removed, moved, or replaced.
- `newfstatat`, `fstat`, `statx`: report the shared file’s type, inode, and link count.
- `getdents64`: hide any emulation bookkeeping entries and report the shared file’s type.

The on-disk form is locked in [ADR 013](./decisions/013-ptrace-vfs.md): try real `linkat`; on `EACCES` or `EPERM`, use `.graft-hl.` backing files, guest names as symlinks to that file, and patched `stat` / `getdents64`. Resolution follows any guest name to the shared content.

**Must `ENOSYS` or `EPERM` so the guest falls back (never let Android `SIGSYS` kill the process):**

- `rseq`, `set_robust_list` — glibc thread start; process dies without this
- `clone3` — blocked before Android 15; glibc falls back to `clone`
- `futex_waitv`, `io_uring_setup`, `io_uring_enter`, `io_uring_register` — also a translation bypass if allowed through
- `faccessat2`, `openat2`, `fchmodat2` when the policy traps them
- `name_to_handle_at`, `open_by_handle_at` — bypass path translation
- `statx` only if the running kernel lacks it; otherwise translate the path and let it run
- `mount`, `umount2`, `pivot_root`, `chroot`, `unshare`, `setns`, `fsopen`, `fsconfig`, `fsmount`, `move_mount`, `open_tree` — `EPERM`
- `bpf`, `landlock_*`, `userfaultfd`, `perf_event_open` — `ENOSYS`
- guest `ptrace` — `EPERM` (nested tracing)
- guest `seccomp(SECCOMP_MODE_FILTER)` — `EPERM` in v2 so a guest filter cannot hide syscalls from the tracer

**Do not intercept unless measuring shows a leak:** `read`, `write`, `futex`, `epoll_*`, `clock_gettime`, `nanosleep`, `mmap`, `mprotect`, `brk`, `madvise`, `getrandom`, `prlimit64`, `getpid`, `gettid`, `exit`, `exit_group`, `wait4`, `waitid`, `rt_sigaction`, `rt_sigprocmask`. `copy_file_range`, `sendfile`, and `splice` are fd-based; they need no path rewrite once both fds were opened through translated paths. `prlimit64` can pass through.

**Also required, easy to forget:**

- `inotify_add_watch` takes a path. Native code leaves it until a named test fails ([ADR 014](./decisions/014-ptrace-fake-root.md)).
- `chmod`, `chown`, `lchown`, `utimes` do not exist as aarch64 syscalls; the `*at` forms are the ones that run
- `personality`, `prctl(PR_SET_NAME)`, `prctl(PR_SET_DUMPABLE)` can pass through; `prctl(PR_SET_SECCOMP)` is the guest-filter case above
- `uname` may pass through; do not claim a different kernel
- `membarrier`, `rseq` fallback, and `sched_getaffinity` are used by Go and glibc; only `rseq` needs emulation

`renameat2` is already in the preliminary list and must stay. musl and coreutils use `RENAME_NOREPLACE` and `RENAME_EXCHANGE`.

### 7. Milestone slice

Reorder Phase 2 so Android ptrace and seccomp failures show up before the VFS is large. Do not build the full `fd_table` before a static binary can open a translated absolute path on the phone.

Phase 1 stays first and keeps the same exit criteria, with the extraction and DNS rules in the Phase 1 section.

Phase 2 order:

1. **Device probe binary** (`selftest --probe`): `PTRACE_TRACEME`, `GETREGSET`, cancel one syscall with `NT_ARM_SYSTEM_CALL`, `process_vm_readv`, read `/proc/<child>/cwd`, `SIGSYS` from a blocked syscall (`set_robust_list` or `rseq`). The probe must confirm that the blocked call’s entry stop comes before `SIGSYS`, and whether cancelling with `-1` raises `SIGSYS`. Run on the phone before writing the VFS. **Landed** as `graft selftest --probe`. One phone record exists.
2. **Static absolute-path slice:** one statically linked `aarch64` binary, `openat`/`newfstatat` of absolute paths only, `AT_FDCWD` relative paths against a tracked cwd, no threads. Prove rootfs translation and scratch slots. **Landed.**
3. **`SIGSYS` bridge:** blocked syscalls return `-ENOSYS` or the virtual result, and a `SIGSYS` caused by a `-1` cancel is swallowed. Without this, the next dynamic milestone dies on glibc and can die on newer musl. **Landed.**
4. **Loader exec:** shebang, then `PT_INTERP` rewrite to the guest loader with `--argv0`, then `/proc/self/exe` readlink. musl first, glibc second. **Landed** for the checked-in musl guest. Alpine `apk add curl` and a glibc guest stay Phase 2 exit gates.
5. **dirfd + procfs resolver, `chdir`/`getcwd`, `dup3`/`close_range`.** **Landed**, including hard-link emulation.
6. **Fake root, sidecar stat patch, `chown`/`mknod` emulation.** **Landed.**
7. **Threads, `clone` races, `execve` from a non-leader thread, signals.** **Landed.**
8. **Unix sockets, `SCM_RIGHTS`, `openat2` emulation if a guest needs `RESOLVE_IN_ROOT`.** **Landed.** `openat2` stays `-ENOSYS`.
9. **Optional seccomp acceleration**, only after correctness, and only if `SECCOMP_RET_TRACE` stacks with Android’s filter on the device. Default remains off. **Not built.**

Phase 2 exit criteria stay, with one addition: the probe binary’s results are recorded for each test device (Android version, kernel, page size, `NT_ARM_SYSTEM_CALL`, `GET_SYSCALL_INFO`, `process_vm_readv`, `/proc/<child>/fd`, entry-stop and `SIGSYS` order, `SIGSYS` on `-1` cancel). One 4 KB phone record exists. The per-device matrix is still `ops-device-matrix`.

---

## 1. Objective and scope

Build a single-binary userspace container runner in Rust for unrooted Android aarch64 via Termux.

- **Phase 1:** pull OCI images, merge layers, and run them with Termux `proot`. **Landed.**
- **Phase 2:** replace `proot` with a narrow aarch64 `ptrace` rewriter for rootfs translation, loader-mediated `execve`, virtual `uid=0`, and Android seccomp `SIGSYS` repair. Milestones 1 through 8 have landed. The Phase 2 exit gates in Section 5.6 remain the proof.

The native backend is a compatibility shim. It is not an isolation boundary. A guest can still see host paths that binds expose, and a determined guest can interfere with its own process. Do not document it as a sandbox.

Later CLI features sit beside this plan and are not Phase 1 or Phase 2 exit criteria: registry credentials ([ADR 006](./decisions/006-registry-credentials.md)), `graft tui` ([ADR 007](./decisions/007-graft-tui.md)), and detached `proot` containers ([ADR 008](./decisions/008-cli-detach.md)). Native `graft run -d` and native `graft tui` remain unavailable.

---

## 2. Target environment

- CPU: aarch64 only. Images: `linux/arm64` only. No binfmt, no qemu.
- Store, unpacked layers, and writable container dirs live under Termux private storage, for example `~/.local/share/graft`. `/sdcard` is `noexec` and is not a rootfs filesystem.
- `untrusted_app` may `ptrace` its own children on stock AOSP (`allow untrusted_app self:process ptrace`). Some OEM and hardened builds deny `PTRACE_TRACEME`. If `strace true` fails, both backends fail. Probe this at startup and say so.
- Namespaces, `mount`, `pivot_root`, `chroot`, and `mknod` are unavailable. Layer metadata that cannot be applied is stored in the sidecar.
- App seccomp is installed by zygote for every app, independent of `targetSdk`. Anything not on the allowlist raises `SIGSYS`. The allowlist changes by Android release (`clone3`, `close_range`, `faccessat2`, `openat2` have moved). The tracer’s `SIGSYS` table is data, and the probe records what the current device actually traps.
- `/proc` is `hidepid=2`. The runner may inspect its own children. It must not assume it can read other apps’ `/proc`.
- Guest `/etc/resolv.conf` is generated. Android has no usable host `/etc/resolv.conf`. Prefer `$PREFIX/etc/resolv.conf` from Termux’s `resolv-conf` package, then `getprop net.dns1` / `net.dns2`, then `1.1.1.1` and `8.8.8.8`. Override only that fallback with `RunOptions.fallback_dns` or `GRAFT_DNS_FALLBACK` ([ADR 003](./decisions/003-oci-runtime-spec.md)). Also install a minimal `/etc/hosts`.
- Clear `LD_PRELOAD`, `LD_LIBRARY_PATH`, and Termux-specific hook libraries from the guest environment. `termux-exec` is a bionic preload and will break a musl or glibc guest if it leaks in.
- Default binds: `/dev/null`, `/dev/zero`, `/dev/urandom`, `/dev/random` if present, and the Termux pts for stdio. Do not assume a full Linux `/dev`. Bind `/proc` and a minimal `/sys` the way proot-distro does, and expect some `/proc` files to be denied.
- Page size is a runtime value. The runner must be linked for 16 KB. Guest ELF alignment is probed: if `execve` of the guest loader returns `ENOEXEC` on a 16 KB kernel while the same file runs on 4 KB, stop and treat a userspace ELF mapper as a new milestone. Do not write that mapper before the probe fails. Public reports disagree on whether stock Alpine/Debian aarch64 binaries already load on current 16 KB kernels; measure on the device. The recorded phone is 4 KB. No 16 KB `ENOEXEC` result is recorded.
- Default `proot` `graft run` starts the guest through a Linux `env` inside the rootfs. Images that lack `/usr/bin/env` and `/bin/env` need the unimplemented `proot-scratch-env` helper. A phone workaround binds Alpine BusyBox as `/usr/bin/env`.

---

## 3. Workspace

```text
Cargo.toml
crates/
  oci-core/          # registry, store, layer extract, image config, vfs_policy
  runtime-api/       # RuntimeSpec, RuntimeBackend
  backend-proot/
  backend-ptrace/
    src/sys/         # only unsafe module
    src/mem.rs
    src/scratch.rs
    src/elf.rs
    src/tracer.rs
    src/seccomp.rs   # SIGSYS repair table
    src/procfs.rs    # /proc/<tid>/fd and cwd
    src/syscalls.rs
  cli/
```

The crates match this graph. Native hard-link emulation lives in `backend-ptrace`. `oci-core`, `vfs_policy`, and `elf` stay free of ptrace so they unit-test on a Linux host. Anything that talks to a tracee is tested on the phone.

```rust
pub struct RuntimeSpec {
    pub rootfs: PathBuf,
    pub entrypoint_argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub binds: Vec<BindMount>,
    pub fake_root: bool,
    pub meta_db: Option<PathBuf>,
}

pub trait RuntimeBackend {
    fn exec(&self, spec: &RuntimeSpec) -> anyhow::Result<i32>;
}
```

The shipped trait returns `Result<i32, String>`. `--backend proot|native` selects the implementation. The default is `proot`. `--backend native` runs a foreground `graft run` through `PtraceBackend::exec` ([ADR 017](./decisions/017-cli-backend-select.md)). Native captured and detached entry points are later work.

---

## 4. Phase 1 — OCI runner on `proot`

Goal: `graft run --rm alpine:latest sh` on the supported Termux host, with working DNS, and `apk add` succeeding far enough to prove the rootfs is writable and networked.

Phase 1 libraries and `graft run` have landed. The ignored `device_run` test is the phone check for this exit.

### 4.1 Registry

- Docker Hub and generic OCI distribution: bearer challenge, manifest, blob.
- Resolve an index to `linux/arm64`, preferring `variant` `v8` or empty.
- Stream to a temp file, hash while streaming, rename into `blobs/sha256/<hex>`.
- Reject a blob whose digest does not match.
- Synchronous `ureq` + `rustls`.

### 4.2 Extract and merge

Unpack with containment, not with string prefix checks alone:

- Resolve every tar path inside the destination root. Reject `..` after normalization.
- Create parent directories without following a symlink that leaves the root. A layer that plants `usr -> /data/...` and then writes `usr/passwd` must fail the extract, not write outside the rootfs.
- Apply whiteouts with the same rule: `.wh.<name>` removes `<name>` inside the root only. `.wh..wh..opq` clears prior children of that directory only. A whiteout must not follow a symlink out of the tree.
- Hard links in the tar must resolve to a file already inside the root. Extract creates the link with `hard_link`. On `EACCES` or `EPERM` it writes an independent copy ([ADR 002](./decisions/002-oci-layer-extract.md)).
- Absolute symlink *targets* may be stored (guests need `/bin/sh -> /bin/busybox`), but extraction and whiteout application must not traverse them as host paths. Runtime resolution is the backend’s job.

Compression: gzip and zstd. Unknown compression fails the pull.

Metadata: apply mode bits that the app UID is allowed to set. Record uid, gid, and mode in the sidecar when `chown` fails. Skip device nodes and record them. Skip xattrs that fail.

Materialize one unpacked tree per image digest. A container gets a writable copy. Every file in that copy is an independent byte copy ([ADR 003](./decisions/003-oci-runtime-spec.md)). Hard links inside one copy are preserved when `hard_link` works. Do not hard-link a container from the image tree, and do not hard-link onto shared storage.

### 4.3 Runtime spec

Merge image `Entrypoint`, `Cmd`, `Env`, `WorkingDir` with `-e`, `-w`, `-v`, and a trailing command. Write guest `resolv.conf` and `hosts`. Bind the devices listed above.

### 4.4 proot backend

Invoke Termux `proot` with `-0`, `-r`, `-w`, `--link2symlink` so guests can create hard links, and one `-b` per bind. Pass a cleaned environment. If the device needs it, set `PROOT_NO_SECCOMP=1` rather than inventing a second tracer. Forward signals. Return the child status.

Phase 1 does not need to reimplement proot’s seccomp bridge. proot already turns Android `SIGSYS` into `ENOSYS` for many calls. If `apk` dies with `Bad system call`, the bug is the invocation or the Termux proot build, and Phase 1 stops until that is understood.

### Phase 1 exit

- Pull `alpine:latest` for `linux/arm64`, run `sh`, `apk add`, resolve a name, complete a TLS fetch, and read back a file from a `-v` bind, on an unrooted device. The ignored test is `cargo test -p graft --test device_run -- --ignored --nocapture`. A passing run was reported before `ptrace-path-slice` started.
- Unit tests: whiteout order, opaque directories, symlink-escape extract, hard-link escape, config and env merge, digest mismatch.

---

## 5. Phase 2 — native tracer

Goal: `--backend native` runs the same spec without `proot`. A foreground native run is on `main`. The exit gates below are the remaining proof.

### 5.1 Tracer core

- `sys/` wraps `ptrace`, `waitpid`, `process_vm_readv`/`writev`, and regsets. `process_vm_*` is the fast path; `PTRACE_PEEKDATA`/`POKEDATA` is the fallback. Probe both; some Android contexts have returned `EPERM` for `process_vm_readv` even when ptrace worked.
- Child calls `PTRACE_TRACEME` and `SIGSTOP` before `exec`, same handshake proot and strace use. A userspace start after `EACCES` still signals start with `SIGSTOP`.
- Options: `TRACESYSGOOD`, `TRACECLONE`, `TRACEFORK`, `TRACEVFORK`, `TRACEEXEC`, `EXITKILL`. Add `TRACESECCOMP` only for the optional accelerator.
- Loop: `waitpid(-1, &status, __WALL)`.
- Per-TID state: `Running`, `InSyscall { nr, orig_args, skip }`, plus a pending-stop map for a child `SIGSTOP` that arrives before `PTRACE_EVENT_CLONE`/`FORK`.
- One tracer thread owns all mutation. Tracee threads may run in parallel; that is why scratch slots are per TID.

### 5.2 Path policy

`vfs_policy` canonicalizes in guest space: `.`, `..`, and each symlink, with an `ELOOP` cap. Absolute symlink targets restart at guest `/`. Bind mounts match by longest guest prefix. The result is a host path that is then written into the tracee scratch slot.

Finality matters and must be explicit in the resolver API:

- follow the last symlink: `openat` without `O_NOFOLLOW`, `chdir`, `stat`
- do not follow: `lstat`, `readlink`, `unlink`, `rename`, `symlink` linkpath, `O_NOFOLLOW`
- `symlinkat` target string is guest data and is stored unchanged

`..` must not climb above a bind root or guest `/`.

Resolution also accounts for emulated hard links (Decision 6, [ADR 013](./decisions/013-ptrace-vfs.md)).

### 5.3 exec

Kernel `execve` of a guest dynamic binary asks the kernel to open `PT_INTERP` in the **host** namespace. `/lib/ld-musl-aarch64.so.1` is not the host path. Rewrite:

```text
execve(host_path_of_guest_loader,
       [loader, "--argv0", original_argv0, host_path_of_program, args...],
       env)
```

Both musl and glibc loaders accept `--argv0`. Without it, `argv[0]` becomes the loader’s pathname argument and BusyBox multi-call breaks.

After exec, the kernel’s `/proc/self/exe` names the loader. The tracer remembers the guest program path and answers `readlink` of `/proc/self/exe` and `/proc/<pid>/exe` with that path. Also detranslate `AT_EXECFN` only if a guest test shows the auxv path is what the runtime uses; proot has had to patch both `readlink` and auxv. Add the auxv patch when a test fails, not before.

Shebang: cap recursion, resolve the interpreter in guest space, and then apply the ELF rule to that interpreter. `ENOEXEC` for a static binary: exec the translated host path directly.

When the recorded phone returns `EACCES` for kernel `execve` of an app-data file, the tracer maps the guest in the stopped tracee ([ADR 010](./decisions/010-ptrace-path-slice.md), [ADR 012](./decisions/012-ptrace-loader-exec.md), [ADR 015](./decisions/015-ptrace-threads.md)). A later exec uses the same mapper. A vfork child first execs `/system/bin/linker64` so it has a private address space, then the mapper starts the guest ([ADR 018](./decisions/018-later-native-exec.md)). That host-linker step is part of the `EACCES` start. It is not Play Store Termux support. A 16 KB `ENOEXEC` is still reported; no mapper is written for that errno until the 16 KB probe fails.

Static Go and Rust binaries are the first native milestone because they avoid the loader. They still need `/proc/self/exe` if they look themselves up.

### 5.4 Identity

When `fake_root` is set, credential getters return the virtual ids (initially 0). Setters that Android traps are completed in the `SIGSYS` handler. `fchownat` updates the sidecar and returns 0 when the real call fails with `EPERM`. `newfstatat`, `fstat`, and `statx` exit buffers are patched from the sidecar, defaulting to `0:0` for paths with no record. Sidecar permission bits keep the kernel file type when the recorded mode has no `S_IFMT` bits ([ADR 018](./decisions/018-later-native-exec.md)). Do not patch host bind mounts that are intentionally the real Termux files unless the bind is marked `fake_root`.

### 5.5 seccomp repair

`seccomp.rs` owns a table from syscall number to action: `Enosys`, `VirtualCred`, `EmulateOpenat`, `Eperm`. On `SIGSYS`:

- If the tracer cancelled this syscall with `-1`, swallow the signal and restore the intended result. Do not treat it as an unknown trapped syscall.

- If the action needs a path, the faulting registers still hold the arguments; translate, then either re-issue a safe syscall (`faccessat` instead of `faccessat2`, `openat` instead of `openat2`) or perform the check in the tracer.
- `openat2` with `RESOLVE_IN_ROOT` or `RESOLVE_BENEATH` must not be flattened carelessly. If emulation is incomplete, return `ENOSYS` and let libc use `openat`. Current code keeps `openat2` on `-ENOSYS`.
- Suppress `SIGSYS`. Do not deliver it to the guest.

Unknown trapped syscalls become `ENOSYS`, and the number is logged once. A guest that treats `SIGSYS` as fatal should never see the signal.

### 5.6 Phase 2 exit

1. Probe output recorded on the device. One Android 17, 4 KB phone record exists. `ops-device-matrix` still records the 4 KB and 16 KB set.
2. Static aarch64 binary opens a file inside the rootfs and cannot open `/system/bin/sh` by an absolute guest path that does not exist in the rootfs. The path-slice device test is that check.
3. `alpine:latest` dynamic `sh`, `apk update`, `apk add curl`. ADR 018 records that `graft --backend native run alpine:latest /bin/sh -c 'id -u; cat /etc/os-release'` can print `0` and an os-release line. `apk add curl` remains a later gate ([ADR 017](./decisions/017-cli-backend-select.md)). No repo record shows that gate passed.
4. Debian slim, `python3 -c 'print(1)'` or a basic `apt-get` path. This is the glibc/`SIGSYS` gate. It remains unproven.
5. `selftest`: symlink escape, dirfd across `dup3` and `O_CLOEXEC`, `SCM_RIGHTS`, shebang to a dynamic binary, threaded opens, `SIGINT`/`SIGTERM`. Bare `graft selftest` is `cli-selftest` and is not available yet.

---

## 6. Risks

| Risk | What to do |
| --- | --- |
| Android `SIGSYS` kills glibc, and a `-1` cancel can raise `SIGSYS` itself | `SIGSYS` repair is milestone 3, before Alpine is required to pass on the native backend. Phase 1 relies on proot’s existing repair. |
| Syscall rewrite misses `openat2`, `io_uring`, `name_to_handle_at` | Default those to `ENOSYS`. Add emulation only when a named guest binary needs the call. |
| Loader rewrite breaks `argv[0]`, `AT_EXECFN`, `/proc/self/exe` | musl BusyBox test before glibc. Keep proot as the reference for the same rootfs. |
| Kernel `execve` of an app-data guest returns `EACCES` | Map the guest in userspace. Keep that mapper distinct from a 16 KB `ENOEXEC` mapper. |
| Scratch below `sp` corrupted by a signal | Per-TID mmap slots. Stack scratch only as a probed fallback. |
| `waitpid` race on clone/vfork | Pending-stop map keyed by TID. Stress with a threaded Go binary and `make -j`. |
| OEM denies ptrace or `/proc/<child>/fd` | Startup probe; refuse to start `native` with a clear error. |
| 16 KB pages reject guest `execve` | Probe before writing a mapper. The Graft binary still needs the 16 KB linker pin. |
| Malicious layer writes or deletes outside the rootfs during extract | Contained extract is a Phase 1 exit test, including whiteout-through-symlink. |
| Play Store Termux cannot exec app-data binaries | v1 documents F-Droid/GitHub Termux as the supported host. |
| Pure `PTRACE_SYSCALL` is slow for `apk` | Measure after correctness. Seccomp acceleration stays optional and off by default. |

---

## 7. What not to build

- No root helper, no VM, no user namespaces.
- No image build, no Compose, no Docker CNI plugin API, no docker daemon API.
- Private networking (`ptrace-private-net`) and System V shared memory (`ptrace-sysv-shm`) are scheduled after Phase 2. They are not Phase 2 exit criteria.
- No x86_64 guests.
- No claim of hostile-image isolation.
- No proot replacement until Phase 1 exit passes on a device.
- No seccomp accelerator until the native exit tests pass with acceleration off.

---

## Locked decisions that were open

These two product choices were open in the original plan. They are decided and implemented. Reopen them only with the evidence each record names.

1. **Fallback DNS resolver** when Termux has no `resolv.conf` and `getprop` is empty. Locked: `1.1.1.1` and `8.8.8.8`, overridable with `RunOptions.fallback_dns` or `GRAFT_DNS_FALLBACK`. Graft has no config file ([ADR 003](./decisions/003-oci-runtime-spec.md)).
2. **Hard-link emulation details.** Locked: try real `linkat`; on `EACCES` or `EPERM`, emulate with `.graft-hl.` backing files ([ADR 013](./decisions/013-ptrace-vfs.md)).

## Open decisions

1. **Play Store Termux.** Recommendation: unsupported in v1. Supporting it means every guest `execve` goes through `/system/bin/linker64`, which changes `PT_INTERP` handling and `/proc/self/exe`. Revisit only if Play builds are a stated requirement. README, the setup script, and ADR 019 warn on a Play build. No recorded user choice closes this item. The `EACCES` mapper on the recorded phone is a different start path.
2. **Userspace ELF mapper for 16 KB `ENOEXEC`.** Recommendation: do not schedule it. Add it only if the 16 KB probe shows stock `linux/arm64` images fail `execve` with `ENOEXEC` while the interpreter is present. If that probe fails, the mapper becomes mandatory for Phase 2 on those devices, and proot remains the backend that already maps guest ELFs itself. No 16 KB probe result is recorded. ADR 012 reports `ENOEXEC` and does not add that mapper.
