# Learning Graft

These notes teach the Rust, Linux, and operating-system ideas behind Graft. Graft is a userspace OCI runner for unrooted Android (Termux, aarch64). `oci-core` can pull `linux/arm64` images into a blob store, unpack gzip or zstd layers, and prepare a per-container copy with merged image config. `backend-proot` can run that container with Termux `proot`. `graft run` connects those steps into one command, `graft tui` offers them on a terminal screen, and `graft run -d` keeps a container running in the background. `graft selftest --probe` checks whether a device supports the native backend’s tracing. `PtraceBackend::exec` can run a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those, with translated paths, dirfd opens, guest `getcwd`, hard-link emulation, virtual uid 0, sidecar `stat` patching, repaired seccomp `SIGSYS`, threads, fork, non-leader `execve`, ordinary signals, and pathname Unix sockets. `graft --backend native run` starts that tracer. The default backend stays `proot`.

Use the documents in the order below. Each one explains one feature in plain language, shows a short example you can run, and ends with exercises and a check.

Design source: [../oci-android-runner-plan.md](../oci-android-runner-plan.md).

## How to read these documents

- **Host** means a normal Linux machine (x86_64 or aarch64). Most examples run there.
- **Phone** means an unrooted aarch64 Android device with F-Droid or GitHub Termux. Anything marked **Needs an Android phone** cannot be finished on a desktop alone.
- Graft’s native backend is a compatibility shim. It rewrites paths and a few syscalls so a Linux userspace can run. It is not a security sandbox.
- Examples trace, inspect, or rewrite only processes you start yourself. That is the same relationship a tracer has with its own child.

## Suggested order

Start with the workspace, then Phase 1 (pull and run with `proot`), then Phase 2 (the native tracer). Later documents assume you have read the earlier ones.

### Foundations

1. [Cargo workspace and crate boundaries](cargo-workspace-and-crate-boundaries.md) — why Graft is split into crates, and which code must stay free of ptrace.

### Phase 1 — pull an image and run it with proot

2. [OCI registry pull](oci-registry-pull.md) — bearer tokens, manifests, and `linux/arm64`.
3. [Registry credentials](registry-credentials.md) — logging in to pull private images and keeping the password private.
4. [Content-addressable store](content-addressable-store.md) — blobs named by their SHA-256 digest.
5. [Layer extract and whiteouts](layer-extract-and-whiteouts.md) — unpacking a tar into one root, without leaving that root.
6. [Image config and runtime spec](image-config-and-runtime-spec.md) — entrypoint, environment, working directory, binds, and DNS files.
7. [proot backend](proot-backend.md) — Phase 1 runs the prepared rootfs with Termux `proot`.

### Phase 2 — native aarch64 tracer

8. [aarch64 ptrace tracer](aarch64-ptrace-tracer.md) — `PTRACE_TRACEME`, `waitpid`, and syscall stops.
9. [Scratch memory](scratch-memory.md) — a private buffer in the tracee where rewritten paths live.
10. [Syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md) — skip a syscall, and repair Android’s seccomp trap.
11. [Virtual filesystem and path resolution](virtual-filesystem-and-path-resolution.md) — guest paths, symlinks, `..`, and bind mounts.
12. [fd and cwd tracking](fd-and-cwd-tracking.md) — `/proc/<tid>/fd`, guest cwd, and `openat`.
13. [execve and dynamic loaders](execve-and-dynamic-loaders.md) — shebang, `PT_INTERP`, and `/proc/self/exe`.
14. [Fake root and sidecar metadata](fake-root-and-sidecar-metadata.md) — virtual uid 0, and ownership the app cannot apply.
15. [Signals and threads](signals-and-threads.md) — `clone`, thread groups, and signal stops.
16. [Unix sockets and SCM_RIGHTS](unix-sockets-and-scm-rights.md) — pathname sockets, fd passing, and `openat2` fallback.

### CLI, host, and probe

17. [Graft CLI and runtime backend](graft-cli-and-runtime-backend.md) — argument parsing, `RuntimeBackend`, and exit status.
18. [Graft terminal screen](graft-tui.md) — raw mode, pipes, process groups, and a worker thread.
19. [Detached containers](cli-detach.md) — sessions, re-execution, `flock`, log rotation, and tailing.
20. [Android host and device probe](android-host-and-device-probe.md) — bionic, Termux, page size, and `selftest --probe`.
21. [The device probe](ptrace-device-probe.md) — how Graft’s probe forks, traces, and reports.
22. [Static path slice](ptrace-path-slice.md) — guest paths, scratch slots, and the first native `exec`.
23. [Android SIGSYS repair](ptrace-sigsys.md) — repair a trapped syscall and swallow cancel `SIGSYS`.
24. [Shebang, guest loader, and /proc/self/exe](ptrace-loader-exec.md) — start a dynamic guest from the rootfs loader and keep the guest program path.
25. [Dirfds, guest cwd, and hard links](ptrace-vfs.md) — reverse-map a directory fd, return a guest cwd, and emulate hard links.
26. [Virtual uid 0, sidecar stat, and chown / mknod](ptrace-fake-root.md) — present uid 0, patch `stat` from the sidecar, and emulate refused `chown` and `mknod`.
27. [Threads, clone races, non-leader execve, and signals](ptrace-threads.md) — follow every TID, keep per-TID scratch, and deliver ordinary signals.
28. [Unix sockets, SCM_RIGHTS, and openat2](ptrace-unix-sockets.md) — translate pathname sockets, rewrite `accept` to `accept4`, and keep procfs authoritative after fd passing.
29. [CLI backend selection](cli-backend-select.md) — `--backend proot|native`, host checks, and foreground native `run`.
30. [Sidecar file type, vfork, and a later native exec](ptrace-stat-mode-and-vfork.md) — keep `S_IFREG` when fake root patches mode, resume `VFORK_DONE`, and give a vfork child a private address space before the later mapper.
31. [Termux setup and host checks](termux-setup.md) — `PATH`, `PREFIX`, `rust-version`, `build.rs`, and checking `proot` before a pull.

## What the workspace contains

| Crate | Role | Status on `main` |
| --- | --- | --- |
| `oci-core` | Registry, store, extract, image config, `vfs_policy` | Anonymous and authenticated pull, store, extract-time path policy, runtime guest-path resolution including reverse-map and resolve-from-directory, sidecar v1 index and atomic runtime updates, image config merge, and container preparation are implemented |
| `runtime-api` | `RuntimeSpec`, `BindMount`, `RuntimeBackend` | Types and trait are present; `backend-proot` executes them |
| `backend-proot` | Phase 1 backend | `exec` runs a `RuntimeSpec` with Termux `proot`; `graft run` calls it, `graft tui` calls `exec_captured`, and detached containers use `exec_detached` |
| `backend-ptrace` | Phase 2 backend | `probe::run` measures a device; `check_host` refuses a host that cannot trace; `exec` runs a static or dynamic aarch64 guest or a shebang, rewrites dirfd and `AT_FDCWD` paths, returns guest `getcwd`, emulates hard links, presents virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar, emulates refused `chown` and `mknod`, repairs seccomp `SIGSYS`, follows threads and child processes, answers `/proc/self/exe`, and translates pathname Unix sockets |
| `graft` (`crates/cli`) | Command-line entry | `graft run` pulls if needed, prepares a container, runs it with `proot` by default or with the ptrace tracer when `--backend native` is set, and returns the guest’s status; `graft tui` runs the same sequence from a terminal screen; `graft run -d`, `ps`, `logs`, `stop`, and `rm` manage detached containers; `graft selftest --probe` prints the device probe report |

Backlog ids in the repository (`oci-registry-pull`, `ptrace-device-probe`, and the rest) match these lessons. Planned work is listed in [../feature-backlog.md](../feature-backlog.md).

## Tools for the host exercises

A Linux shell, `python3`, and `rustc` / `cargo` are enough for the host examples. Optional: `curl`, `sha256sum`, `tar`, `readelf`, `strace`, and a C compiler.

Do not install Graft features from these notes. They are for learning the ideas behind Graft’s features.
