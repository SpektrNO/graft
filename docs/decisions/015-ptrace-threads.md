# 015 — Threads, clone races, execve from a non-leader thread, and signals

## Context

The fake-root slice runs a static or dynamic aarch64 guest with virtual uid 0, sidecar `stat` patching, and `chown` / `mknod` emulation. `PtraceBackend::exec` still traces one TID. An extra process or thread ends `exec` with an error. `waitpid` waits only on the original child pid. Scratch is one slot. `clone` and `clone3` pass through. Phase 2 milestone 7 is threads, clone races, `execve` from a non-leader thread, and signals. ADR 014 left one TID here.

## Decision

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, D7 A, and D8 A on 2026-12-31.

- **New tasks (D1 A).** Follow threads, `fork` / `clone` without `CLONE_VM`, and `vfork`. Enable `TRACECLONE`, `TRACEFORK`, and `TRACEVFORK`. Resume `PTRACE_EVENT_VFORK_DONE` with signal 0. That stop is `SIGTRAP` on the vfork parent, and delivering it kills the shell.
- **`clone3` (D2 A).** Keep ADR 011: a trapped `clone3` returns `-ENOSYS`; an allowed `clone3` keeps the kernel result. Follow a task that an allowed `clone3` creates. Decode flags from guest `clone_args`.
- **Shared state (D3 A).** Threads in one group share guest cwd, virtual creds, sidecar, `O_CLOEXEC` side table, and remembered `/proc/self/exe`. A forked child copies that state and then owns its own copies. Sidecar writes stay atomic on one `meta_db`.
- **Signals (D4 A).** Resume a ptrace signal-delivery stop with that signal, except `SIGSYS` repair and the pre-start `SIGSTOP`. Catch `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` in the tracer and inject each caught signal into the guest.
- **Inject target (D5 A).** Inject a process-directed signal into the current thread-group leader.
- **`exec` return (D6 A).** Return when the original guest process exits or is killed. Then kill and reap remaining traced descendants.
- **Device depth (D7 A).** Freestanding static guest: thread create plus `openat` from both TIDs, `fork` plus `wait4`, non-leader `execve`, one delivered signal, and containment of `/system/bin/sh` from a worker or child.
- **Scratch grow (D8 A).** Start with enough slots for the current live TIDs of that `mm`. When the mapping is full, inject a larger mapping, copy live slot bytes, and use the new base. Slot size stays 8 KiB.
- **Unchanged.** Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, fake root, `openat2` `-ENOSYS`, `execveat` `-ENOSYS`, sidecar v1 bytes, and `runtime-api` stay as they were. `--backend native` stays rejected. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

## Alternatives considered

- Following threads only. Rejected: Alpine `sh` forks, and plan Section 5.1 names `TRACEFORK` and `TRACEVFORK`.
- Cancelling every `clone3` so libc falls back to `clone`. Rejected: this phone allows `clone3`, and an allowed call should keep the kernel result.
- Giving every TID its own cwd and virtual creds. Rejected: threads in one group share those on Linux.
- Delivering only ptrace signal stops, with no tracer catch. Rejected: the guest child called `setsid`, so a terminal `SIGINT` would not reach it.
- Waiting until every descendant exits before `exec` returns. Rejected: leftover children should not outlive the original guest process.
- Preallocating a fixed large slot count. Rejected: Decision 2 already grows scratch when a rewrite does not fit; live TID count uses the same grow idea.

## Consequences

- A guest under `PtraceBackend::exec` can create threads and child processes. The tracer follows every new TID, including a child stop that arrives before the clone event.
- A non-leader `execve` replaces the thread group. Ordinary signals, including `SIGINT` and `SIGTERM`, reach the guest.
- `oci-core` stays free of ptrace. `runtime-api` stays unchanged.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_threads` is manual.
- Host tests cover the pending-stop map, slot assignment, clone flag decode, and restart codes. Real multi-TID `exec` runs on aarch64.
- `PTRACE_SETOPTIONS` is applied on a new TID's first stop. The clone event can arrive while that TID is still running, and `setoptions` then fails with `ESRCH`.
- Process state stays keyed by the remembered thread-group id after a worker exits. Looking up a reaped TID as if it were a TGID loses the leader's state.
- A `clone` event uses the flags recorded at syscall entry. `clone(SIGCHLD)` is a new process, not a `CLONE_VM` thread.
- Caught signals are stored as `1 << signal`. Delivery injects that same signal number. Walking the mask from bit 0 as signal 1 injected `SIGUSR1` as `SIGSEGV`.
- A vfork child still shares the parent address space when the phone refuses `execve`. Before the later mapper runs, the tracer execs `/system/bin/linker64` so the child gets a private address space and the parent is released. The later mapper then starts the guest in that child. A child start does not become the session leader, so the child's exit does not end the shell.
- Native-tracer diagnostics stay off unless `graft --debug` is set.
- A later static `execve` that returns `EACCES` is started by mapping the image in the stopped tracee. A later dynamic `execve` uses the same loader mapping as the first start: the musl loader is mapped with its `RELATIVE`, `GLOB_DAT`, `JUMP_SLOT`, and `ABS64` relocations, the guest is mapped, and the loader is entered as the interpreter. The recorded phone denies `execve` of app-data files. The later start uses the register return or the syscall-exit value as evidence of that `EACCES`. A prepared image that cannot be mapped is a Graft error, not a guest `EACCES`. Returning that errno leaves the worker dead and the leader spinning after `signal`.
- Reaping the leader thread does not end remote memory access. The later userspace exec ends the leader while the worker is still stopped, and the next write must still reach that worker.
- An internal wait during that exec must restore the tracee handle to the surviving TID. `wait_any` otherwise leaves the handle on the reaped leader, and the next write fails with `ESRCH`.
- Sibling threads are stopped and left stopped, not killed with `SIGKILL` and not ended with `exit`. `SIGKILL` is process-directed, so killing the leader also kills the stopped worker. Ending the group leader with `exit` can hang the tracer: that leader thread stays unreaped while the worker lives, and a blocking wait for its death does not return. The leftover stopped threads die with the process on `exit_group`.
- `PTRACE_O_TRACEEXIT` still reports ordinary thread exits. The tracer resumes that stop so the exit can finish.
- A userspace exec keeps the surviving worker's TID in the task table. The kernel did not run `execve`, so `waitpid` still reports that worker TID.
- `PTRACE_EVENT_EXEC` after a non-leader `execve` is reported under the TGID. The former TID comes from `PTRACE_GETEVENTMSG`.
- The device guest is `-nostdlib -static-pie`. A kernel `execve` of that image maps it and does not apply `R_AARCH64_RELATIVE`. The `SIGUSR1` restorer address is taken with a PC-relative `ADR`, so a kernel start does not depend on a GOT relocator.
- Graft remains a compatibility shim.
