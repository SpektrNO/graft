# Android SIGSYS repair

## What this feature is

Android apps run under a seccomp filter. A blocked syscall does not run. The kernel reports it as `SIGSYS` with `si_code == SYS_SECCOMP`. If the guest treats that signal as fatal, the process dies. Graft's native backend now repairs those traps: it swallows `SIGSYS`, writes `-ENOSYS` or `-EPERM` into `x0`, and lets the guest continue.

This slice still repaired traps for the path-slice guest. Path rewrite, scratch slots, and the `openat2` cancel stay as the path slice left them. Loader exec is [ptrace-loader-exec](ptrace-loader-exec.md). When `fake_root` is set, a trapped credential setter now updates virtual creds and returns 0; see [ptrace-fake-root](ptrace-fake-root.md). The ignored device test still calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[Syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md) explains cancel and the observed stop order. [The device probe](ptrace-device-probe.md) recorded which calls this phone traps. [Static path slice](ptrace-path-slice.md) is the tracer loop this feature extends.

## Where it lives

| Item | Location |
| --- | --- |
| Repair table | `crates/backend-ptrace/src/seccomp.rs`: `Repair`, `repair`, `listed` |
| Tracer | `crates/backend-ptrace/src/tracer.rs`: `on_sigsys` |
| Path-slice entry rules | `crates/backend-ptrace/src/syscalls.rs` |
| Decisions | [docs/decisions/011-ptrace-sigsys.md](../decisions/011-ptrace-sigsys.md) |
| Tests | `backend-ptrace` unit tests, `crates/cli/tests/device_sigsys.rs` |
| Runs on | Table and scripted `SIGSYS` tests on any host. Real `exec` on aarch64 Linux or Android. Android traps are observed on a phone. |

## Concepts

### Why Android reports a blocked syscall as SIGSYS

Zygote installs a seccomp filter for every app. When the filter returns `SECCOMP_RET_TRAP`, the kernel queues `SIGSYS` and fills `siginfo` with `si_code == SYS_SECCOMP` and `si_syscall` set to the blocked number. The default action of `SIGSYS` is to kill the process. libc can survive only if something turns that stop into a normal errno.

### Why the tracer repairs the trap

Glibc thread start calls `set_robust_list` and `rseq` with signals blocked. A handler inside the guest never runs. The ptrace stop still happens, which is why Graft repairs the trap in the tracer.

On Linux 4.8 and later, and on the recorded phone, a trapped call produces an entry stop, an exit stop, then `SIGSYS`. `SECCOMP_RET_TRAP` rolls `x0` back to the original first argument. The tracer therefore writes the intended result at the `SIGSYS` stop.

### Cancel SIGSYS is a different event

The path slice cancels a syscall by writing `-1` through `NT_ARM_SYSTEM_CALL` and the intended `x0`. On this phone that cancel itself raises `SIGSYS` with `si_syscall == -1`. The tracer swallows that signal and writes the remembered `x0` again. Treating `-1` as an unknown trapped syscall would wrongly replace the cancel result with `-ENOSYS`.

If `si_syscall == -1` arrives with no pending cancel, this slice treats it as unknown and returns `-ENOSYS`.

### ENOSYS versus EPERM

`-ENOSYS` means "this call is not available; libc may fall back." `rseq`, `set_robust_list`, `clone3`, and `faccessat2` use that result when they trap. `accept` is rewritten to `accept4` at entry; see [ptrace-unix-sockets](ptrace-unix-sockets.md).

`-EPERM` means "refused." Trapped `mount`, `chroot`, and credential setters such as `setuid` use that result. Fake root later returns 0 from those setters and updates virtual ids. This slice does not.

### The table is data

The allowlist changes by Android release. This phone's probe is one record. Repair runs only when a call actually raises `SIGSYS`. An allowed call keeps the kernel result. `clone3` was allowed on the recorded phone and returned `-EINVAL` for the probe's arguments. If a later phone traps `clone3`, the table returns `-ENOSYS`.

`openat2` stays cancelled at entry even though this phone allowed it. A guest must not open an untranslated path. Emulation stays with a later feature.

### Later features

Returning `-ENOSYS` from `accept` let a static guest survive this slice. `ptrace-unix-sockets` later rewrites `accept` to `accept4` at entry. Returning `-EPERM` from `setuid` lets the guest survive. Fake root later returns 0.

## Examples you can run on a Linux host

### Look up a repair result

```bash
python3 - << 'PY'
ENOSYS, EPERM = 38, 1
table = {
    99: -ENOSYS,   # set_robust_list
    293: -ENOSYS,  # rseq
    202: -ENOSYS,  # accept
    40: -EPERM,    # mount
    51: -EPERM,    # chroot
    146: -EPERM,   # setuid
}
def repair(nr):
    return table.get(nr, -ENOSYS)
for nr in (99, 293, 202, 40, 51, 146, 9999):
    print(nr, repair(nr))
PY
```

Expected: `99`, `293`, `202`, and `9999` print `-38`. `40`, `51`, and `146` print `-1`.

### Keep an allowed call's kernel result

Repair is a response to `SIGSYS`, not a rewrite of every named syscall. This sketch shows the difference:

```rust
fn apply(trapped: bool, kernel_x0: i64, table_x0: i64) -> i64 {
    if trapped { table_x0 } else { kernel_x0 }
}

fn main() {
    // clone3 allowed: keep EINVAL from the kernel.
    println!("{}", apply(false, -22, -38));
    // clone3 trapped: write the table result.
    println!("{}", apply(true, -22, -38));
}
```

```bash
rustc --edition 2021 /tmp/repair.rs -o /tmp/repair && /tmp/repair
```

Save the sketch as `/tmp/repair.rs` first. Expected: `-22` then `-38`.

### See SIGSYS in a process you start

[Syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md) has a host example that installs a small seccomp filter in a child you compile yourself. That child is not an Android app. The lesson is how Linux reports a refused syscall. Graft's repair exists so a guest libc can run.

## Exercises

### 1. Stop order

A trapped `rseq` stops the tracer three times. In what order, and what should `x0` be after the repair?

**Check.** Entry, exit, then `SIGSYS`. After repair, `x0` is `-ENOSYS` (`-38`) and the tracer resumes with signal 0.

### 2. Cancel versus unknown `-1`

The tracer cancelled `openat2` and wrote `-ENOSYS`. After the exit stop, `SIGSYS` arrives with `si_syscall == -1`. What if that same `SIGSYS` arrives with no pending cancel?

**Check.** With a pending cancel, swallow the signal and restore the remembered `x0`. With no pending cancel, treat it as unknown and write `-ENOSYS`.

### 3. Allowed setresuid

The recorded phone allowed `setresuid(-1, -1, -1)` and returned `0`. Should this slice rewrite that call to `-EPERM`?

**Check.** No. Repair only on `SIGSYS`. An allowed call keeps the kernel result.

### 4. Why openat2 stays cancelled

This phone allowed `openat2`. Why does the path slice still cancel it?

**Check.** An untranslated `openat2` could open a host path. Incomplete emulation returns `-ENOSYS` so libc can use `openat`. Emulation stays later.

### 5. ENOSYS or EPERM

Which errno should a trapped `accept` return, and which should a trapped `setuid` return? Why are those not the later virtual results?

**Check.** This slice returned `-ENOSYS` for a trapped `accept`. `ptrace-unix-sockets` later rewrites `accept` to `accept4` at entry. With `fake_root` false, `setuid` returns `-EPERM`. With `fake_root` true, a trapped `setuid` updates virtual creds and returns 0.

### 6. Device run

**Needs an Android phone.** The guest binary is already in the repository.

```bash
cargo test -p graft --test device_sigsys -- --ignored --nocapture
```

The guest issues `set_robust_list` and `rseq` with the probe's zero arguments, then opens `/etc/hostname` and exits 0. A second `exec` repeats the path-slice containment check for `/system/bin/sh`.

**Check.** The test reports `1 passed`. A death by `SIGSYS` fails it. On aarch64 Linux without Android's filter, those two calls may run and return the kernel's own result; the guest must still exit 0 if that result is an ordinary errno. Save the output.

## Scope

The host examples inspect tables and kernel results for processes you start. They are not a guide to changing Android's app filter. Graft's repair is a compatibility shim so a guest libc can run. It is not a security sandbox.
