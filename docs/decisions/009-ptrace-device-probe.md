# 009 — Device probe for the native ptrace backend

## Context

The native backend depends on kernel behavior that varies between Android devices: whether an app may trace its child, which register sets exist, whether tracee memory and `/proc` are readable, and how the device's seccomp filter raises `SIGSYS`. Those facts should be measured on a phone before path translation is written. `backend-ptrace` was an empty scaffold.

## Decision

- **Gate.** The probe was implemented before the Phase 1 `device_run` test had passed on a phone. `ptrace-path-slice` starts only after that test has passed on a phone and one phone's probe output has been recorded.
- **Command.** `graft selftest --probe` lives in the existing binary. Bare `graft selftest` is a usage error until `cli-selftest` exists. The command does not touch the store or `proot`.
- **Placement.** `backend_ptrace::probe::run` runs the probe and returns a `ProbeReport`. `cli` parses the command and renders the report. `oci-core`, `runtime-api`, and `backend-proot` are unchanged.
- **Hosts.** The probe runs on aarch64 Linux and aarch64 Android. Other targets exit 125.
- **Child.** The probe forks a copy of Graft. The child issues only raw syscalls through `svc #0` and never returns to normal code. It sets `PR_SET_PDEATHSIG`, resets `SIGSYS`, starts its own session with `setsid`, changes to `/`, calls `PTRACE_TRACEME`, and stops itself with `SIGSTOP`. A failed `PTRACE_TRACEME` is reported through a pipe.
- **Reporting from the child.** After each call under test, the child issues `getpid` with the observed result in `x0`, and the tracer reads it at that entry stop.
- **Regsets.** At the initial `SIGSTOP`, `NT_ARM_SYSTEM_CALL` only has to read 4 bytes, because arm64's `do_signal` resets `syscallno` to `-1` before delivering a signal. Its value is checked at the first `getpid` entry stop, where it must be `172`.
- **Stop classification.** The first syscall stop after the handshake is the entry of the first `getpid`. `tgkill` has already passed its exit tracing point before `SIGSTOP` is delivered. `PTRACE_GET_SYSCALL_INFO` decides entry or exit when it works. Otherwise the tracer alternates and requires `x7` to agree. A wrong `PTRACE_GET_SYSCALL_INFO` answer fails `syscall_info` and switches to the fallback.
- **Cancel.** `dup3` onto an unused descriptor is cancelled by writing `-1` through `NT_ARM_SYSTEM_CALL`, and `-ENOENT` is written to `x0`. The child must observe `-ENOENT`, and a following `close` must return `-EBADF`. A `SIGSYS` caused by the cancel is swallowed and `x0` is restored.
- **SIGSYS candidates.** Twenty syscalls are called with harmless arguments. A trapped call is expected as entry stop, exit stop, then `SIGSYS` with matching siginfo. The tracer replaces the result with `-ENOSYS`. If no candidate is trapped, `sigsys_order` is `not_observed` and the probe still passes.
- **Memory.** `process_vm_readv`, `process_vm_writev`, `PTRACE_PEEKDATA`, and `PTRACE_POKEDATA` are each tried. One working read path and one working write path are required. The probe wraps its `process_vm_*` calls in a temporary `SIGSYS` handler that turns a trap into `-ENOSYS`. Memory access takes a handle borrowed from the owned child, so safe code cannot write into the tracer itself. On aarch64 the tracer clears the top byte of buffer addresses, where bionic puts heap pointer tags.
- **Identity.** Architecture, OS, Android release and SDK, kernel release, page size, and seccomp mode are recorded. The 16 KB guest `execve` check is left to `ops-device-matrix`.
- **Output and status.** Stable `key=value` lines with `probe.version=1`. Exit 0 when no check failed, 1 otherwise, and 125 for usage, unsupported host, and setup errors.
- **Limits and cleanup.** The probe has a 10-second deadline and accepts at most 1000 stops. Waits poll with `WNOHANG` and sleep between polls. A drop guard kills a live child and waits up to 2 seconds to reap it.
- **Reusable core.** `sys/`, `mem.rs`, and `procfs.rs` hold only what the probe needs and are the start of the tracer core. `unsafe` is denied outside `sys/`. The other modules and `PtraceBackend::exec` stay stubs.
- **Testing.** The probe logic drives a crate-private trait, so a scripted tracee tests it on every architecture. The architecture-neutral wrappers are compiled and tested for real on x86_64 Linux and aarch64. The aarch64-only code is type-checked from x86_64.

## Alternatives considered

- A separate probe binary. Rejected: Graft is one binary, and `cli-selftest` can later include this report.
- Executing a helper program as the child. Rejected: a forked child that runs a fixed raw-syscall script needs no second binary and gives the tracer known buffer addresses.
- Cancelling by changing `x8`. Rejected: the kernel's syscall number is `syscallno`, which `NT_ARM_SYSTEM_CALL` sets.
- Failing when no syscall is trapped. Rejected: aarch64 Linux hosts have no Android filter, and the other checks still matter.
- Running the real probe on x86_64. Rejected: the checks are about aarch64 registers and the arm64 syscall path.
- JSON output. Rejected: `key=value` lines are easy to read on a phone and to grep.
- Probing remote `mmap` injection now. Deferred to `ptrace-path-slice`.

## Consequences

- On x86_64 development machines the aarch64 child script, regset access, `PTRACE_GET_SYSCALL_INFO`, and the `SIGSYS` guard are only type-checked. They were run once on an aarch64 Linux 6.12 kernel under `qemu-system-aarch64`, including a seccomp trap filter. The phone run is manual.
- The host tests fail where tracing a child is forbidden.
- Running the probe under `strace` or another tracer makes `PTRACE_TRACEME` fail.
- The candidate list reflects AOSP 11–16 and does not cover every syscall.
- The `SIGSYS` guard changes a process-wide disposition for a moment, so guards are serialized with a mutex.
- Polling waits add a little latency to each stop, which is acceptable for a one-shot probe.
