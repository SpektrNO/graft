# Handoff: Device probe for the native ptrace backend

**Status:** done  
**Created:** 2026-12-28  
**Design agent:** spec complete  
**Developer agent:** implementation complete

The parent issue currently points Spec at `README.md`. The `ptrace-device-probe` row in [docs/feature-backlog.md](../feature-backlog.md) is newer than the issue title and is authoritative: "`selftest --probe`: `PTRACE_TRACEME`, regsets, syscall cancel, `process_vm_readv`, child `/proc`, `SIGSYS` order after the entry stop and on a `-1` cancel". The implementable contract is this handoff, plus the design sources named below. `crates/backend-ptrace` is a stub today, and `graft` has no `selftest` command.

All decisions for this feature are in **Locked decisions**. No open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `ptrace-device-probe` |
| Parent issue | #48 — https://github.com/SpektrNO/graft/issues/48 |
| Open tasks | `spec` (#49), `oci` (#50), `runtime` (#51), `backend` (#52), `cli` (#53), `verify` (#54), `docs` (#55) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

There is no `audit` task. The work for `spec` (#49), `backend` (#52), `cli` (#53), `verify` (#54), and `docs` (#55) is complete, and `oci` (#50) and `runtime` (#51) are skipped no-ops (D12). #49–#55 remain open because this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`). Mark #49–#55 done when a writer token is available. The parent issue #48 stays open until the implementation PR merges.

## Intent

After this feature, a user on an aarch64 Termux phone can run `graft selftest --probe` and see whether that device supports the tracing, register, memory, procfs, and `SIGSYS` behavior the native backend depends on.

## Goal

Measure the device before the native tracer and its path translation are written. The probe traces one child of Graft itself, runs a fixed script of syscalls in that child, and reports what the kernel and Android’s seccomp filter did. Its output is the record that `ops-device-matrix` later collects.

## Scope

In scope for this feature:

- The `graft selftest --probe` command.
- Device identity: architecture, operating system, Android version, kernel release, page size, and seccomp mode.
- Checks for `PTRACE_TRACEME`, the `NT_PRSTATUS` and `NT_ARM_SYSTEM_CALL` regsets, `PTRACE_GET_SYSCALL_INFO`, syscall cancel with `-1`, tracee memory reads and writes, and the child’s `/proc/<pid>/cwd` and `/proc/<pid>/fd/<n>`.
- Whether a `-1` cancel raises `SIGSYS`.
- Which of a fixed list of syscalls the device traps with `SIGSYS`, and the order of the entry stop, exit stop, and `SIGSYS`.
- The first `backend-ptrace` wrappers for ptrace, waiting, regsets, tracee memory, and procfs.
- Host tests, an ignored device test, an ADR, and a lesson.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) rows `ptrace-device-probe`, `cli-selftest`, and `ops-device-matrix`, and the Phase 1 and Phase 2 gates
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) Decisions 1–7 and Sections 1–3, 5.1, 5.5, 5.6, 6, and 7
- [docs/decisions/005-cli-run.md](../decisions/005-cli-run.md)
- [docs/learn/android-host-and-device-probe.md](../learn/android-host-and-device-probe.md), [docs/learn/aarch64-ptrace-tracer.md](../learn/aarch64-ptrace-tracer.md), [docs/learn/syscall-cancel-and-sigsys.md](../learn/syscall-cancel-and-sigsys.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)
- The user’s design notes on the native backend and a survey of AOSP bionic seccomp lists for Android 11–16, summarized below.

## Requirements from the design plan

These are given and are not open:

1. The probe covers `PTRACE_TRACEME`, `GETREGSET`, cancelling one syscall with `NT_ARM_SYSTEM_CALL`, `process_vm_readv`, reading `/proc/<child>/cwd`, and `SIGSYS` from a blocked syscall such as `set_robust_list` or `rseq` (Decision 7, milestone 1).
2. The probe confirms that a blocked call’s entry stop comes before `SIGSYS`, and records whether a `-1` cancel raises `SIGSYS` (Decisions 3 and 7).
3. Cancel writes `-1` through `NT_ARM_SYSTEM_CALL` (`0x404`) and always writes the intended result to `x0`. It never cancels by changing `x8`. A `SIGSYS` caused by the cancel is swallowed and the result is written to `x0` again (Decision 3).
4. The probe runs on the phone before the VFS is written (Decision 7).
5. Phase 2 records, for each test device, the Android version, kernel, page size, `NT_ARM_SYSTEM_CALL`, `GET_SYSCALL_INFO`, `process_vm_readv`, `/proc/<child>/fd`, the entry-stop and `SIGSYS` order, and `SIGSYS` on a `-1` cancel (Decision 7 and Section 5.6).
6. `process_vm_*` is the fast path for tracee memory and `PTRACE_PEEKDATA`/`POKEDATA` is the fallback. Both are probed (Section 5.1).
7. The child calls `PTRACE_TRACEME` and stops itself with `SIGSTOP` (Section 5.1).
8. `SIGSYS` with `si_code == SYS_SECCOMP` is a first-class event and is not delivered to the tracee (Decision 3, Section 5.5).
9. Unsafe ptrace code lives only in `backend-ptrace/src/sys/`, using `libc` (Decision 5, Section 3). `oci-core` stays free of ptrace.
10. The native backend is a compatibility shim for aarch64. Graft is one binary (Section 1).

The user’s design notes add that tracer handlers run out of process: the kernel pauses the tracee, Graft inspects and rewrites its registers and memory from Graft’s own address space, and then resumes it.

## Established behavior

These points were settled by earlier features. `ptrace-device-probe` builds on them.

1. `graft` parses `run`, `ps`, `logs`, `stop`, `rm`, and `tui` with a hand-written parser in `crates/cli/src/args.rs`.
2. Graft’s own failures, including usage errors, exit 125 with a `graft:` message on stderr. Usage errors also print the usage hint.
3. `--backend proot` before a management command is accepted and has no effect. `--backend native` is rejected as not available yet.
4. Each command accepts `-h` and `--help`.
5. `crates/cli` already depends on `backend-ptrace`.
6. `backend-proot` confines `unsafe` to `src/sys.rs`, exposes `pub(crate)` safe wrappers that return `io::Result`, and documents each block with a `// SAFETY:` comment.
7. Device tests live in `crates/cli/tests/device_*.rs`, are ignored by default, and refuse to run on a non-aarch64 host.
8. Earlier features passed `verify` on host tests and recorded phone checks as manual.
9. The Phase 1 exit is checked by the ignored `crates/cli/tests/device_run.rs`. No passing run of it is recorded in the repository.

## Locked decisions

The user accepted D1–D14 on 2026-12-28. Implement them as written.

- **D1. Phase 1 exit gate.** Implement this probe now. The Phase 1 `device_run` gate does not apply to this feature. It now applies to `ptrace-path-slice`, which starts only after `cargo test -p graft --test device_run -- --ignored --nocapture` has passed on a phone.
- **D2. Command surface.** `graft selftest --probe` lives inside the existing binary. Bare `graft selftest` is a usage error that says only `--probe` is available until `cli-selftest` exists.
- **D3. Checks beyond the backlog list.** The backlog checks plus device identity, `PTRACE_GET_SYSCALL_INFO`, `/proc/<child>/fd/<n>`, `process_vm_writev`, and the `PTRACE_PEEKDATA`/`POKEDATA` fallback. Remote `mmap` injection stays with `ptrace-path-slice`.
- **D4. Syscalls tried for `SIGSYS`.** A fixed list of 20 syscalls from Decision 6, starting with `set_robust_list` and `rseq`, each called with harmless arguments and reported as trapped or allowed.
- **D5. When no syscall is trapped.** Report the `SIGSYS` order as `not_observed` and do not fail the probe.
- **D6. 16 KB guest `execve` check.** Record the page size only. The guest `execve` check is left to `ops-device-matrix`.
- **D7. The traced child and how it reports.** A forked copy of Graft runs only raw syscalls and never returns to normal code. After each call under test, the child issues `getpid` with the observed return value in `x0`, and the tracer reads that value at the `getpid` entry stop.
- **D8. Cancelled syscall and proof.** Cancel `dup3` onto an unused descriptor and synthesize `-ENOENT`. The child must observe `-ENOENT`, and a following `close` of that descriptor must return `-EBADF`. An uncancelled `dup3` beforehand shows the control case.
- **D9. Hosts and host test coverage.** The probe runs on aarch64 Linux and aarch64 Android. Other hosts exit 125. Host tests drive the probe logic through a scripted tracee on every architecture, run the architecture-neutral wrappers for real on x86_64 Linux and aarch64, and run the real probe on aarch64 hosts. `verify` type-checks the aarch64 code.
- **D10. Output format.** Stable `key=value` lines on stdout, one fact per line, with a format version.
- **D11. Failures and exit status.** Exit 0 when every required check passes and 1 when any required check fails. Required: tracing, regsets, syscall stops, cancel, at least one memory read path and one write path, child `cwd` and `fd`, and a consistent `SIGSYS` order. Informational: identity, `GET_SYSCALL_INFO`, which memory path works, which syscalls are trapped, and whether a `-1` cancel raises `SIGSYS`. Usage, unsupported host, and setup errors exit 125.
- **D12. Crate placement.** The probe lives in `backend-ptrace` and returns a report. `cli` parses the command and prints it. `oci-core` and `runtime-api` are unchanged, and tasks #50 and #51 are no-ops.
- **D13. Reuse of the probe’s system wrappers.** The wrappers in `sys/`, `mem.rs`, and `procfs.rs` are the start of the reusable tracer core, limited to what the probe needs. The probe script stays in a new `probe` module.
- **D14. Completion.** `verify` passes on the host tests and the aarch64 type-check. The phone run is recorded as remaining manual work, and `ptrace-path-slice` does not start until one phone’s probe output has been recorded. `ops-device-matrix` collects the 4 KB and 16 KB results.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | The user runs `graft selftest --probe`. |
| Inputs | The host kernel and its seccomp policy. No image, store, or network. |
| Outputs | `key=value` lines on stdout, `graft:` messages on stderr, and an exit status. No files are created. |
| Acceptance | See **Acceptance criteria**. Host tests and an aarch64 type-check are required for `verify`. The phone run is manual (D14). |

### Command line

```text
graft selftest --probe
```

- `--probe` is required. Bare `graft selftest` is a usage error: `selftest needs --probe; the full selftest is not available yet` (D2).
- `graft selftest --help` and `graft selftest --probe --help` print help.
- Any other flag or argument is a usage error.
- `--backend proot` before `selftest` is accepted and has no effect. `--backend native` is still rejected.
- Help lists `graft selftest --probe` with a one-line description.
- The command does not open or create the store and does not look for `proot`.

### Supported hosts

- The probe runs when the binary is built for `target_arch = "aarch64"` and `target_os` is `linux` or `android` (D9).
- On any other target, `graft selftest --probe` prints `graft: selftest --probe needs an aarch64 Linux or Android host` on stderr and exits 125. It starts no child and prints nothing on stdout.
- On aarch64 Linux without Android’s seccomp filter, the same checks run. The `SIGSYS` candidates are normally reported as allowed and the order as `not_observed` (D5).
- On x86_64 Linux the architecture-neutral wrappers are compiled and tested, but `probe::run` still returns `UnsupportedHost` (D9).

### Kernel facts

These were checked against the Linux UAPI headers and the arm64 kernel sources for 4.19, 5.4, 5.10, 5.15, 6.1, and 6.12.

| Item | Value |
|------|-------|
| `PTRACE_GETREGSET` / `PTRACE_SETREGSET` | `0x4204` / `0x4205`. `addr` is the regset type and `data` points to an `iovec`. The kernel updates `iov_len`. An unknown regset or a misaligned length returns `EINVAL`. |
| `NT_PRSTATUS` | `1`. On aarch64 it is `user_pt_regs`: `x0`–`x30`, `sp`, `pc`, `pstate`, 34 × 8 = 272 bytes. |
| `NT_ARM_SYSTEM_CALL` | `0x404`. One 4-byte signed `int`, the kernel’s `pt_regs.syscallno`. `-1` is `NO_SYSCALL`. |
| Syscall registers | Number in `x8`, arguments in `x0`–`x5`, result in `x0`. Errors are `-errno`. |
| `x7` at a syscall stop | The arm64 kernel temporarily sets `x7` to `0` at an entry stop and `1` at an exit stop, and discards writes to it. |
| `PTRACE_GET_SYSCALL_INFO` | `0x420e`, Linux 5.3 and later. `addr` is the buffer size and `data` is the buffer. Returns the number of bytes available: 80 at entry, 33 at exit, 24 otherwise. Older kernels return `EIO`. |
| `struct ptrace_syscall_info` | `op` u8 at 0 (`0` none, `1` entry, `2` exit, `3` seccomp), `arch` u32 at 4, `instruction_pointer` at 8, `stack_pointer` at 16, union at 24. Entry: `nr` u64 then six u64 args. Exit: `rval` i64 then `is_error` u8. |
| `PTRACE_GETSIGINFO` | `0x4202`. Fills a 128-byte `siginfo_t`. |
| `SIGSYS` siginfo on 64-bit | `si_signo` at 0, `si_errno` at 4, `si_code` at 8, `si_call_addr` at 16, `si_syscall` i32 at 24, `si_arch` u32 at 28. `SYS_SECCOMP` is `1`. |
| `AUDIT_ARCH_AARCH64` | `0xC00000B7` |
| `PTRACE_O_TRACESYSGOOD` | `1`. Syscall stops then report `SIGTRAP \| 0x80`. |
| `PTRACE_O_EXITKILL` | `0x100000` |
| `SECCOMP_RET_TRAP` | `0x00030000` |

`libc` 0.2.192 does not define `NT_PRSTATUS` for Android, nor `NT_ARM_SYSTEM_CALL`, `PTRACE_GET_SYSCALL_INFO` for Android, `ptrace_syscall_info`, `SYS_SECCOMP`, or a `si_syscall` accessor. `sys/` defines these UAPI values and layouts itself. `libc::ptrace` takes `c_int` on Android and `c_uint` on glibc, so the wrapper casts the request number.

`PTRACE_SET_SYSCALL` (`23`) is handled only by `compat_arch_ptrace`, the path for a 32-bit tracer. A 64-bit tracer receives `EIO`, so the probe does not try it. A kernel without `NT_ARM_SYSTEM_CALL` fails the regset check.

### The traced child

Before forking, the parent prepares everything the child will use:

- A 32-byte, 8-aligned read buffer holding a fixed pattern.
- Two 8-byte write buffers, initially zero.
- A descriptor opened on `/dev/null`. Its number is `known_fd`.
- A close-on-exec pipe used only to report a handshake failure.
- Two descriptor numbers chosen after that pipe is created, `control_fd` and `target_fd`, below the soft `RLIMIT_NOFILE` and confirmed unused with `fcntl(F_GETFD)`. Numbers above every open descriptor are preferred; lower unused numbers are the fallback.
- The fixed syscall script described below.

On aarch64 the tracer addresses the buffers with the top byte cleared, so a bionic heap pointer tag is not passed to the kernel.

The parent then calls `fork`. The child branch lives in `sys/` and never returns. It issues only raw syscalls through an inline `svc #0` that returns the kernel’s `i64` result unchanged. It does not allocate, lock, format, panic, or call into `std`.

In that `asm!` block, `x0` is declared as an in-out operand, so the compiler reads the result the tracer wrote. The block is not marked `nomem`, `pure`, or `readonly`, so the compiler also observes memory the tracer wrote while the child was stopped.

Handshake in the child:

1. `prctl(PR_SET_PDEATHSIG, SIGKILL)`, then `getppid`. Exit if the parent has changed.
2. Reset `SIGSYS` to `SIG_DFL` with `rt_sigaction` and clear the signal mask with `rt_sigprocmask`.
3. `setsid`, so signals sent to the terminal's process group do not stop the child, then `chdir("/")`.
4. `close(control_fd)` and `close(target_fd)`, ignoring `-EBADF`. Another thread in the parent, such as one in the cargo test harness, may have opened either number before `fork`, and the child would otherwise inherit it.
5. `ptrace(PTRACE_TRACEME)`. On failure, write the negative errno to the handshake pipe and `exit_group(1)`.
6. Close the write end of the handshake pipe.
7. `tgkill(pid, pid, SIGSTOP)`.

The parent closes its copy of the pipe’s write end and waits for the child. A `SIGSTOP` stop means tracing works. If the child exits instead, the parent reads the errno from the pipe.

The parent sets `PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL`. The clone, fork, and exec options are left for later features because this child creates no processes and does not `exec`.

### Child script

After the handshake, the child runs this script and nothing else. `report(v)` is `getpid` with `v` in `x0`. `getpid` ignores its arguments, and the tracer reads `x0` at that entry stop (D7).

1. `report(write_buffer_0)`
2. `report(write_buffer_1)`
3. `dup3(known_fd, control_fd, 0)`, `report(result)`
4. `close(control_fd)`, `report(result)`
5. `dup3(known_fd, target_fd, 0)`, `report(result)`. This `dup3` is the one the tracer cancels.
6. `close(target_fd)`, `report(result)`
7. For each `SIGSYS` candidate: the candidate call, `report(result)`
8. `exit_group(0)`

The child reads the write buffers with volatile loads after the handshake, so the compiler cannot reuse their initial zeros. The tracer knows the script and checks that each entry stop has the expected syscall number in `x8`.

### Classifying stops

The tracer resumes with `PTRACE_SYSCALL` and signal `0`, and waits with `waitpid(child, &status, __WALL)`.

| Wait status | Meaning |
|-------------|--------|
| Stopped with `SIGTRAP \| 0x80` | Syscall stop |
| Stopped with `SIGSYS` | `SIGSYS` stop |
| Stopped with any other signal | Unexpected signal |
| Exited or killed | The child is gone |

On arm64, `do_el0_svc` finishes `tgkill`, including its syscall-exit tracing check, before `exit_to_user_mode` delivers `SIGSTOP`. The first syscall stop after the handshake is therefore the **entry** of script step 1, with `x8 == 172` and `x7 == 0`.

- When `PTRACE_GET_SYSCALL_INFO` is available, its `op` decides entry or exit.
- Otherwise the tracer alternates entry and exit, starting with that entry, and requires `x7` to agree.
- A disagreement, an unexpected syscall number, an unexpected signal, or an early child death fails the check in progress. An unexpected `SIGSYS` is reported with its `si_code` and `si_syscall`. The tracer then cleans up and marks the remaining syscall checks `skip`.

### Checks

Checks run in the order below. Each result is `pass`, `fail`, `info`, or `skip`.

#### 1. Device identity

Collected before forking. All values are informational.

| Key | Source |
|-----|--------|
| `device.arch` | `std::env::consts::ARCH` |
| `device.os` | `std::env::consts::OS` |
| `device.android` | `ro.build.version.release` on Android, otherwise `none` |
| `device.android_sdk` | `ro.build.version.sdk` on Android, otherwise `none` |
| `device.kernel` | `uname` release |
| `device.page_size` | `sysconf(_SC_PAGESIZE)` |
| `device.seccomp` | The `Seccomp:` value in `/proc/self/status`: `0` off, `1` strict, `2` filter |

Android properties are read with bionic’s `__system_property_get`. A value that cannot be read is `unknown`.

#### 2. `traceme`

- `pass`: the child stopped with `SIGSTOP` and `PTRACE_SETOPTIONS` succeeded.
- `fail`: `PTRACE_TRACEME` returned an error, the child died, or `PTRACE_SETOPTIONS` failed. The detail names the errno. Every later check is `skip`.

Checks 3 through 5 run while the child is still at the initial `SIGSTOP`.

#### 3. `regsets`

1. Read `NT_PRSTATUS`. Require 272 bytes, a nonzero `pc`, and a 16-byte-aligned `sp`.
2. Write a sentinel into `x9`, read it back, and restore the original registers.
3. Read `NT_ARM_SYSTEM_CALL`. Require 4 bytes. Its value is not checked here, because arm64 `do_signal` resets `syscallno` to `-1` before any signal-delivery stop.

`pass` when all three succeed. `fail` otherwise, naming the regset and errno. A failure skips the syscall checks; memory and procfs still run.

At the entry stop of script step 1, the tracer reads `NT_ARM_SYSTEM_CALL` again and requires `172` (`getpid`). Otherwise `regsets` becomes `fail` and the remaining syscall checks are `skip`.

#### 4. Memory

| Check | Procedure | Success |
|-------|-----------|---------|
| `process_vm_readv` | Read the 32-byte read buffer. | 32 bytes equal to the pattern. |
| `peekdata` | Read the same buffer one word at a time with `PTRACE_PEEKDATA`. | Equal to the pattern. |
| `process_vm_writev` | Write a nonzero sentinel to `write_buffer_0`. | 8 bytes written, and script step 1 reports the sentinel. |
| `pokedata` | Write a different sentinel to `write_buffer_1` with `PTRACE_POKEDATA`. | Script step 2 reports the sentinel. |

Each of the four is `info`, with `ok` or the errno. Two required results summarize them:

- `memory_read`: `pass` if at least one read path works, otherwise `fail`.
- `memory_write`: `pass` if at least one write path works, otherwise `fail`.

The writes happen at the initial stop, and their results are filled in once script steps 1 and 2 have run. If those steps cannot run and the child is still stopped, a write is confirmed by reading the buffer back with a working read path. If the child is no longer stopped, unconfirmed writes stay `skip`, and `memory_write` is `skip` unless another write was confirmed. The report is printed only after the probe has finished, so the checks still appear in the order listed here.

`PTRACE_PEEKDATA` uses the raw `ptrace` syscall, which stores the word through `data`, so a word of all ones is not mistaken for an error.

`process_vm_readv` and `process_vm_writev` run in the tracer itself. AOSP allows both. In case a device traps them, the tracer installs a temporary `SIGSYS` handler around those two calls, with `SIGSYS` unblocked, that sets `x0` to `-ENOSYS` and records the trap, then restores the previous handler and mask. The result is reported as `sigsys`.

The guard is architecture-specific and exists only on aarch64. The aarch64 probe installs it around its `process_vm_*` calls. The `process_vm_*` wrappers and `mem.rs` do not install it themselves, so the x86_64 tests call them directly without a guard.

#### 5. Child `/proc`

- `proc_cwd`: `readlink /proc/<child>/cwd` must return `/`.
- `proc_fd`: `readlink /proc/<child>/fd/<known_fd>` must return `/dev/null`.

Each is `pass` or `fail` with the errno or the unexpected path.

#### 6. `syscall_stops` and `syscall_info`

The tracer resumes and expects the entry and exit of script step 1.

- `syscall_stops`: `pass` when the entry has `x8 == 172` and the exit has `x0 == child pid`. `fail` otherwise.
- `syscall_info`: `info ok` when `PTRACE_GET_SYSCALL_INFO` reports entry with `nr == 172` and `arch == AUDIT_ARCH_AARCH64`, and exit with `rval == child pid`. `info unavailable` with the errno when the request fails. `fail` when the request succeeds but reports the wrong operation or values.

When `syscall_info` is `fail`, the tracer stops using `PTRACE_GET_SYSCALL_INFO` and classifies stops with the fallback classifier. The remaining checks still run, and the probe result is `fail`.

#### 7. `cancel`

Steps 3 and 4 are the control. The uncancelled `dup3` must return `control_fd` and the following `close` must return `0`. Otherwise `cancel` fails with `control`.

At the entry stop of step 5:

1. Read `NT_PRSTATUS`.
2. Write the 4-byte value `-1` with `PTRACE_SETREGSET` `NT_ARM_SYSTEM_CALL`.
3. Set `regs[0]` to `-ENOENT` (`-2`).
4. Write `NT_PRSTATUS` with `PTRACE_SETREGSET`.
5. Resume with `PTRACE_SYSCALL`.
6. At the exit stop, record `x0` as `cancel.exit_x0`.
7. Resume with `PTRACE_SYSCALL`.
8. If the next stop is `SIGSYS`, read its siginfo, record `x0` as `cancel.sigsys_x0`, write `-ENOENT` to `x0` again, and resume with signal `0`.
9. At the entry stop of the following `report`, read `x0`.

`cancel` is `pass` when the child reports `-ENOENT` for step 5 and `-EBADF` (`-9`) for the `close` in step 6. Any other value is `fail`.

#### 8. `cancel_sigsys`

- `info raised` when step 8 saw `SIGSYS` with `si_code == SYS_SECCOMP`, `si_syscall == -1`, and `si_arch == AUDIT_ARCH_AARCH64`.
- `info not_raised` when the exit stop was followed directly by the next entry stop.
- `fail` when `SIGSYS` arrives with other siginfo values or before the exit stop.

`cancel.exit_x0` and `cancel.sigsys_x0` are informational. When the cancel is trapped, both are expected to equal `known_fd`, because `SECCOMP_RET_TRAP` restores the original `x0` before the exit stop.

#### 9. `SIGSYS` candidates

Each candidate is called with arguments that fail harmlessly or do nothing when the call is allowed (D4).

| Syscall | Number | Arguments |
|---------|--------|-----------|
| `set_robust_list` | 99 | `0, 0` |
| `rseq` | 293 | `0, 0, 0, 0` |
| `openat2` | 437 | `-1, 0, 0, 0` |
| `faccessat2` | 439 | `-1, 0, 0, -1` |
| `fchmodat2` | 452 | `-1, 0, 0, -1` |
| `close_range` | 436 | `1, 0, 0` |
| `clone3` | 435 | `0, 0` |
| `futex_waitv` | 449 | `0, 0, 0, 0, 0` |
| `io_uring_setup` | 425 | `0, 0` |
| `name_to_handle_at` | 264 | `-1, 0, 0, 0, 0` |
| `accept` | 202 | `-1, 0, 0` |
| `setuid` | 146 | `-1` |
| `setresuid` | 147 | `-1, -1, -1` |
| `chroot` | 51 | `0` |
| `mount` | 40 | `0, 0, 0, 0, 0` |
| `unshare` | 97 | `-1` |
| `bpf` | 280 | `-1, 0, 0` |
| `userfaultfd` | 282 | `-1` |
| `pidfd_getfd` | 438 | `-1, -1, 0` |
| `landlock_create_ruleset` | 444 | `0, 0, 0` |

Unused argument registers are `0`.

Expected sequence for a trapped call:

1. Entry stop, `x8` equal to the candidate number.
2. Exit stop. The kernel has skipped the call and restored the original `x0`.
3. `SIGSYS` stop. `PTRACE_GETSIGINFO` shows `si_code == SYS_SECCOMP`, `si_syscall` equal to the candidate number, and `si_arch == AUDIT_ARCH_AARCH64`.
4. The tracer writes `-ENOSYS` (`-38`) to `x0` and resumes with signal `0`.
5. The following `report` carries `-ENOSYS`.

Expected sequence for an allowed call: entry stop, exit stop, and then the `report` entry stop carrying the same value as `x0` at the exit stop.

Each candidate is `info trapped` or `info allowed <result>`.

#### 10. `sigsys_order`

- `pass` when at least one candidate was trapped and every trapped candidate followed the expected sequence.
- `fail` when `SIGSYS` arrives before an entry stop or between entry and exit, when its siginfo does not match, or when a `report` does not carry the expected value. The detail names the candidate and the observed sequence. A `SIGSYS` for a different syscall is reported as unexpected with its siginfo.
- `info not_observed` when no candidate was trapped (D5).

If the child is killed by `SIGSYS` without a stop, as `SECCOMP_RET_KILL_PROCESS` does, `sigsys_order` fails with `killed`.

### Why this order

On arm64, `el0_svc_common` calls `syscall_trace_enter`, which reports the ptrace entry stop and then runs seccomp. `SECCOMP_RET_TRAP` copies `orig_x0` back into `x0` and queues `SIGSYS`. The skipped call goes to `syscall_trace_exit`, which reports the exit stop. The queued signal is delivered on the way back to userspace, and that delivery is the `SIGSYS` stop.

Whether a `-1` cancel reaches seccomp depends on the kernel. Upstream 5.4 and 5.10 return before seccomp when the tracer set `-1`. Upstream 4.19, 5.15, 6.1, and 6.12 run seccomp with `-1`. Vendor kernels may carry either behavior, which is why the probe measures it.

### Cleanup and timeout

- The whole probe has a 10-second deadline. Waits for the child are bounded by that deadline.
- The tracer accepts at most 1000 stops. Exceeding that fails the check in progress.
- On timeout, the check in progress fails with `timeout`.
- Every wait checks the deadline before looking for a status.
- On every path, a child that is still alive is sent `SIGKILL` and reaped before the probe returns, waiting at most 2 seconds for the reap. A drop guard does this if the tracer unwinds.
- `PR_SET_PDEATHSIG` and `PTRACE_O_EXITKILL` end the child if Graft itself dies.
- The parent closes `known_fd` and the handshake pipe before returning.
- The probe runs on the thread that forked the child, because ptrace requests must come from the tracing thread.

### Output

Output is one `key=value` pair per line on stdout (D10). Values contain no newlines.

- `probe.version=1` is the first line.
- `device.*` lines follow.
- Each check prints `check.<name>=<status>` and, when there is detail, `check.<name>.detail=<text>`.
- Each candidate prints `sigsys.<syscall>=trapped` or `sigsys.<syscall>=allowed <result>`.
- `probe.result=pass` or `probe.result=fail` is the last line.

Example for an Android phone on a 5.15 kernel:

```text
probe.version=1
device.arch=aarch64
device.os=android
device.android=14
device.android_sdk=34
device.kernel=5.15.104-android13-8
device.page_size=4096
device.seccomp=2
check.traceme=pass
check.regsets=pass
check.process_vm_readv=info
check.process_vm_readv.detail=ok
check.peekdata=info
check.peekdata.detail=ok
check.process_vm_writev=info
check.process_vm_writev.detail=ok
check.pokedata=info
check.pokedata.detail=ok
check.memory_read=pass
check.memory_write=pass
check.proc_cwd=pass
check.proc_fd=pass
check.syscall_stops=pass
check.syscall_info=info
check.syscall_info.detail=ok
check.cancel=pass
check.cancel.detail=dup3 result=-2 close=-9
check.cancel_sigsys=info
check.cancel_sigsys.detail=raised exit_x0=3 sigsys_x0=3
sigsys.set_robust_list=trapped
sigsys.rseq=trapped
sigsys.close_range=allowed -22
sigsys.setresuid=allowed 0
check.sigsys_order=pass
check.sigsys_order.detail=entry,exit,sigsys
probe.result=pass
```

The example shortens the candidate list. A real run prints all 20.

### Exit status

| Outcome | Status |
|---------|--------|
| `--help` | 0 |
| Every required check passed | 0 |
| At least one required check failed | 1 |
| Usage error | 125 |
| Unsupported host | 125 |
| Setup error before the child exists, such as a failed `open`, `pipe2`, or `fork` | 125 |

Required checks are `traceme`, `regsets`, `memory_read`, `memory_write`, `proc_cwd`, `proc_fd`, `syscall_stops`, `cancel`, and `sigsys_order`. `syscall_info` and `cancel_sigsys` count as failures only in the `fail` cases defined above. `sigsys_order=info` with `not_observed` does not fail the probe (D5, D11).

## Crate contract

Exact internal names may vary. The public entry points below must exist.

### `backend-ptrace`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `probe::run()` | `Result<ProbeReport, ProbeError>` | `cli` | Runs the whole probe with the 10-second deadline. |
| `ProbeError` | enum | `probe::run` | `UnsupportedHost` and `Setup(io::Error)`. |
| `ProbeReport.device` | `DeviceInfo` | identity | The `device.*` fields. |
| `ProbeReport.checks` | `Vec<Check>` | probe | In the fixed order above. |
| `ProbeReport.sigsys` | `Vec<Candidate>` | probe | One per candidate that ran. |
| `ProbeReport::passed()` | `bool` | checks | True when no check is `fail`. |
| `Check` | `{ name: &'static str, status: Status, detail: Option<String> }` | probe | |
| `Status` | enum | probe | `Pass`, `Fail`, `Info`, `Skip`. |
| `Candidate` | `{ name: &'static str, nr: i32, outcome: Trap }` | probe | `Trapped` or `Allowed(i64)`. |

`probe::run` and these types exist on every target. On unsupported targets `probe::run` returns `UnsupportedHost`.

Internal layout (D13):

| Module | Contents |
|--------|----------|
| `sys/` | The only `unsafe` code: fork and the child script, raw `svc`, ptrace requests, regsets, siginfo, syscall info, bounded wait, kill, `process_vm_*`, peek and poke, `uname`, page size, Android properties, and the temporary `SIGSYS` guard. Safe `pub(crate)` wrappers return `io::Result`. |
| `mem.rs` | Read and write tracee memory through `process_vm_*` or peek and poke. |
| `procfs.rs` | `cwd(pid)` and `fd_path(pid, fd)` returning `io::Result<PathBuf>`. |
| `probe.rs` | The script, the stop classifier, the checks, and the report. |

The probe logic is compiled on every target so that scripted tests run on x86_64. Only the `sys` implementation of the tracee is limited to aarch64. `probe` drives the tracee through a crate-private trait with operations for waiting, reading and writing registers, setting the syscall number, reading siginfo and syscall info, memory access, procfs, and resuming. Production uses the `sys` implementation. Tests use a scripted one.

Architecture split (D9):

| Code | Compiled on |
|------|-------------|
| Architecture-neutral `sys/` wrappers: fork and the handshake with `PTRACE_TRACEME`, bounded wait, `PTRACE_SETOPTIONS`, resume, kill and reap, `PTRACE_GETSIGINFO`, `process_vm_readv` and `process_vm_writev`, `PTRACE_PEEKDATA` and `PTRACE_POKEDATA`, `uname`, and page size | aarch64 Linux, aarch64 Android, and x86_64 Linux |
| `mem.rs` and `procfs.rs` | aarch64 Linux, aarch64 Android, and x86_64 Linux |
| The raw aarch64 child script, regset reads and writes, `NT_ARM_SYSTEM_CALL`, `PTRACE_GET_SYSCALL_INFO`, the temporary `SIGSYS` guard, and the real tracee used by `probe::run` | aarch64 Linux and aarch64 Android |

- The shared handshake is one implementation. It issues its syscalls through a small raw syscall primitive for each architecture: `svc #0` on aarch64 and `syscall` on x86_64. The x86_64 primitive is used only by the handshake and the test child. It follows the same `asm!` rules, with `rax` as the in-out operand and `rcx` and `r11` clobbered.
- The fork wrapper takes the body the child runs after the handshake. On aarch64 the probe passes its script. Tests pass a test-only body.
- `PTRACE_PEEKDATA` and `PTRACE_POKEDATA` use the host’s `ptrace` syscall number.
- In a non-test x86_64 build the neutral wrappers have no caller. Allow `dead_code` for them on that target only.

`tracer`, `seccomp`, `syscalls`, `scratch`, and `elf` stay stubs. `PtraceBackend::exec` keeps returning its stub error.

`crates/backend-ptrace/Cargo.toml` adds `libc = "0.2"`, which is already in `Cargo.lock`. The crate root denies `unsafe_code` outside `sys`.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `Invocation::SelftestProbe` | variant | parser | |
| `selftest::probe()` | `u8` | `main` | Calls `backend_ptrace::probe::run`, prints the report, and returns the exit status. |
| `selftest::render(&ProbeReport)` | `String` | report | Produces the `key=value` lines. |

### Other crates

| Crate | This feature |
|-------|----------------|
| `oci-core` | No change (D12). |
| `runtime-api` | No change to `BindMount`, `RuntimeSpec`, or `RuntimeBackend` (D12). |
| `backend-proot` | No change. |

## Host tests

Host tests need no `proot`, image, store, or network (D9).

On every host:

- Parser tests in `crates/cli/src/args.rs`.
- Rendering and exit-status tests in `crates/cli/src/selftest.rs` using constructed reports.
- Probe logic tests in `crates/backend-ptrace/src/probe.rs` using a scripted tracee. They cover the first `getpid` entry stop, the `NT_ARM_SYSTEM_CALL` check at that stop, the fallback classifier, cancel with and without `SIGSYS`, trapped and allowed candidates, out-of-order `SIGSYS`, mismatched siginfo, memory fallbacks, procfs errors, unexpected stops, and timeout.
- Layout tests for the UAPI structures: `user_pt_regs` is 272 bytes, `ptrace_syscall_info` fields are at the offsets above, and the `SIGSYS` fields are decoded from a hand-built 128-byte siginfo.
- `crates/cli/tests/selftest.rs` runs the built binary. On a non-aarch64 host it expects 125 and the unsupported-host message. On aarch64 it expects a complete report whose `probe.result` agrees with the exit status.

On x86_64 Linux and on aarch64, real tests in `backend-ptrace` exercise the architecture-neutral wrappers against a child forked with the shared handshake. The test-only child body makes one `getpid` call and then `exit_group(0)`, or blocks forever for the timeout test.

- The handshake stops the child with `SIGSTOP`, and `PTRACE_SETOPTIONS` with `TRACESYSGOOD | EXITKILL` succeeds.
- `PTRACE_GETSIGINFO` at that stop reports `SIGSTOP`.
- Resuming with `PTRACE_SYSCALL` produces syscall stops reported as `SIGTRAP | 0x80`, and the child then exits 0.
- `process_vm_readv` and `PTRACE_PEEKDATA`, through `mem.rs`, read a known pattern from the child. A word of all ones reads back correctly through `PTRACE_PEEKDATA`.
- `process_vm_writev` and `PTRACE_POKEDATA`, through `mem.rs`, write a value that reads back from the child and leaves the parent’s copy unchanged. These calls run without the `SIGSYS` guard.
- `procfs::cwd` returns `/` and `procfs::fd_path` returns `/dev/null` for the child’s known descriptor.
- A bounded wait on a blocked child times out at its deadline.
- Killing and reaping a stopped child leaves no child behind, and dropping the guard does the same.
- `uname` returns a nonempty release, and the page size is a power of two of at least 4096.

On aarch64 hosts only, `#[cfg(target_arch = "aarch64")]` tests in `backend-ptrace` run the real probe:

- A normal run passes `traceme`, `regsets`, `syscall_stops`, `memory_read`, `memory_write`, `proc_cwd`, `proc_fd`, and `cancel`.
- A test-only option makes the child call `prctl(PR_SET_NO_NEW_PRIVS, 1)` and then install a seccomp filter before `PTRACE_TRACEME` that traps `set_robust_list` and `-1` with `SECCOMP_RET_TRAP`. The test expects `sigsys.set_robust_list=trapped`, `sigsys_order=pass`, and `cancel=pass`. `cancel_sigsys` may be `raised` or `not_raised` depending on the kernel.
- A test-only option makes the child hang, and a shortened deadline produces a `timeout` failure with no child left behind.

The test-only options and the test child body are compiled only under `#[cfg(test)]`. The real wrapper and probe tests assume the host allows tracing a child.

Because the development machine is x86_64, `verify` also type-checks the aarch64 code:

```bash
rustup target add aarch64-unknown-linux-gnu aarch64-linux-android
cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu
cargo check -p backend-ptrace --all-targets --target aarch64-linux-android
```

`backend-ptrace` has no C dependency, so these checks need no cross compiler.

## Device test

File: `crates/cli/tests/device_probe.rs`. One test named `device_probe`, marked `#[test]` and `#[ignore = "needs an aarch64 Termux device"]`.

```bash
cargo test -p graft --test device_probe -- --ignored --nocapture
```

Steps inside the test:

1. Fail immediately unless `cfg!(target_arch = "aarch64")`.
2. Run `graft selftest --probe` with `GRAFT_STORE` pointing at a path that does not exist.
3. Print the output so it can be saved.
4. Assert that the first line is `probe.version=1`, that every check is present, and that all 20 candidates are present when `traceme` and `regsets` passed.
5. Assert that the store path was not created.
6. Assert that the exit status is 0 and the last line is `probe.result=pass`.

The test needs neither `proot` nor network access.

## Acceptance criteria

Host tests must cover at least the following.

1. **Parsing:** `selftest --probe` parses; bare `selftest`, unknown flags, and extra arguments exit 125; `--help` works; `--backend proot selftest --probe` is accepted and `--backend native selftest --probe` is rejected; help lists the command.
2. **Unsupported host:** on a non-aarch64 host, `graft selftest --probe` exits 125 with the unsupported-host message and empty stdout.
3. **Handshake:** a failed `PTRACE_TRACEME` yields `traceme=fail` with its errno and `skip` for every later check.
4. **Stop classification:** the first syscall stop is the entry of the first `getpid`, and both the `GET_SYSCALL_INFO` path and the fallback path classify entry and exit. A disagreement fails.
5. **Cancel:** the tracer writes `-1` through `NT_ARM_SYSTEM_CALL` and `-ENOENT` to `x0` before resuming. A wrong reported result or a successful `close(target_fd)` fails `cancel`.
6. **Cancel with `SIGSYS`:** a `SIGSYS` with `si_syscall == -1` after the exit stop is swallowed, `x0` is restored to `-ENOENT`, and `cancel_sigsys` reports `raised`.
7. **`SIGSYS` order:** entry, exit, `SIGSYS` passes. `SIGSYS` before entry, a wrong `si_code`, or a wrong `si_syscall` fails. No trapped candidate yields `not_observed` and does not fail the probe.
8. **Memory:** one working read path and one working write path pass. Losing both paths of either kind fails.
9. **Procfs:** an error or an unexpected path fails `proc_cwd` or `proc_fd`.
10. **Timeout and cleanup:** a tracee that never stops produces `timeout`, and the child is killed and reaped.
11. **Output:** rendered output starts with `probe.version=1`, ends with `probe.result`, and has one `key=value` pair per line.
12. **Exit status:** a passing report exits 0, a report with a failed check exits 1, and a setup error exits 125.
13. **Neutral wrappers:** the real wrapper tests are built for both x86_64 Linux and aarch64 and pass on the host running `verify`, covering the handshake, options, siginfo, resume, both memory paths, procfs, bounded wait, kill and reap, `uname`, and page size.
14. **Boundaries:** `oci-core`, `runtime-api`, and `backend-proot` are unchanged. `unsafe` in `backend-ptrace` appears only in `src/sys/`. `PtraceBackend::exec` still returns its stub error.
15. **Workspace:** `cargo fmt --all -- --check`, `cargo build --workspace`, and `cargo test --workspace` succeed, and the two aarch64 `cargo check` commands succeed. The device tests are reported as ignored.

Manual device acceptance: on a phone, `cargo test -p graft --test device_probe -- --ignored --nocapture` reports `1 passed`, and its output is saved.

## How this fits the roadmap

`ptrace-device-probe` is the first Phase 2 feature and is implemented now, ahead of the Phase 1 device run (D1). `ptrace-path-slice` reuses its `sys`, `mem`, and `procfs` code. It starts only after both gates are met: `device_run` has passed on a phone (D1), and one phone’s probe output has been recorded (D14). `ptrace-sigsys` uses the recorded order and cancel behavior. `ops-device-matrix` collects this output for a 4 KB phone and a 16 KB device. `cli-selftest` later fills in bare `graft selftest` and can include this report. `cli-backend-select` can use `probe::run` as the startup check that Section 6 describes.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #50 | **No-op.** The probe uses no image or store. Mark as skipped (D12). |
| `runtime` | #51 | **No-op.** `RuntimeSpec` and `RuntimeBackend` stay unchanged. Mark as skipped (D12). |
| `backend` | #52 | **Implement** `sys/`, `mem.rs`, `procfs.rs`, and `probe.rs` in `crates/backend-ptrace`, with their tests. |
| `cli` | #53 | **Implement** the parser change, `crates/cli/src/selftest.rs`, `crates/cli/tests/selftest.rs`, and `crates/cli/tests/device_probe.rs`. |
| `verify` | #54 | **Run** workspace format, build, and test, the aarch64 type-checks, and the acceptance list. Record the phone run as manual (D14). |
| `docs` | #55 | **Update** README, add `docs/decisions/009-ptrace-device-probe.md` and `docs/learn/ptrace-device-probe.md`, refresh stale status lines in existing lessons, and record the `ptrace-path-slice` gates in `docs/feature-backlog.md`. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Implementation must include an instructional document with exercises and examples at `docs/learn/ptrace-device-probe.md`. It teaches the Rust, Linux kernel, and operating-system ideas behind this feature, in the format of `docs/learn/cli-detach.md`: what the feature is, where it lives, concepts, runnable examples, and exercises with checks. Do not write the lesson during spec.

Relationship to existing lessons:

- [android-host-and-device-probe.md](../learn/android-host-and-device-probe.md) stays the overview of the Android host and of why a probe exists. The new lesson shows how Graft’s probe is built and how to read its output.
- [syscall-cancel-and-sigsys.md](../learn/syscall-cancel-and-sigsys.md) stays the conceptual lesson on cancelling a syscall and repairing `SIGSYS`. The new lesson applies those ideas to the probe’s cancel and order checks and links back instead of repeating them.
- [aarch64-ptrace-tracer.md](../learn/aarch64-ptrace-tracer.md) introduces the tracer loop. The new lesson is the first place that loop exists in Graft.

Concepts the lesson should cover:

- **Forking a Rust process.** Why the child of a multithreaded process may only make raw syscalls, and why the child branch never returns.
- **Raw syscalls.** The aarch64 calling convention, `svc #0` in `core::arch::asm!`, and negative errno results compared with `libc`’s `-1` and `errno`.
- **Confining `unsafe`.** Safe wrappers in `sys/`, `// SAFETY:` comments, and `#[deny(unsafe_code)]`.
- **Register sets.** `PTRACE_GETREGSET`, the `iovec`, `#[repr(C)]` layouts, and the difference between `x8` and `syscallno`.
- **Classifying syscall stops.** `TRACESYSGOOD`, the first stop after the handshake, `x7`, and `PTRACE_GET_SYSCALL_INFO`.
- **Proving a cancel.** An absent side effect plus a synthesized result, and reporting a value through an unused register.
- **Seccomp and `SIGSYS`.** The kernel path from entry stop to `SIGSYS`, `siginfo_t` fields, the `x0` rollback, and why kernels differ on a `-1` cancel.
- **Reading another process’s memory.** `process_vm_readv` and `process_vm_writev` compared with `PTRACE_PEEKDATA` and `POKEDATA`.
- **procfs.** What `/proc/<pid>/cwd` and `/proc/<pid>/fd/<n>` reveal.
- **Bounded waits and cleanup.** Deadlines, reaping children, drop guards, and parent-death signals.
- **Testing across architectures.** `#[cfg(target_arch)]`, a trait that lets a scripted tracee replace the kernel, and cross type-checking.

Include host examples that run with `sh`, `python3`, `cc`, or `rustc`, and one phone exercise that runs `graft selftest --probe` and explains each line of the result.

The `docs` task also:

- Adds `docs/decisions/009-ptrace-device-probe.md` with context, decision, alternatives considered, and consequences.
- Updates `docs/feature-backlog.md` so the Phase 2 gate and the **Next to implement** line say that `ptrace-path-slice` starts only after the Phase 1 `device_run` test has passed on a phone (D1) and one phone’s probe output has been recorded (D14). Adds a short note to `docs/decisions/005-cli-run.md` pointing to ADR 009 for that change.
- Adds the lesson to `docs/learn/README.md` and updates its `backend-ptrace` and `graft` status rows.
- Updates stale status lines and stub-reading exercises in `docs/learn/android-host-and-device-probe.md`, `docs/learn/aarch64-ptrace-tracer.md`, `docs/learn/syscall-cancel-and-sigsys.md`, `docs/learn/cargo-workspace-and-crate-boundaries.md`, `docs/learn/fd-and-cwd-tracking.md`, `docs/learn/scratch-memory.md`, and `docs/learn/graft-cli-and-runtime-backend.md`.

## Touchpoints

- Likely edits: `crates/backend-ptrace/Cargo.toml`, `Cargo.lock`, `crates/backend-ptrace/src/lib.rs`, `src/sys/mod.rs` and new files under `src/sys/`, `src/mem.rs`, `src/procfs.rs`, new `src/probe.rs`, `crates/cli/src/args.rs`, `crates/cli/src/main.rs`, new `crates/cli/src/selftest.rs`, new `crates/cli/tests/selftest.rs`, and new `crates/cli/tests/device_probe.rs`.
- Docs edits: `README.md` (status, the probe command, host and device test commands), new `docs/decisions/009-ptrace-device-probe.md`, new `docs/learn/ptrace-device-probe.md`, `docs/feature-backlog.md`, `docs/decisions/005-cli-run.md`, and the lessons listed under **Teaching**.
- Host tests vs device tests: sequencing, classification, rendering, and parsing run on any host. The architecture-neutral wrappers run for real on x86_64 Linux and aarch64. The real probe runs on aarch64 hosts. Android’s own seccomp behavior is observed on a phone.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/backend-ptrace` has empty modules and a stub `exec`.
- `crates/cli/src/args.rs` has no `selftest` command.
- Pull, store, extract, container preparation, `graft run`, `graft tui`, and detached containers **are** implemented.

## Risks

- The x86_64 development machine executes the architecture-neutral wrappers, but the aarch64 child script, regset access, `PTRACE_GET_SYSCALL_INFO`, and the `SIGSYS` guard are only type-checked there (D9).
- The x86_64 raw syscall primitive is extra code that exists only for testing.
- The real wrapper tests fail on a host that denies ptrace of a child, and the unguarded `process_vm_*` tests would end the test process if a host trapped those calls with `SIGSYS`.
- This feature can finish before the Phase 1 device run has passed. `ptrace-path-slice` remains gated on that run (D1).
- A debug build can insert calls into the child script, for example panic paths. The script must avoid them, and the tracer fails on any unexpected syscall.
- Running `graft selftest --probe` under `strace` or another tracer makes `PTRACE_TRACEME` fail.
- A container or hardened host may apply a seccomp policy other than Android’s. The probe reports what it sees.
- The candidate list reflects AOSP 11–16. Later Android releases may change which calls are trapped, and the list does not cover every syscall.
- If a device traps one of the script’s own calls, such as `getpid` or `dup3`, the probe fails at that point and reports the call.
- `ops-android-build` is not done, so a phone run uses a native Termux build.

## Out of scope

- Path translation, scratch memory, and remote `mmap` injection (`ptrace-path-slice`)
- The `SIGSYS` repair table (`ptrace-sigsys`)
- The general tracer loop, threads, and `execve` handling
- `--backend native` (`cli-backend-select`)
- The full `graft selftest` (`cli-selftest`)
- The 16 KB guest `execve` check and recording results across devices (`ops-device-matrix`, D6)
- Cross-compiled release builds (`ops-android-build`)
- Seccomp acceleration
- Marking `ptrace-device-probe` implemented or ✅ in the backlog during spec

## Open decisions

None. Every choice for this feature is in **Locked decisions** and **Behavior spec**.

---

## Implementation result

### Changes

- `crates/backend-ptrace/src/sys/`: UAPI layouts (`uapi.rs`), architecture-neutral ptrace, wait, memory, and host wrappers (`neutral.rs`), the raw syscall primitives, fork, handshake, and `Child` drop guard (`child.rs`), and the aarch64 regsets, syscall info, `SIGSYS` guard, child script, and real tracee (`aarch64.rs`).
- `crates/backend-ptrace/src/mem.rs` and `procfs.rs`: tracee memory access and `/proc` link reads.
- `crates/backend-ptrace/src/probe.rs`: `probe::run`, the report types, the `Tracee` trait, stop classification, the checks, and scripted tests.
- `crates/backend-ptrace/src/lib.rs` denies `unsafe_code` outside `sys`. `Cargo.toml` adds `libc`.
- `crates/cli/src/args.rs`, `main.rs`, and `selftest.rs`: `graft selftest --probe`, rendering, and exit status.
- `crates/cli/tests/selftest.rs` and `crates/cli/tests/device_probe.rs`.
- Docs: `README.md`, `docs/decisions/009-ptrace-device-probe.md`, `docs/decisions/005-cli-run.md`, `docs/feature-backlog.md`, `docs/learn/ptrace-device-probe.md`, `docs/learn/README.md`, and the stale lesson status lines.

### Verification

- [x] `cargo fmt --all -- --check` passed.
- [x] `cargo build --workspace` passed.
- [x] `cargo test --workspace` passed: 288 passed, 0 failed, 4 ignored device tests.
- [x] On an aarch64 Linux 6.12 kernel in `qemu-system-aarch64`, with `aarch64-unknown-linux-musl` binaries: `graft selftest --probe` passed, the 33 `backend-ptrace` tests passed, `selftest` and `device_probe` passed, and a `SECCOMP_RET_TRAP` wrapper on five candidates and `-1` produced `cancel_sigsys=raised` and `sigsys_order=pass`.
- [x] `cargo check -p backend-ptrace --all-targets --target aarch64-unknown-linux-gnu` and `--target aarch64-linux-android` passed with no warnings.
- [x] `cargo clippy -p backend-ptrace --all-targets` on the host and both aarch64 targets reported no warnings.
- [x] The host examples in `docs/learn/ptrace-device-probe.md` ran successfully.
- [ ] Manual: run `cargo test -p graft --test device_probe -- --ignored --nocapture` on an aarch64 Termux phone and save its output.

### Deviations from spec

- None in behavior. The spec's stop classification and `regsets` sections were corrected to match arm64: the first syscall stop is the entry of the first `getpid`, and the value of `NT_ARM_SYSTEM_CALL` is checked at that stop.
- Implementation choices where the spec was silent:
  - Bounded waits use `waitpid` with `__WALL | WNOHANG` and sleep between polls.
  - The handshake pipe is also `O_NONBLOCK`, so reading a failure errno cannot hang when another forked test child inherited the write end.
  - The child reads the write buffers with an `asm!` load and unrolls the candidate list with constant indices, so debug builds put no panic checks on the child path.
  - When the `cancel` control fails, `cancel` is `fail`, `cancel_sigsys` stays `skip`, and the remaining script still runs.
  - `dead_code` is also allowed for the probe logic and UAPI layouts on targets other than aarch64 Linux and Android, where only tests call them.

### Follow-ups

- Record one phone’s probe output and a passing `device_run` before starting `ptrace-path-slice`.
- Close issues #49–#55 with a token that can write to issues.

---

## Handoff summary

- `graft selftest --probe` traces a forked child that runs a fixed script of raw aarch64 syscalls and prints a `key=value` report.
- The report covers tracing, regsets, `GET_SYSCALL_INFO`, a `dup3` cancel, memory access, child `/proc`, and `SIGSYS` for 20 syscalls.
- A trapped call is expected as entry stop, exit stop, then `SIGSYS`. A `SIGSYS` after a `-1` cancel is swallowed and `x0` is restored.
- The probe and the first reusable wrappers live in `backend-ptrace`. `oci-core` and `runtime-api` are unchanged, and `cli` only parses and prints.
- D1–D14 are locked, and no open decisions remain. The probe is implemented now, and `ptrace-path-slice` waits for a passing `device_run` and one recorded phone probe result.
