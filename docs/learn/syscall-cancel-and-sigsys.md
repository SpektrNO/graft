# Syscall cancel and SIGSYS

## What this feature is

Sometimes the tracer must stop a syscall from running and supply the result itself. Examples: the guest asked for a path that should fail with `ENOENT`, or Android’s seccomp filter refused the call and the guest must see a normal errno instead of dying.

Two mechanisms show up in Graft:

1. **Cancel** a syscall that already stopped at entry, by telling the kernel to skip it, then writing the return value.
2. **Repair `SIGSYS`**, which is how Android reports a blocked syscall. The call never arrives as a normal syscall-entry stop.

On `main`, `crates/backend-ptrace/src/seccomp.rs` and `src/syscalls.rs` are stubs. Plan Decision 3 and Section 5.5 are the spec. Backlog ids: `ptrace-device-probe` (cancel once, observe `SIGSYS`) and `ptrace-sigsys` (the repair table).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, modules `syscalls` and `seccomp` |
| Plan | Decision 3; Decision 6 (which calls return `ENOSYS` or `EPERM`); Section 5.5 |
| Status | Stub |
| Device | `NT_ARM_SYSTEM_CALL` and Android `SIGSYS` are proven on aarch64 Android. A desktop can demonstrate seccomp `SIGSYS` for a process you start, with a small filter you install yourself. |

## Concepts

### The dispatched syscall number is not “whatever x8 is now”

On arm64, the kernel dispatches `pt_regs.syscallno`. Writing the general-purpose registers with `NT_PRSTATUS` updates `x0`–`x30` and does not retarget the syscall. To change or cancel the call, the tracer writes `NT_ARM_SYSTEM_CALL` (`0x404`).

Cancel sequence from the plan:

1. Read registers with `GETREGSET NT_PRSTATUS`.
2. Write `NT_ARM_SYSTEM_CALL` with `int32 -1` (`NO_SYSCALL`).
3. Set `regs[0]` (`x0`) to the result the guest should see: `0`, or a negative errno such as `-ENOENT`.
4. Write `NT_PRSTATUS`.
5. Resume with `PTRACE_SYSCALL`.

Always set `x0`. If the tracer skips the call and leaves `x0` alone, the guest can observe the original first argument as if it were the return value. The kernel’s own skip path defaults a bare skipped syscall to `-ENOSYS`; a tracer skip still has to write the value it intends.

Do not cancel by poking `x8`. Changing `x8` alone does not change `syscallno`.

To retarget the call to a different real syscall, write `NT_ARM_SYSTEM_CALL` with the new number. That is how a tracer can turn one call into another. Graft uses that only as the plan describes, for example re-issuing a safer form of a blocked call.

### The exit stop still happens

A skipped call still produces a syscall-exit stop under `PTRACE_SYSCALL`. The tracer treats that exit as already completed. It does not run the normal exit handler unless the skip was “emulate and return,” and even then the result was already written.

### Restart codes are not errnos

If a real syscall exits with a kernel restart code (`-ERESTARTSYS` and the nearby values, `-512` and below), the tracer leaves registers alone. Those values tell the kernel to restart the call, often because a signal arrived and `SA_RESTART` applies. Replacing `x0` or `pc` at that stop breaks restart. The tracer must not invent a restart code as a fake return either.

### SIGSYS is a different door

Since Linux 4.8, seccomp runs in an order that matters here. Android’s app filter uses `SECCOMP_RET_TRAP`, which raises `SIGSYS` with `si_code == SYS_SECCOMP`. The blocked call does not appear as a ptrace syscall-entry stop.

The tracer must handle that signal stop as a first-class event:

- read `si_syscall`
- emulate the call, or choose `-ENOSYS` / `-EPERM`
- suppress the signal so the guest does not receive `SIGSYS`
- set `x0`
- resume

An in-process signal handler is not enough for glibc guests. Thread start calls `set_robust_list` and `rseq` with signals blocked, and the process dies if `SIGSYS` is fatal. The ptrace stop still happens, which is why the tracer, not the guest, repairs it.

`seccomp.rs` owns a table from syscall number to action: `Enosys`, `VirtualCred`, `EmulateOpenat`, `Eperm`. Unknown trapped syscalls become `ENOSYS`, and the number is logged once.

If the action needs a path, the faulting registers still hold the arguments. The tracer translates the path, then either re-issues a safe call (`openat` instead of `openat2`, `faccessat` instead of `faccessat2`) or performs the check itself. Incomplete `openat2` emulation returns `ENOSYS` so libc can fall back to `openat`.

### Which calls are cancelled or stubbed

Decision 6 is the coverage list. In short:

- Path and identity calls are translated or emulated (`openat`, `newfstatat`, `execve`, credential getters, and the rest of that list).
- Calls that would bypass translation, or that Android blocks and libc can live without, return `ENOSYS` or `EPERM`: `io_uring_*`, `name_to_handle_at`, `clone3` where blocked, `mount`, guest `ptrace`, and similar.
- Many data-path calls pass through: `read`, `write`, `futex`, `mmap`, and others named in the plan. Intercept them only if measurement shows a leak.

`ENOSYS` means “this kernel call is not available,” which lets libc try an older call. `EPERM` means “refused.” The choice is part of the table, not an accident of the signal.

## Example you can run on a Linux host

### Observe ENOSYS from a normal failed lookup

```bash
python3 - << 'PY'
import os, errno
try:
    os.open("/tmp/graft-definitely-missing-file", os.O_RDONLY)
except OSError as e:
    print("errno", e.errno, errno.errorcode[e.errno])
PY
```

Expected: `ENOENT`. A tracer that emulates a missing guest path writes `-ENOENT` into `x0` after cancel. The guest libc turns that into the same `OSError`.

### Seccomp SIGSYS in your own process

This installs a filter that traps `getpid` in a child you start, then shows the fatal signal. It does not attach to any other process.

```bash
cat > /tmp/graft-sigsys.c << 'EOF'
#define _GNU_SOURCE
#include <errno.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

static void on_sys(int sig, siginfo_t *info, void *ctx) {
    (void)sig; (void)ctx;
    dprintf(STDERR_FILENO, "SIGSYS si_syscall=%d si_code=%d\n", info->si_syscall, info->si_code);
    _exit(42);
}

int main(void) {
    struct sigaction sa = {0};
    sa.sa_sigaction = on_sys;
    sa.sa_flags = SA_SIGINFO;
    sigaction(SIGSYS, &sa, NULL);

    /* Trap getpid. Allow every other syscall. This filter applies only to this process. */
    struct sock_filter code[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_getpid, 0, 1),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_TRAP),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    struct sock_fprog prog = { .len = 4, .filter = code };
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &prog) != 0) {
        perror("seccomp");
        return 1;
    }
    syscall(SYS_getpid);
    return 0;
}
EOF
cc -o /tmp/graft-sigsys /tmp/graft-sigsys.c && /tmp/graft-sigsys; echo "exit $?"
```

Expected: a line `SIGSYS si_syscall=...` and exit 42 from the handler. On x86_64, `SYS_getpid` is 39. On aarch64 it is 172. The `si_syscall` value is the host’s number.

This handler runs inside the process, which is enough to **see** `SIGSYS`. Graft cannot rely on a guest handler: Android’s blocked calls include ones libc issues with signals blocked. The tracer sees the stop even then.

If `seccomp` fails with `EINVAL` or `EPERM`, this kernel or environment does not allow the exercise. Skip it; the Python `ENOENT` example still stands.

### Needs an Android phone

The Graft probe must show, on the device:

- cancel one syscall with `NT_ARM_SYSTEM_CALL` and observe the chosen return value
- a blocked syscall such as `set_robust_list` or `rseq` arrives as `SIGSYS`
- the architecture is aarch64, so the cancel register is `NT_ARM_SYSTEM_CALL`, not an x86 `orig_rax` poke

Desktop seccomp is a teaching model. Android’s zygote filter is the real policy the native backend must repair. The allowlist changes by Android release; the probe records what this device actually traps. The repair table is data.

## Exercises

### 1. Order the cancel

Put these in the order the plan requires: write `x0`, resume with `PTRACE_SYSCALL`, read `NT_PRSTATUS`, write syscall number `-1` through `NT_ARM_SYSTEM_CALL`, write `NT_PRSTATUS`.

**Check.** Read `NT_PRSTATUS`. Write `NT_ARM_SYSTEM_CALL` = `-1`. Set `x0`. Write `NT_PRSTATUS`. `PTRACE_SYSCALL`.

### 2. Why x0 is mandatory

The tracer sets `syscallno` to `-1` and resumes without writing `x0`. The guest had passed path pointer `0x7000` as the first argument. What can the guest observe as the syscall result?

**Check.** It can observe the original first argument, `0x7000`, as the return value. The tracer must write the intended result into `x0`.

### 3. Entry stop versus SIGSYS

A guest calls `openat`, which is allowed, and later `set_robust_list`, which the Android filter traps. Which event does the tracer see for each?

**Check.** `openat`: syscall-entry stop, then syscall-exit stop, if the tracer is using `PTRACE_SYSCALL`. `set_robust_list`: a `SIGSYS` stop with `si_code == SYS_SECCOMP`, not a normal entry stop.

### 4. Restart

At a syscall-exit stop, `x0` is `-512`. What should the tracer do with the registers?

**Check.** Leave them alone so the kernel can restart the syscall. Do not replace `-512` with a Graft errno.

### 5. Read the stub

What does `crates/backend-ptrace/src/seccomp.rs` say on `main`, and which backlog feature implements the repair table?

**Check.** The file is a stub: `Android SIGSYS repair table. Stub.` The feature is `ptrace-sigsys`. Cancel itself is first proven by `ptrace-device-probe`.

## Scope

The host example traps a syscall only inside a process you compiled and started. The lesson is how Linux reports a refused syscall and how a tracer answers it. It is not a guide to weakening Android’s app filter. Graft’s repair exists so a guest libc can run; blocked calls become `ENOSYS`, `EPERM`, or an emulated result, and `SIGSYS` is not delivered to the guest.
