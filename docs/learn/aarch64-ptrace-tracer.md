# aarch64 ptrace tracer

## What this feature is

Phase 2 replaces `proot` with Graft’s own tracer. The tracer starts the guest as a child, asks the kernel to stop that child at interesting events, and inspects or adjusts the child’s registers and memory before letting it continue.

`ptrace` is the Linux syscall for that relationship. One process, the **tracer**, observes another, the **tracee**. Graft traces only its own child. The native backend uses this to translate paths, repair blocked syscalls, and present a fake root. It is a compatibility shim, not a security boundary.

In `backend-ptrace`:

- `src/tracer.rs` — tracer loop for path rewrite, `SIGSYS` repair, and loader exec
- `src/sys/` — `ptrace`, `waitpid`, regset, memory, and raw syscall wrappers
- `src/probe.rs` — the device probe
- `src/lib.rs` — `PtraceBackend::exec` runs a static or dynamic aarch64 guest, or a shebang

Plan Section 5.1 is the spec. The first Phase 2 slice, `ptrace-device-probe`, checks on the phone that `PTRACE_TRACEME`, register access, syscall cancel, `process_vm_readv`, child `/proc`, and `SIGSYS` work before the VFS grows. See [The device probe](ptrace-device-probe.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, modules `tracer` and `sys` |
| Plan | Section 5.1 Tracer core; Phase 2 milestone 1 |
| Status | The probe’s `sys` wrappers exist. `tracer` and `PtraceBackend::exec` run path rewrite, dirfd resolution, guest `getcwd`, hard-link emulation, virtual uid 0, sidecar `stat` patching, seccomp `SIGSYS` repair, shebang, guest-loader exec, `/proc/self/exe`, threads, fork, non-leader `execve`, and ordinary signals. |
| Device | Syscall rewriting for Graft is **aarch64 Android**. A host exercise can trace a child on a normal Linux machine to learn the stop/continue loop. |

## Concepts

### The handshake

The usual start, shared by `proot` and `strace`:

1. The parent forks.
2. The child calls `PTRACE_TRACEME`, then raises `SIGSTOP` (or otherwise stops).
3. The child `exec`s the guest program.
4. The parent `waitpid`s and sees the stop.
5. The parent sets ptrace options, then resumes the child.

`PTRACE_TRACEME` means “my parent may trace me.” It is called by the child, before `exec`.

### Stops and wait

The kernel stops the tracee and notifies the tracer. The tracer collects the stop with `waitpid`. Graft’s loop uses `waitpid(-1, &status, __WALL)` so it can wait for any traced thread, including clone children.

Useful options from the plan:

| Option | Why |
| --- | --- |
| `PTRACE_O_TRACESYSGOOD` | Syscall stops are distinguishable from other traps |
| `PTRACE_O_TRACECLONE`, `TRACEFORK`, `TRACEVFORK` | New threads and processes become tracees too |
| `PTRACE_O_TRACEEXEC` | `execve` is reported as an event |
| `PTRACE_O_EXITKILL` | If the tracer dies, tracees are killed rather than left running unsupervised |

`PTRACE_O_TRACESECCOMP` is only for the optional accelerator, which stays off until native correctness tests pass.

Resume choices:

- `PTRACE_CONT` — continue until the next signal or event
- `PTRACE_SYSCALL` — continue until the next syscall entry or exit

A path-rewriting tracer uses `PTRACE_SYSCALL` for the calls it must see. Most other calls can be left alone once the design says they pass through.

### Syscall entry and exit

With syscall tracing, the child stops twice per syscall: once before the kernel runs it, once after. At entry, registers hold the syscall number and arguments. At exit, a register holds the return value.

On aarch64 Linux:

- `x8` holds the syscall number at entry
- `x0`–`x5` hold arguments
- `x0` holds the return value at exit
- the instruction that enters the kernel is `svc #0`

The number the kernel actually dispatches is stored in `pt_regs.syscallno`. That detail matters for cancel; see [syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md).

`PTRACE_GET_SYSCALL_INFO` (Linux 5.3) reports whether a stop is entry or exit. Some Android 12 devices still run older kernels where that request is missing. The plan’s fallback is `TRACESYSGOOD` plus a per-thread bit that remembers “the next syscall stop is the exit.”

### Per-thread state

A thread id (TID) is what `waitpid` reports. Graft keeps state per TID, at least:

- `Running`
- `InSyscall { nr, orig_args, skip }`

A child can stop with `SIGSTOP` before the parent has seen `PTRACE_EVENT_CLONE` or `FORK`. The plan keeps a pending-stop map so that early stop is not lost.

One tracer thread owns all mutation. Tracee threads may run at the same time. That is why scratch memory is per TID; see [scratch memory](scratch-memory.md).

### Registers and memory

The tracer reads and writes registers with `PTRACE_GETREGSET` / `PTRACE_SETREGSET`. `NT_PRSTATUS` is the general-purpose register set. On Android, the plan uses `libc` for these calls inside `backend-ptrace::sys` only, because the `nix` helpers for these regsets are not available for `aarch64-linux-android`.

Reading a path string means reading the tracee’s memory. The fast path is `process_vm_readv` / `process_vm_writev`. The fallback is `PTRACE_PEEKDATA` / `POKEDATA`. Some Android contexts have returned `EPERM` for `process_vm_readv` even when ptrace worked, so the device probe tries both.

### aarch64 only

Graft traces `linux/arm64` guests on aarch64. Syscall numbers differ by architecture. An x86_64 desktop uses different registers (`rax` / `orig_rax`) and different numbers. Host exercises below teach the stop loop. They are not a port of Graft’s aarch64 register code.

## Example you can run on a Linux host

This C program traces its own child, prints each syscall stop, and continues. It does not rewrite anything. Run it on a normal Linux machine.

```bash
cat > /tmp/graft-trace.c << 'EOF'
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <sys/ptrace.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>
#include <sys/user.h>

int main(void) {
    pid_t child = fork();
    if (child == 0) {
        if (ptrace(PTRACE_TRACEME, 0, 0, 0) < 0) {
            perror("TRACEME");
            _exit(1);
        }
        raise(SIGSTOP);
        execl("/bin/true", "true", (char *)NULL);
        perror("execl");
        _exit(127);
    }

    int status = 0;
    if (waitpid(child, &status, 0) < 0) { perror("wait"); return 1; }
    if (ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACESYSGOOD) < 0) {
        perror("SETOPTIONS");
        return 1;
    }

    int stops = 0;
    for (;;) {
        if (ptrace(PTRACE_SYSCALL, child, 0, 0) < 0) { perror("SYSCALL"); return 1; }
        if (waitpid(child, &status, 0) < 0) { perror("wait"); return 1; }
        if (WIFEXITED(status)) {
            printf("child exited %d after %d syscall stops\n", WEXITSTATUS(status), stops);
            break;
        }
        if (WIFSIGNALED(status)) {
            printf("child killed by signal %d\n", WTERMSIG(status));
            break;
        }
        if (WIFSTOPPED(status)) {
            int sig = WSTOPSIG(status);
            if (sig == (SIGTRAP | 0x80)) {
                stops++;
            } else {
                /* A signal-delivery stop. Resume and let the child see ordinary signals. */
            }
        }
    }
    return 0;
}
EOF
cc -o /tmp/graft-trace /tmp/graft-trace.c && /tmp/graft-trace
```

Expected: the child runs `/bin/true` and the tracer prints an exit line with a positive syscall-stop count. Each syscall produces two stops, so the count is even. Exact counts vary by libc and kernel.

If `TRACEME` fails with `Operation not permitted`, this environment does not allow the exercise. That is the same class of failure the phone probe must report.

Observe the same idea with the system tool, still only on your own process:

```bash
strace -c /bin/true
```

`strace` is a tracer. The summary counts syscalls. Graft’s Phase 2 loop is a specialized tracer, not a general `strace` replacement.

### Needs an Android phone

`graft selftest --probe` checks `PTRACE_TRACEME`, `GETREGSET`, cancelling one syscall, `process_vm_readv`, `/proc/<child>/cwd`, and `SIGSYS` from a blocked syscall. It also confirms that the blocked call’s entry stop comes before `SIGSYS` and whether a `-1` cancel raises `SIGSYS`. Desktop Linux usually does not install the Android app seccomp filter, so the `SIGSYS` half of the probe is not reproduced by the C program above. Record probe results per device: Android version, kernel, page size, and which requests worked.

Page size is a runtime value: `getconf PAGE_SIZE`. The runner itself is linked for 16 KB pages. Guest ELF behavior on a 16 KB kernel is a separate probe; see the plan’s open decision on a userspace ELF mapper. Do not treat that mapper as part of this lesson.

## Exercises

### 1. Who calls TRACEME?

In the handshake, which process calls `PTRACE_TRACEME`, and when relative to `exec`?

**Check.** The child calls it, before `exec`. The parent waits, then sets options.

### 2. Count stops

Run `/tmp/graft-trace`. Is the printed stop count odd or even? Why?

**Check.** Even, if every syscall was seen as an entry stop and an exit stop and `/bin/true` did not die mid-syscall. `PTRACE_SYSCALL` stops on both sides.

### 3. Name the aarch64 registers

At syscall entry on aarch64, which register holds the syscall number, and which holds the first argument? At exit, which register holds the return value?

**Check.** Number in `x8`. First argument in `x0`. Return value in `x0`.

### 4. Read the crate layout

List the modules declared by `crates/backend-ptrace/src/lib.rs`, name the ones that contain code, and quote what `PtraceBackend::exec` returns.

**Check.** `elf`, `mem`, `probe`, `procfs`, `scratch`, `seccomp`, `sys`, `syscalls`, `tracer`. `exec` runs one static aarch64 guest. `seccomp` is the `SIGSYS` repair table.

### 5. Probe before VFS

Why does the plan run `selftest --probe` on the phone before implementing path translation?

**Check.** If the device denies ptrace, regsets, memory reads, or child `/proc`, the native backend cannot work. Finding that out first avoids building a large VFS on a device that cannot trace. Record the probe output for the device matrix.

## Scope

Trace only processes you start. The exercises do not attach to other users’ processes, and Graft’s design does not either: the runner is the parent of the guest.
