# 010 — Static absolute-path translation and scratch slots

## Context

The device probe measured tracing, cancel, memory access, and `SIGSYS` on a phone. The next Phase 2 milestone is one statically linked aarch64 guest that opens files through translated paths. `PtraceBackend::exec` was still a stub, and runtime path resolution did not exist.

## Decision

- **Invocation.** `PtraceBackend::exec` runs this slice. `graft run --backend native` stays rejected until `cli-backend-select`. The device test calls the backend with a constructed `RuntimeSpec`.
- **Resolver.** `oci_core::RuntimePath` canonicalizes a guest path in guest space, follows or refuses the last symlink, applies longest-prefix binds, and returns a host path. `oci-core` stays free of ptrace. `backend-ptrace` depends on `oci-core`.
- **Guest.** The entrypoint must be a static aarch64 ELF with no `PT_INTERP`. Shebang and dynamic loaders stay with `ptrace-loader-exec`. The device fixture reads `argc` from the initial stack pointer passed by `path_slice_start.S`, because a C prologue moves `sp` before `_start` can read the stack.
- **Syscalls.** `openat` and `newfstatat` rewrite absolute paths and `AT_FDCWD` relative paths. `chdir` is translated and updates the tracked guest cwd. A relative path with another dirfd, and `openat2`, are cancelled with `-ENOSYS`.
- **Scratch.** After `PTRACE_EVENT_EXEC`, the first guest syscall is rewritten into `mmap` of one 8 KiB slot. The original registers and `syscallno` are restored, `pc` is rewound by 4, and the original syscall is replayed. Host paths are written into that slot. `sp` is not changed.
- **Pre-exec syscalls.** The child's `chdir` and `execve` use already translated host paths and are not rewritten as guest paths.
- **`execve` `EACCES`.** The phone returned errno 13 for a mode `755` static guest under Termux app storage. `$HOME`, `$PREFIX`, and `$PREFIX/tmp` are the same app-data tree, and Termux private storage is not mounted `noexec`. The tracer and the child do not clear the execute bit. The child issues a raw `execve`, which does not go through `termux-exec`. When that call returns `EACCES` and the file mode still has an execute bit, the child maps the static image, builds the initial stack, stops with `SIGSTOP` so the tracer can treat the guest as started, and jumps to the entry point. A missing execute bit still fails, and the failure message still includes the `execve` errno.
- **Cancel.** A `-1` cancel writes the intended `x0`. A `SIGSYS` with `si_syscall == -1` is swallowed and `x0` is restored. Other guest `SIGSYS` deliveries are left for `ptrace-sigsys`.
- **Hard links, fake root, threads.** Deferred.
- **Testing.** Resolver and syscall classification run on every host. Real `exec` runs on aarch64. The ignored `device_path_slice` test installs the checked-in freestanding guest.

## Alternatives considered

- Enabling `--backend native` in this slice. Rejected: `cli-backend-select` is a later feature.
- Implementing hard-link emulation now. Rejected: this slice only opens, stats, and changes directory.
- Repairing every guest `SIGSYS`. Rejected: that is `ptrace-sigsys`.
- Stack scratch below `sp`. Rejected as the default: aarch64 has no red zone. Remote `mmap` injection succeeded on an aarch64 Linux 6.12 kernel under `qemu-system-aarch64`.
- Implementing dirfd resolution now. Rejected: `-ENOSYS` until `ptrace-vfs`.
- Moving the guest from `$HOME` to `$PREFIX` as the only fix. Rejected: both paths are app-data files, so a denial of `execve` on one is a denial on the other.
- Starting the static guest through `/system/bin/linker64`. Rejected: that trampoline loads a dynamic Android binary, and this slice accepts only a static ELF with no `PT_INTERP`.

## Consequences

- A guest that issues a trapped syscall such as `rseq` can still die with `SIGSYS` until `ptrace-sigsys`.
- `backend-ptrace` now depends on `oci-core`, so an Android type-check of the backend pulls `ring` and needs the NDK C compiler.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_path_slice` is manual. Remote `mmap` injection is proven on aarch64 Linux under qemu, not yet on the recorded Android phone.
- A phone that denies `execve` of the guest file can still run this slice through the userspace start. That path is a host compatibility measure. Graft is not a sandbox.
