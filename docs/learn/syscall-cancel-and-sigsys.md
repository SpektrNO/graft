# Syscall cancel and SIGSYS

## What this feature is

Sometimes the tracer must stop a syscall from running and supply the result itself. Examples: the guest asked for a path that should fail with `ENOENT`, or Android’s seccomp filter refused the call and the guest must see a normal errno instead of dying.

Two mechanisms show up in Graft:

1. **Cancel** a syscall that already stopped at entry, by telling the kernel to skip it, then writing the return value.
2. **Repair `SIGSYS`**, which is how Android reports a blocked syscall. On Linux 4.8 and later, the tracer sees the call’s syscall-entry stop before `SIGSYS` arrives.

`crates/backend-ptrace/src/syscalls.rs` cancels `openat2` and a non-`AT_FDCWD` relative path. `src/seccomp.rs` is the repair table. `src/probe.rs` cancels one syscall and observes `SIGSYS` for `graft selftest --probe`; see [The device probe](ptrace-device-probe.md). Plan Decision 3 and Section 5.5 are the spec. Backlog ids: `ptrace-device-probe` (cancel once, observe `SIGSYS`) and `ptrace-sigsys` (the repair table). The repair itself is taught in [Android SIGSYS repair](ptrace-sigsys.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, modules `syscalls` and `seccomp` |
| Plan | Decision 3; Decision 6 (which calls return `ENOSYS` or `EPERM`); Section 5.5 |
| Status | The probe performs one cancel and observes `SIGSYS`. Path-slice handlers cancel selected calls. `seccomp.rs` repairs a trapped guest syscall. |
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
6. If the cancel raises `SIGSYS`, swallow the signal and write the intended result to `x0` again.

Always set `x0`. If the tracer skips the call and leaves `x0` alone, the guest can observe the original first argument as if it were the return value. The kernel’s own skip path defaults a bare skipped syscall to `-ENOSYS`; a tracer skip still has to write the value it intends.

Do not cancel by poking `x8`. Changing `x8` alone does not change `syscallno`.

To retarget the call to a different real syscall, write `NT_ARM_SYSTEM_CALL` with the new number. That is how a tracer can turn one call into another. Graft uses that only as the plan describes, for example re-issuing a safer form of a blocked call.

### The exit stop still happens

A skipped call still produces a syscall-exit stop under `PTRACE_SYSCALL`. The tracer treats that exit as already completed. It does not run the normal exit handler unless the skip was “emulate and return,” and even then the result was already written.

### Restart codes are not errnos

If a real syscall exits with a kernel restart code (`-ERESTARTSYS` and the nearby values, `-512` and below), the tracer leaves registers alone. Those values tell the kernel to restart the call, often because a signal arrived and `SA_RESTART` applies. Replacing `x0` or `pc` at that stop breaks restart. The tracer must not invent a restart code as a fake return either.

### SIGSYS follows the entry stop

On Linux 4.8 and later, the kernel reports the ptrace syscall-entry stop before it runs seccomp. Android’s app filter uses `SECCOMP_RET_TRAP`, which raises `SIGSYS` with `si_code == SYS_SECCOMP`. Under `PTRACE_SYSCALL`, a blocked call therefore produces an entry stop, then the exit stop of the skipped call, and then the `SIGSYS` stop. The kernel queues the signal during seccomp and delivers it on the way back to userspace, after the exit stop.

The tracer must handle that signal stop as a first-class event:

- read `si_syscall`
- emulate the call, or choose `-ENOSYS` / `-EPERM`
- suppress the signal so the guest does not receive `SIGSYS`
- set `x0`
- resume

An in-process signal handler is not enough for glibc guests. Thread start calls `set_robust_list` and `rseq` with signals blocked, and the process dies if `SIGSYS` is fatal. The ptrace stop still happens, which is why the tracer, not the guest, repairs it.

`seccomp.rs` owns a table from syscall number to action: `Enosys`, `VirtualCred`, `EmulateOpenat`, `Eperm`. Unknown trapped syscalls become `ENOSYS`, and the number is logged once.

### A cancel can raise SIGSYS

Because seccomp runs after the entry stop, the filter can see the `-1` that the tracer wrote. `-1` is not on Android’s allowlist, so the cancel itself can raise `SIGSYS`. Whether it does depends on the kernel: some arm64 versions, such as 5.4 and 5.10, skip seccomp after a tracer cancel, while later versions such as 5.15 and 6.1 run it.

The tracer must swallow that signal and must not treat it as an unknown trapped syscall. `SECCOMP_RET_TRAP` rolls `x0` back to the original first argument, so the tracer writes the intended result to `x0` again. It has to remember the cancelled call’s result past the exit stop, because `SIGSYS` arrives after that stop. The device probe confirms the stop order and whether a `-1` cancel raises `SIGSYS` on that device.

If the action needs a path, the faulting registers still hold the arguments. The tracer translates the path, then either re-issues a safe call (`openat` instead of `openat2`, `faccessat` instead of `faccessat2`) or performs the check itself. Incomplete `openat2` emulation returns `ENOSYS` so libc can fall back to `openat`.

### Which calls are cancelled or stubbed

Decision 6 is the coverage list. In short:

- Path and identity calls are translated or emulated (`openat`, `newfstatat`, `execve`, credential getters, and the rest of that list).
- Calls that would bypass translation, or that Android blocks and libc can live without, return `ENOSYS` or `EPERM`: `io_uring_*`, `name_to_handle_at`, `clone3` where blocked, `mount`, guest `ptrace`, and similar.
- Many data-path calls pass through: `read`, `write`, `futex`, `mmap`, and others named in the plan. Intercept them only if measurement shows a leak.

`ENOSYS` means “this kernel call is not available,” which lets libc try an older call. `EPERM` means “refused.” The choice is part of the table, not an accident of the signal.

## Example you can run on a Linux host

### Observe ENOENT from a normal failed lookup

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

### Watch the stop order from a tracer

This child installs the same kind of filter, and its parent traces it. The parent swallows `SIGSYS`, so the child survives.

```bash
cat > /tmp/graft-order.c << 'EOF'
#define _GNU_SOURCE
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/prctl.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

int main(void) {
    pid_t child = fork();
    if (child < 0) { perror("fork"); return 1; }
    if (child == 0) {
        /* Trap getpid. Allow every other syscall. This filter applies only to this child. */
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
            _exit(1);
        }
        if (ptrace(PTRACE_TRACEME, 0, 0, 0) < 0) {
            perror("TRACEME");
            _exit(1);
        }
        /* Stop with a raw kill so no sigreturn runs before getpid. */
        syscall(SYS_kill, syscall(SYS_gettid), SIGSTOP);
        syscall(SYS_getpid);
        _exit(0);
    }

    int status = 0;
    if (waitpid(child, &status, 0) < 0 || !WIFSTOPPED(status)) return 1;
    if (ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACESYSGOOD) < 0) {
        perror("SETOPTIONS");
        return 1;
    }

    int entry = 1;
    for (;;) {
        /* Resuming with signal 0 swallows any pending signal. */
        if (ptrace(PTRACE_SYSCALL, child, 0, 0) < 0) { perror("SYSCALL"); return 1; }
        if (waitpid(child, &status, 0) < 0) { perror("wait"); return 1; }
        if (WIFEXITED(status)) {
            printf("child exited %d\n", WEXITSTATUS(status));
            return 0;
        }
        if (!WIFSTOPPED(status)) return 1;
        int sig = WSTOPSIG(status);
        if (sig == (SIGTRAP | 0x80)) {
            printf("%s stop\n", entry ? "entry" : "exit");
            entry = !entry;
        } else if (sig == SIGSYS) {
            siginfo_t info;
            ptrace(PTRACE_GETSIGINFO, child, 0, &info);
            printf("SIGSYS si_syscall=%d (swallowed)\n", info.si_syscall);
        }
    }
}
EOF
cc -o /tmp/graft-order /tmp/graft-order.c && /tmp/graft-order
```

Expected on Linux 4.8 and later:

```text
entry stop
exit stop
SIGSYS si_syscall=39 (swallowed)
entry stop
child exited 0
```

The first two lines are the entry and exit stops of `getpid`, and `SIGSYS` follows them. On aarch64, `si_syscall` is 172. The last entry stop is the child’s exit call. This example only swallows the signal; Graft’s repair also writes a result into the return register.

If `seccomp` or `TRACEME` fails, this environment does not allow the exercise. Skip it.

### Needs an Android phone

`graft selftest --probe` shows, on the device:

- cancel one syscall with `NT_ARM_SYSTEM_CALL` and observe the chosen return value
- whether that `-1` cancel raises `SIGSYS`, which the tracer then swallows
- a blocked syscall such as `set_robust_list` or `rseq` produces an entry stop before `SIGSYS`
- the architecture is aarch64, so the cancel register is `NT_ARM_SYSTEM_CALL`, not an x86 `orig_rax` poke

Desktop seccomp is a teaching model. Android’s zygote filter is the real policy the native backend must repair. The allowlist changes by Android release; the probe records what this device actually traps. The repair table is data.

## Exercises

### 1. Order the cancel

Put these in the order the plan requires: set `x0`, resume with `PTRACE_SYSCALL`, swallow a `SIGSYS` caused by the cancel and restore `x0`, read `NT_PRSTATUS`, write syscall number `-1` through `NT_ARM_SYSTEM_CALL`, write `NT_PRSTATUS`.

**Check.** Read `NT_PRSTATUS`. Write `NT_ARM_SYSTEM_CALL` = `-1`. Set `x0`. Write `NT_PRSTATUS`. `PTRACE_SYSCALL`. If the cancel raises `SIGSYS`, swallow it and write the intended result to `x0` again.

### 2. Why x0 is mandatory

The tracer sets `syscallno` to `-1` and resumes without writing `x0`. The guest had passed path pointer `0x7000` as the first argument. What can the guest observe as the syscall result?

**Check.** It can observe the original first argument, `0x7000`, as the return value. The tracer must write the intended result into `x0`.

### 3. Entry stop and SIGSYS

A guest calls `openat`, which is allowed, and later `set_robust_list`, which the Android filter traps. The tracer uses `PTRACE_SYSCALL` on Linux 4.8 or later. Which stops does it see for each call?

**Check.** `openat`: syscall-entry stop, then syscall-exit stop. `set_robust_list`: syscall-entry stop, then syscall-exit stop, then a `SIGSYS` stop with `si_code == SYS_SECCOMP`.

### 4. SIGSYS after a cancel

The tracer cancels an `openat` and writes `-ENOENT` to `x0`. The guest’s first argument was `0x7000`. After the exit stop, a `SIGSYS` arrives with `si_syscall == -1`. What does the tracer do, and what would the guest see if the tracer only swallowed the signal?

**Check.** Swallow the signal and write `-ENOENT` to `x0` again. Only swallowing it would leave `0x7000`, because `SECCOMP_RET_TRAP` rolled `x0` back. Treating `-1` as an unknown trapped syscall would wrongly return `-ENOSYS`.

### 5. Restart

At a syscall-exit stop, `x0` is `-512`. What should the tracer do with the registers?

**Check.** Leave them alone so the kernel can restart the syscall. Do not replace `-512` with a Graft errno.

### 6. Find the cancel code

Where does Graft cancel a syscall today, and which backlog feature implements the repair table?

**Check.** `Driver::cancel` in `crates/backend-ptrace/src/probe.rs` cancels `dup3` for the device probe. `crates/backend-ptrace/src/seccomp.rs` is the repair table, and `ptrace-sigsys` applies it on guest `SIGSYS`.

## Scope

The host example traps a syscall only inside a process you compiled and started. The lesson is how Linux reports a refused syscall and how a tracer answers it. It is not a guide to weakening Android’s app filter. Graft’s repair exists so a guest libc can run; blocked calls become `ENOSYS`, `EPERM`, or an emulated result, and `SIGSYS` is not delivered to the guest.
