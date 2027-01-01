# 012 — Shebang, guest-loader exec, and /proc/self/exe

## Context

The path slice runs one static aarch64 guest. A dynamic binary names `PT_INTERP`, and the kernel opens that path in the host namespace. `/lib/ld-musl-aarch64.so.1` is a guest path. A shebang entrypoint was rejected as not ELF. Guest `execve` was not intercepted, and `readlinkat` of `/proc/self/exe` was not rewritten. After a loader rewrite the kernel’s `/proc/self/exe` names the loader.

## Decision

- **Start.** The parent classifies the resolved file. A shebang is resolved in guest space. A dynamic ELF execs the host path of the guest loader with `[guest_interpreter_path, "--argv0", original_argv0, guest_path_of_program, args...]`. A static ELF still execs its translated host path. Later guest `execve` uses the same classifier. `execveat` returns `-ENOSYS`.
- **Shebang.** Follow Linux: optional spaces after `#!`, interpreter token, one optional argument, interpreter resolved in guest space, relative interpreter against tracked guest cwd, recursion cap 4, overflow `ELOOP`.
- **`/proc/self/exe`.** Remember the guest path of the ELF that ran, including a static start. Answer `readlinkat` of `/proc/self/exe`, `/proc/<pid>/exe`, `/proc/thread-self/exe`, and `/proc/<pid>/task/<tid>/exe`. Other `readlinkat` paths stay with `ptrace-vfs`. Do not patch `AT_EXECFN` until a named guest test fails.
- **Scratch.** Grow the mapping when rewritten `execve` paths or argv do not fit 8 KiB. After a successful exec the mapping is allocated again.
- **`EACCES`.** Initial start reuses the userspace start when the file the child was told to exec has no `PT_INTERP` and an execute bit. For a rewritten dynamic start that file is the guest loader. The mapper applies `RELATIVE`, `GLOB_DAT`, `JUMP_SLOT`, and `ABS64` relocations so that loader can start. Segments are mapped from the file, and the initial stack includes the credential auxv entries musl reads. A dynamic userspace start also maps the guest program and enters the loader as its interpreter: `AT_PHDR` names the guest, `AT_BASE` is the loader, and `AT_ENTRY` is the guest entry. musl then treats the guest as already mapped. Command-mode mapping is not used for that start, because musl reserves one file mapping from the first `PT_LOAD` through the last, and the checked-in guest is shorter than that reservation. A page wholly past the end of the file raises `SIGBUS` if it is touched. A userspace start does not replace the address space. Before the jump it resets caught signals and unmaps the host `linker64`. Bionic stays mapped until the jump, because the graft child is still dynamically linked and the mapper calls bionic while it reads `/proc/self/maps`. The musl loader switches `TPIDR_EL0` to its own TLS; a later entry into the leftover Android linker then faults, which is what the phone showed after the guest RELRO `mprotect`. The static guest does not switch the thread pointer. A later guest `execve` that returns `EACCES` uses the same userspace start: a static image is mapped as the program, and a rewritten dynamic image maps the guest loader and the guest, with the loader entered as the interpreter. The tracer treats the later call as that `EACCES` when either the register return or the syscall-exit value is errno 13. A prepared image that cannot be read, or that is not a static aarch64 ELF, is a Graft error. It is not returned to the guest as `EACCES`.
- **Fixtures.** The device test installs a checked-in dynamic musl guest and the musl loader it names. musl is MIT; the copyright file sits next to the loader. Alpine `sh` and glibc stay later gates. Host tests still build the same rewrite for a glibc `PT_INTERP` string.
- **Unchanged.** Path-slice rewrite, `SIGSYS` repair, `oci-core`, and `runtime-api` stay as they were. `--backend native` stays rejected. A 16 KB `ENOEXEC` is reported; this slice does not add a mapper. Play Store Termux `/system/bin/linker64` stays out of scope.

## Alternatives considered

- Letting the kernel `execve` the guest dynamic binary unchanged. Rejected: the kernel would open `PT_INTERP` on the host.
- Putting the host path of the program in the rewritten argv. Rejected: the loader’s later `openat` uses guest paths, and the path slice already rewrites those.
- Implementing `execveat` in this slice. Rejected: no named guest needs it yet; `-ENOSYS` is enough.
- Patching `AT_EXECFN` now. Rejected: add that only if a guest test shows the auxv path is what the runtime uses.
- A userspace mapper for 16 KB `ENOEXEC`. Rejected: report the errno until a 16 KB probe shows stock images fail that way.

## Consequences

- `PtraceBackend::exec` can start a shebang or dynamic aarch64 guest whose loader lives in the rootfs.
- Original `argv[0]` survives through `--argv0`, so BusyBox multi-call dispatch still sees the guest name.
- `/proc/self/exe` reads return the guest ELF path, not the loader path.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_loader_exec` is manual.
- Graft remains a compatibility shim.
