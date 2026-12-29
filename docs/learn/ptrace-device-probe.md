# The device probe

## What this feature is

`graft selftest --probe` asks a device whether it supports the kernel behavior the native ptrace backend needs. Graft forks a child, traces it, and watches that child run a fixed list of syscalls. The result is a list of `key=value` lines that says what worked.

[Android host and device probe](android-host-and-device-probe.md) explains why a probe exists. [aarch64 ptrace tracer](aarch64-ptrace-tracer.md) introduces the tracer loop, and this is the first place that loop exists in Graft. [Syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md) covers the ideas behind cancelling a syscall and repairing `SIGSYS`; this lesson applies them. [Android SIGSYS repair](ptrace-sigsys.md) uses the recorded trap list.

## Where it lives

| Item | Location |
| --- | --- |
| Command | `crates/cli/src/args.rs` (`Invocation::SelftestProbe`), `crates/cli/src/selftest.rs` (`probe`, `render`) |
| Probe logic | `crates/backend-ptrace/src/probe.rs`: `run`, `Tracee`, `Driver`, `CANDIDATES` |
| UAPI layouts | `crates/backend-ptrace/src/sys/uapi.rs` |
| Fork and handshake | `crates/backend-ptrace/src/sys/child.rs`: `syscall`, `spawn`, `handshake`, `Child` |
| Neutral wrappers | `crates/backend-ptrace/src/sys/neutral.rs`: `wait_until`, `peek_word`, `process_vm_readv`, `siginfo` |
| aarch64 code | `crates/backend-ptrace/src/sys/aarch64.rs`: regsets, `syscall_info`, `SigsysGuard`, `Script` |
| Memory and procfs | `crates/backend-ptrace/src/mem.rs`, `crates/backend-ptrace/src/procfs.rs` |
| Decisions | [docs/decisions/009-ptrace-device-probe.md](../decisions/009-ptrace-device-probe.md) |
| Tests | `crates/backend-ptrace/src/probe.rs`, `crates/backend-ptrace/src/sys/child.rs`, `crates/cli/tests/selftest.rs`, `crates/cli/tests/device_probe.rs` |
| Runs on | aarch64 Linux or Android. The logic and neutral wrappers are tested on x86_64 Linux. |

## Concepts

### Forking a Rust process

`fork` copies the calling process. The child has the same memory at the same addresses, shared copy-on-write, but only the thread that called `fork`. If another thread held the allocator's lock at that moment, the child inherits a lock nobody will release.

The probe's child therefore issues only raw syscalls. It does not allocate, format, or panic, and its function returns `!`, so it can never fall back into the parent's code. Everything it needs is prepared before `fork`: descriptors, a pipe, and buffers in a `Box` whose address stays fixed. On aarch64 the tracer clears the top byte of those addresses, because Android's allocator may store a tag there.

### Raw syscalls

On aarch64 Linux a syscall puts its number in `x8`, its arguments in `x0` to `x5`, and executes `svc #0`. The result comes back in `x0`. Errors are negative errno values such as `-2` for `ENOENT`. The C library hides this: it returns `-1` and stores the errno in a thread-local variable.

`child::syscall` wraps `svc #0` in `core::arch::asm!`. `x0` is an `inout` operand, so the compiler reads whatever a tracer wrote there. The block is not marked `nomem`, so the compiler also rereads memory the tracer changed while the child was stopped.

### Confining `unsafe`

`crates/backend-ptrace/src/lib.rs` has `#![deny(unsafe_code)]` and allows it only on `mod sys`. Inside `sys`, each `unsafe` block has a `// SAFETY:` comment, and callers see safe `pub(crate)` functions that return `io::Result`. The rest of the crate cannot accidentally call a raw pointer API.

### Register sets

`PTRACE_GETREGSET` reads a named group of registers. The group is passed in `addr`, and `data` points to an `iovec` describing the buffer. The kernel writes back how many bytes it filled.

`NT_PRSTATUS` on aarch64 is `user_pt_regs`: `x0`–`x30`, `sp`, `pc`, and `pstate`, 272 bytes. Graft declares it `#[repr(C)]` so Rust lays the fields out the way the kernel does.

`NT_ARM_SYSTEM_CALL` is one 4-byte integer, the kernel's `syscallno`. The kernel copies `x8` into `syscallno` when a syscall starts and uses `syscallno` from then on. Changing `x8` at the entry stop does not change which syscall runs.

When arm64 delivers a signal, `do_signal` resets `syscallno` to `-1`. At the initial `SIGSTOP` the probe therefore only checks that `NT_ARM_SYSTEM_CALL` is 4 bytes long. It checks the value at the first `getpid` entry stop, where it must be `172`.

### Classifying syscall stops

With `PTRACE_O_TRACESYSGOOD`, a syscall stop reports `SIGTRAP | 0x80`, which tells it apart from an ordinary `SIGTRAP`.

The `tgkill` that stops the child finishes, including its syscall exit, before the kernel delivers `SIGSTOP`. The first syscall stop after the handshake is therefore the entry of the first `getpid`, with `x8 == 172` and `x7 == 0`.

`PTRACE_GET_SYSCALL_INFO` (Linux 5.3 and later) says whether a stop is an entry or an exit. Without it, the probe alternates and checks `x7`, which the arm64 kernel sets to 0 at entry and 1 at exit.

### Proving a cancel

A synthesized return value alone does not prove a syscall was skipped. The probe cancels `dup3` onto an unused descriptor and writes `-ENOENT` to `x0`. Then the child closes that descriptor. If the cancel worked, `close` returns `-EBADF`, because the descriptor was never opened. An uncancelled `dup3` beforehand shows the control case.

The child has no way to print. It reports each result by calling `getpid` with the result in `x0`. `getpid` ignores its arguments, and the tracer reads `x0` at the entry stop.

### Seccomp and `SIGSYS`

On arm64, the kernel reports the entry stop and then runs the seccomp filter. `SECCOMP_RET_TRAP` restores the original `x0` and queues `SIGSYS`. The skipped call still produces an exit stop. The signal is delivered on the way back to userspace, which is the `SIGSYS` stop. The expected order is entry, exit, `SIGSYS`.

`PTRACE_GETSIGINFO` fills a 128-byte `siginfo_t`. For a seccomp trap, `si_code` is `SYS_SECCOMP`, `si_syscall` is the syscall number, and `si_arch` is `AUDIT_ARCH_AARCH64`. The probe writes `-ENOSYS` to `x0` and resumes without delivering the signal.

Some kernels return before seccomp when the tracer set `-1`, and others run seccomp with `-1`. `cancel_sigsys=raised` shows that the kernel ran seccomp with `-1` and the filter trapped it. `not_raised` means either that the kernel skipped seccomp or that the filter allowed `-1`, or that there is no filter at all.

### Reading another process's memory

`process_vm_readv` and `process_vm_writev` copy a whole range between two address spaces in one call. `PTRACE_PEEKDATA` and `PTRACE_POKEDATA` move one word at a time and need a stopped tracee. Graft uses the raw `ptrace` syscall for peeking, which stores the word through a pointer, so a word of all ones is not confused with an error.

Because a device might trap `process_vm_*`, the probe installs a temporary `SIGSYS` handler around those calls. The handler sets `x0` to `-ENOSYS` in the saved context, and a drop guard restores the previous handler and mask.

### procfs

`/proc/<pid>/cwd` is a symlink to a process's working directory, and `/proc/<pid>/fd/<n>` names the file behind a descriptor. The child changes to `/` and holds `/dev/null`, so the probe knows what both links should say.

### Bounded waits and cleanup

`waitpid` with `WNOHANG` returns at once when nothing has changed. `wait_until` polls and sleeps between polls until a deadline. The whole probe has 10 seconds, and every wait checks that deadline first.

A finished child stays a zombie until its parent reaps it. `Child` implements `Drop` by sending `SIGKILL` and reaping, so even a panic cleans up. The child also calls `setsid` to leave the terminal's process group, so a window resize or hangup does not stop it. `PR_SET_PDEATHSIG` and `PTRACE_O_EXITKILL` end the child if Graft itself dies. ptrace requests must come from the thread that traced the child, so `Child` is not `Send`.

### Testing across architectures

`#[cfg(target_arch = "aarch64")]` compiles code only for that architecture. The probe logic is compiled everywhere and talks to a `Tracee` trait. Tests implement that trait with a simulated kernel, so sequencing errors show up on x86_64. `cargo check --target aarch64-unknown-linux-gnu` type-checks the aarch64 code without a cross compiler.

## Examples you can run on a Linux host

### A raw syscall

Save this as `raw.rs` in a temporary directory.

```rust
use std::arch::asm;

#[cfg(target_arch = "x86_64")]
fn raw_close(fd: i64) -> i64 {
    let mut result: i64 = 3; // close
    unsafe {
        asm!("syscall", inout("rax") result, in("rdi") fd,
             out("rcx") _, out("r11") _, options(nostack));
    }
    result
}

#[cfg(target_arch = "aarch64")]
fn raw_close(fd: i64) -> i64 {
    let mut result = fd;
    unsafe {
        asm!("svc #0", in("x8") 57i64, inout("x0") result, options(nostack));
    }
    result
}

fn main() {
    println!("close(-1) = {}", raw_close(-1));
}
```

```bash
rustc raw.rs && ./raw
```

It prints `close(-1) = -9`, the negated `EBADF`.

### Check a register layout

Save this as `layout.rs`.

```rust
use std::mem::{offset_of, size_of};

#[repr(C)]
#[allow(dead_code)]
struct UserPtRegs {
    regs: [u64; 31],
    sp: u64,
    pc: u64,
    pstate: u64,
}

fn main() {
    assert_eq!(size_of::<UserPtRegs>(), 272);
    assert_eq!(offset_of!(UserPtRegs, pc), 256);
    println!("user_pt_regs is {} bytes", size_of::<UserPtRegs>());
}
```

```bash
rustc layout.rs && ./layout
```

### Trace a child's syscalls

Save this as `trace.c`.

```c
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

static void die(const char *what) {
    perror(what);
    exit(1);
}

int main(void) {
    pid_t child = fork();
    if (child < 0) die("fork");
    if (child == 0) {
        if (ptrace(PTRACE_TRACEME, 0, 0, 0) < 0) _exit(1);
        raise(SIGSTOP);
        syscall(SYS_getpid);
        _exit(0);
    }
    int status, stops = 0;
    if (waitpid(child, &status, 0) < 0) die("waitpid");
    if (!WIFSTOPPED(status)) {
        fprintf(stderr, "child could not be traced\n");
        return 1;
    }
    if (ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL) < 0)
        die("PTRACE_SETOPTIONS");
    for (;;) {
        if (ptrace(PTRACE_SYSCALL, child, 0, 0) < 0) die("PTRACE_SYSCALL");
        if (waitpid(child, &status, 0) < 0) die("waitpid");
        if (WIFEXITED(status)) break;
        if (!WIFSTOPPED(status)) {
            fprintf(stderr, "child was killed by signal %d\n", WTERMSIG(status));
            return 1;
        }
        if (WSTOPSIG(status) == (SIGTRAP | 0x80)) stops++;
    }
    printf("%d syscall stops, exit %d\n", stops, WEXITSTATUS(status));
    return 0;
}
```

```bash
cc trace.c -o trace && ./trace
```

### Copy memory out of a child

Save this as `vmread.c`.

```c
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

static char buffer[16] = "parent";

int main(void) {
    pid_t child = fork();
    if (child < 0) {
        perror("fork");
        return 1;
    }
    if (child == 0) {
        strcpy(buffer, "child");
        raise(SIGSTOP);
        _exit(0);
    }
    int status, result = 0;
    char out[16];
    struct iovec local = { out, sizeof out };
    struct iovec remote = { buffer, sizeof buffer };
    if (waitpid(child, &status, WUNTRACED) < 0 || !WIFSTOPPED(status)) {
        fprintf(stderr, "child did not stop\n");
        result = 1;
    } else if (process_vm_readv(child, &local, 1, &remote, 1, 0) != sizeof out) {
        perror("process_vm_readv");
        result = 1;
    } else {
        printf("child has %s, parent has %s\n", out, buffer);
    }
    kill(child, SIGKILL);
    waitpid(child, &status, 0);
    return result;
}
```

```bash
cc vmread.c -o vmread && ./vmread
```

### Look at procfs

```bash
sh -c 'cd / && exec 3</dev/null && readlink /proc/$$/cwd && readlink /proc/$$/fd/3'
```

### Decode a siginfo

```python
import struct

raw = bytearray(128)
struct.pack_into("<iii", raw, 0, 31, 0, 1)          # SIGSYS, errno, SYS_SECCOMP
struct.pack_into("<QiI", raw, 16, 0x400000, -1, 0xC00000B7)
signo, _, code = struct.unpack_from("<iii", raw, 0)
addr, nr, arch = struct.unpack_from("<QiI", raw, 16)
print(signo, code, nr, hex(arch))
```

### A bounded wait and a drop guard

Save this as `guard.rs`.

```rust
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        println!("reaped {}", self.0.id());
    }
}

fn main() {
    let mut guard = Guard(Command::new("sleep").arg("30").spawn().unwrap());
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        if let Some(status) = guard.0.try_wait().unwrap() {
            println!("exited {status}");
            break;
        }
        if Instant::now() >= deadline {
            println!("timeout");
            break;
        }
        sleep(Duration::from_millis(5));
    }
}
```

```bash
rustc guard.rs && ./guard
```

### Run Graft's tests

```bash
cargo test -p backend-ptrace
cargo test -p graft --test selftest
```

## Exercises

### 1. Why raw syscalls

Why must the forked child avoid `println!`?

**Check.** `println!` can take locks and allocate. In a child of a multithreaded process a lock may be held by a thread that no longer exists, and the extra syscalls would also break the script the tracer expects.

### 2. Negative errno

A raw syscall returns `-22`. What does the C library return, and where does the error go?

**Check.** It returns `-1` and stores `22` (`EINVAL`) in `errno`.

### 3. x8 and syscallno

Why does the probe write `-1` through `NT_ARM_SYSTEM_CALL` instead of changing `x8`?

**Check.** After a syscall starts, the kernel uses its own `syscallno`. Changing `x8` leaves that value alone.

### 4. The first stop

After the handshake, the tracer resumes with `PTRACE_SYSCALL`. What is the first stop on arm64?

**Check.** The entry of the first `getpid`, with `x8 == 172` and `x7 == 0`. `tgkill` had already finished before `SIGSTOP` was delivered.

### 5. A cancel that did nothing

The child reports `-2` for the cancelled `dup3`, and the following `close` returns `0`. What happened?

**Check.** The descriptor was opened, so the syscall ran. `cancel` fails.

### 6. Order of stops

A candidate produces entry, `SIGSYS`, exit. How does the probe report it?

**Check.** `sigsys_order=fail`, naming the candidate and the observed sequence `entry,sigsys`.

### 7. No traps

On a plain aarch64 Linux machine every candidate is `allowed`. Does the probe fail?

**Check.** No. `sigsys_order=info` with `not_observed`.

### 8. Memory fallback

`process_vm_readv` reports `sigsys` and `peekdata` reports `ok`. What is `memory_read`?

**Check.** `pass`. One working read path is enough.

### 9. Extend the scripted test

In `crates/backend-ptrace/src/probe.rs`, add a test where `si_arch` is wrong for a trapped candidate.

**Check.** Set `trapped = vec![99]` and `bad_siginfo = Some(|i| i.arch = 0)`, then assert `sigsys_order` is `Fail`.

### 10. Cross type-check

Run the aarch64 type-check from an x86_64 host.

**Check.** `cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu` finishes without errors.

### 11. Probe a phone

**Needs an Android phone.**

```bash
cargo build -p graft
./target/debug/graft selftest --probe > probe.txt
echo $?
cat probe.txt
```

Read the output from top to bottom:

| Lines | Meaning |
| --- | --- |
| `probe.version` | Format version, `1`. |
| `device.*` | Architecture, OS, Android release and SDK, kernel, page size, and seccomp mode (`2` means a filter is active). |
| `check.traceme` | The child could be traced and ptrace options were set. |
| `check.regsets` | General registers could be read and written, and `NT_ARM_SYSTEM_CALL` could be read with the expected syscall number. |
| `check.process_vm_readv`, `check.peekdata`, `check.process_vm_writev`, `check.pokedata` | Each memory path, `ok` or the reason it failed. |
| `check.memory_read`, `check.memory_write` | At least one read path and one write path work. |
| `check.proc_cwd`, `check.proc_fd` | The child's `/proc` links were readable and correct. |
| `check.syscall_stops` | Entry and exit stops were seen with the expected registers. |
| `check.syscall_info` | Whether `PTRACE_GET_SYSCALL_INFO` works. |
| `check.cancel` | The cancelled `dup3` returned `-2` and the `close` returned `-9`. |
| `check.cancel_sigsys` | Whether the `-1` cancel raised `SIGSYS`, with the `x0` values seen. |
| `sigsys.<syscall>` | `trapped` or `allowed <result>` for each of the 20 candidates. |
| `check.sigsys_order` | Whether every trapped call followed entry, exit, `SIGSYS`. |
| `probe.result` | `pass` when no check failed. |

**Check.** The first line is `probe.version=1`, there are 20 `sigsys.` lines, and the last line is `probe.result=pass`. Save `probe.txt`; `ptrace-path-slice` waits for one recorded phone result.
