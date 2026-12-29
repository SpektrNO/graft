# 011 — Android seccomp SIGSYS repair

## Context

The device probe recorded that this phone traps several syscalls with `SIGSYS` after an entry stop and an exit stop. The path slice runs one static aarch64 guest, but a guest `SIGSYS` whose `si_syscall` is not `-1` was still delivered. Glibc thread start issues `set_robust_list` and `rseq` with signals blocked, so an in-process handler cannot save that guest. The ptrace stop still happens.

## Decision

- **When to repair.** Repair only on `SIGSYS`. An allowed call keeps the kernel result. `io_uring_*` and handle calls are not cancelled at entry.
- **Table.** `backend-ptrace` `seccomp.rs` maps a trapped syscall number to `-ENOSYS` or `-EPERM`. Unknown trapped numbers, including `si_syscall == -1` with no pending cancel, return `-ENOSYS`. The first repair of each unknown number writes one stderr line: `graft-ptrace: trapped syscall N repaired as ENOSYS`.
- **Named results.** Trapped `accept` returns `-ENOSYS`. Trapped credential setters, including `setuid`, return `-EPERM` with no virtual-cred update. Trapped `clone3`, `faccessat2`, `fchmodat2`, and `pidfd_getfd` return `-ENOSYS`. Trapped mount and namespace calls return `-EPERM`. Guest `ptrace` and `seccomp(SECCOMP_MODE_FILTER)` stay until they trap, then return `-EPERM`.
- **Cancel.** A `SIGSYS` with `si_syscall == -1` after this tracer cancelled a syscall is still swallowed, and the remembered `x0` is written again. `SECCOMP_RET_TRAP` rolls `x0` back to the first argument, so the tracer always writes the intended result at the `SIGSYS` stop.
- **Delivery.** A `SIGSYS` whose `si_code` is not `SYS_SECCOMP` is resumed with `SIGSYS`. Unreadable siginfo makes `exec` return an error and kill the guest.
- **Invocation.** `PtraceBackend::exec` applies this repair. `graft run --backend native` stays rejected. The ignored `device_sigsys` test calls the backend directly.
- **Unchanged.** Path-slice rewrite, scratch injection, `openat2` cancel, `oci-core`, and `runtime-api` stay as they were. Fake-root success, `accept` as `accept4`, and threads stay later features.

## Alternatives considered

- Cancelling Decision 6 stubs at entry even when the phone allowed them. Rejected: an allowed call keeps the kernel result.
- Returning 0 from trapped `setuid` and updating virtual credentials. Rejected: that change belongs to `ptrace-fake-root`.
- Re-issuing trapped `accept` as `accept4`. Rejected: that belongs to `ptrace-unix-sockets`. `-ENOSYS` lets a static guest survive.
- Delivering unknown trapped syscalls as `SIGSYS`. Rejected: a guest that treats `SIGSYS` as fatal should never see the signal.
- Installing a guest `SIGSYS` handler. Rejected: glibc issues `set_robust_list` and `rseq` with signals blocked.

## Consequences

- A static guest under `PtraceBackend::exec` can survive the recorded traps. `rseq` and `set_robust_list` return `-ENOSYS` when they trap.
- Allowed `setresuid`, `clone3`, `faccessat2`, and the other recorded allowed calls keep the kernel result on this phone.
- `openat2` stays cancelled with `-ENOSYS` even though this phone allowed it.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_sigsys` is manual.
- Graft remains a compatibility shim, not a security sandbox.
