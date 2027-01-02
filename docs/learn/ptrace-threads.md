# Threads, clone races, non-leader execve, and signals

## What this feature is

A guest is rarely one single-threaded process. Alpine `sh` forks. glibc starts threads. `make -j` races clone stops. Ctrl-C sends `SIGINT`. After this feature, `PtraceBackend::exec` follows every new TID, keeps per-TID syscall and scratch state, lets a non-leader thread `execve`, and delivers ordinary signals.

One TID is no longer the rule. An extra accepted task does not end `exec` with `unexpected extra process or thread`. The ignored `device_threads` test calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[Signals and threads](signals-and-threads.md) is the concept note. [Scratch memory](scratch-memory.md) is the prerequisite for per-TID slots. [aarch64 ptrace tracer](aarch64-ptrace-tracer.md) is the prerequisite for `waitpid`, ptrace options, and per-TID state. [Virtual uid 0](ptrace-fake-root.md) is the prerequisite for credentials that threads in one group share. [Android SIGSYS repair](ptrace-sigsys.md) is the prerequisite for `rseq` and `set_robust_list` at thread start.

## Where it lives

| Item | Location |
| --- | --- |
| Task table | `crates/backend-ptrace/src/tasks.rs`: pending stops, dense slots, `clone` / `clone3` flags |
| Scratch slots | `crates/backend-ptrace/src/scratch.rs`: `slot_addr`, mapping growth |
| Wait and options | `crates/backend-ptrace/src/sys/child.rs`, `uapi.rs`: `waitpid(-1, __WALL)`, `TRACECLONE` / `TRACEFORK` / `TRACEVFORK` |
| Signal catch | `crates/backend-ptrace/src/sys/forward.rs` |
| Tracer | `crates/backend-ptrace/src/tracer.rs` |
| Decisions | [docs/decisions/015-ptrace-threads.md](../decisions/015-ptrace-threads.md) |
| Tests | `backend-ptrace` unit tests, `crates/cli/tests/device_threads.rs` |
| Runs on | Pending-stop, slot assignment, and flag decode on any host. Real multi-TID `exec` on aarch64 Linux or Android. |

## Concepts

### Why a TID is what `waitpid` reports, and why `getpid` returns the TGID

Linux schedules threads. A **thread group** is what userspace usually calls a process. Each thread has a thread id, **TID**. The thread group id, **TGID**, is the TID of the group leader. `getpid` returns the TGID. `gettid` returns the TID. After more than one TID exists, `waitpid` of the original pid alone can miss a worker that stopped. The tracer loops with `waitpid(-1, ..., __WALL)` and treats the returned number as the TID that stopped.

`/proc/<tid>/fd` and `/proc/<tid>/cwd` stay the source of truth. Reads use the TID that stopped.

### Why `CLONE_VM` shares scratch mapping and still needs a private slot per TID

`CLONE_VM` shares the address space, so threads share one scratch mapping and one slot table. Two TIDs can be inside a rewritten syscall at the same time. Each TID therefore owns a private 8 KiB slot from syscall entry until that TID’s exit stop. A `fork` or `clone` without `CLONE_VM` gets a new address space and a new mapping. `execve` drops the mapping on `PTRACE_EVENT_EXEC` and allocates again at the next stop. A failed `execve` keeps the old mapping.

D8 A starts with enough slots for the live TIDs of that `mm`. When the mapping is full, the tracer injects a larger mapping, copies live slot bytes, and uses the new base. Slot size stays 8 KiB.

### Why a child `SIGSTOP` can arrive before `PTRACE_EVENT_CLONE`

With `PTRACE_O_TRACECLONE`, `TRACEFORK`, and `TRACEVFORK`, the kernel stops the new task and reports a ptrace event on the parent. Those two stops have no guaranteed order. If the tracer ignores an unknown TID, the child’s `SIGSTOP` is lost and the child stays stopped forever. `TRACEVFORK` also reports `PTRACE_EVENT_VFORK_DONE` on the parent after the child execs or exits. That stop is `SIGTRAP`. Resume it with signal 0. Delivering `SIGTRAP` kills the parent.

The pending-stop map stores that stop under the child TID. When the clone, fork, or vfork event arrives, the tracer creates per-TID state and applies the remembered stop. `PTRACE_SETOPTIONS` waits until that new TID is stopped. Setting options at the clone event can fail with `ESRCH` if the child is still running.

### Why `waitpid` must use `-1` and `__WALL` once more than one TID exists

`waitpid(pid)` waits for one process. A traced thread or a forked child is a different waitable task. `__WALL` includes clone children that are not ordinary `fork` children. `-1` means any traced task. One tracer thread owns all mutation. Tracee threads may run in parallel.

`CLONE_VFORK` means the parent waits until the child execs or exits. The tracer must keep servicing the child during that window.

### Why `execve` from a worker kills sibling threads and replaces the address space

Any live TID may call `execve`. On success the other threads in the group disappear, the address space is replaced, and the surviving thread becomes the leader. The tracer drops sibling TID state, drops the old mapping, remembers the new guest path, and answers `/proc/self/exe` with that path. A failed `execve` raises no `PTRACE_EVENT_EXEC` and leaves every thread in place. The recorded phone returns `EACCES` for `execve` of an app-data file. The initial start maps that case. A later static `execve` that gets the same errno is mapped in the stopped tracee. A later dynamic `execve` maps the loader and the guest the way the first start does. A vfork child still shares the parent until `execve` succeeds. When the phone refuses that `execve`, the tracer first execs `/system/bin/linker64` so the child has a private address space, then maps the guest. The child does not become the session leader. The later start is attempted when the register return or the syscall-exit value is `EACCES`. Otherwise the worker exits, the leader keeps waiting, and the device test never returns. Mapping that image first stops the other threads and leaves them stopped. `SIGKILL` sent to the leader kills the whole thread group, including the stopped worker, and the next write then fails with `ESRCH`. Ending the leader with `exit` can hang: the group leader stays unreaped while the worker lives, so a blocking wait for that death never returns. The leftover stopped threads die when the new image calls `exit_group`. Reaping must not mark the traced child gone, and the next write has to target the surviving worker TID. The kernel did not swap TIDs, so the task table keeps the worker TID that `waitpid` still reports.

Threads in one group share guest cwd, virtual creds, sidecar, the `O_CLOEXEC` side table, and the remembered exe path (D3 A). A forked child copies that state and then owns its own copies. The sidecar file stays one `meta_db`. After a worker exits, the tracer still keys that shared state by the thread-group id. Treating the reaped worker TID as a new process loses the leader's state. The device guest forks with `clone(SIGCHLD)`, which is a new process, not a thread.

### Why the guest child called `setsid`, and why the tracer must forward `SIGINT` / `SIGTERM`

The guest handshake calls `setsid`, so the child leaves the terminal process group. A terminal Ctrl-C does not reach that child by process group. D4 A keeps delivering a ptrace signal-delivery stop by resuming with that signal, except `SIGSYS` repair and the pre-start `SIGSTOP`. The tracer also catches `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM` and injects each caught signal into the current thread-group leader (D5 A). Thread-directed signals the guest sends itself stay kernel-delivered.

### Why a caught `SIGUSR1` must be injected as `SIGUSR1`

The tracer records a caught signal in bit `signal` of a pending mask. Delivery must test that same bit and inject that same signal number. Starting at signal 1 and shifting the mask injects signal N+1. `SIGUSR1` is 10, so the guest received `SIGSEGV` (11) while it was waiting in `sched_yield`. The dump then shows `si_code=0`, because that `SIGSEGV` was sent by the tracer, and the PC is still the yield site.

### Why the signal restorer address must not come from the GOT

The device guest is built `-nostdlib -static-pie`. It has no C runtime relocator. A kernel `execve` maps a static PIE and does not apply `R_AARCH64_RELATIVE`. Taking an `extern` function address in C loads the GOT. `signal_restorer_addr` uses `ADR`, which is PC-relative and needs no relocation.

### Why a syscall restart code must not be overwritten

If a real syscall exits with `-ERESTARTSYS`, `-ERESTARTNOINTR`, `-ERESTARTNOHAND`, or `-ERESTART_RESTARTBLOCK`, the tracer leaves registers alone so `SA_RESTART` works. Cancel still uses `NT_ARM_SYSTEM_CALL` `-1` and always sets `x0`. The tracer does not synthesize restart codes.

### Why `clone3` may run on this phone and still needs the same follow-up as `clone`

The recorded phone allowed `clone3` and returned `-EINVAL` for empty probe arguments. D2 A keeps ADR 011: a trapped `clone3` returns `-ENOSYS`; an allowed `clone3` keeps the kernel result. Flags come from the first `u64` of guest `clone_args`. A task that allowed `clone3` creates is followed like `clone`. The tracer does not rewrite clone flags. Guest pids stay the real kernel ids.

## Examples you can run on a Linux host

### TID versus pid

```bash
python3 - << 'PY'
import os, threading
print("pid", os.getpid())
def worker():
    print("worker tid", threading.get_native_id(), "pid", os.getpid())
t = threading.Thread(target=worker)
t.start(); t.join()
PY
```

Expected: one pid, and a worker tid that differs from that pid.

### fork creates a new process

```bash
python3 - << 'PY'
import os
pid = os.fork()
if pid == 0:
    print("child", os.getpid())
    os._exit(0)
else:
    print("parent reaped", os.waitpid(pid, 0)[0])
PY
```

Expected: the child prints its own pid, and the parent reaps that pid.

### Host tests of the task table and tracer

```bash
cargo test -p backend-ptrace --lib --locked tasks
cargo test -p backend-ptrace --lib --locked
```

Expected: a pending `SIGSTOP` is stored and applied when the clone event arrives; two `CLONE_VM` TIDs receive different slots; `clone` and `clone3` flags decode; a trapped `clone3` stays `-ENOSYS`; an allowed `clone3` is not cancelled; a restart exit leaves registers unchanged; prior slices still hold.

### A small Rust sketch of the pending-stop map

Save this as `/tmp/pending_stop.rs`:

```rust
use std::collections::HashMap;

fn main() {
    let mut pending = HashMap::new();
    pending.insert(11, "SIGSTOP");
    let child = 11;
    println!("held {}", pending.remove(&child).unwrap());
    println!("empty {}", pending.is_empty());
}
```

```bash
rustc /tmp/pending_stop.rs -o /tmp/pending_stop && /tmp/pending_stop
```

Expected: `held SIGSTOP` then `empty true`. Graft’s table does the same when the child stops before the clone event.

## Exercises

### 1. TID versus pid

A process has three threads. `getpid` in each thread returns 4400. One thread’s `gettid` returns 4407. What are the TGID and that thread’s TID?

**Check.** TGID 4400. TID 4407. The leader’s TID equals the TGID.

### 2. Shared scratch

Thread 4407 and thread 4400 both run in one process with `CLONE_VM`. Do they share the scratch mapping? Do they share a scratch slot while both are inside a syscall?

**Check.** They share the mapping and the slot table. They do not share a slot while both syscalls are in flight.

### 3. Lost stop

A new TID stops with `SIGSTOP` before the tracer processes `PTRACE_EVENT_CLONE`. What does the pending-stop map do?

**Check.** Record the stop under that TID. When the clone event arrives, apply the recorded stop so the new thread is initialized and then resumed.

### 4. Non-leader execve

A worker thread successfully calls `execve`. What happens to sibling TIDs and to the scratch mapping?

**Check.** Sibling threads disappear. The mapping is dropped on `PTRACE_EVENT_EXEC` and allocated again at the next stop. A failed `execve` leaves every thread and the old mapping in place.

### 5. SIGINT after setsid

The user types Ctrl-C while the guest is running. Why must the tracer catch `SIGINT` in the Graft process?

**Check.** The guest child called `setsid`, so the terminal signal does not reach that child by process group. D4 A injects the caught signal into the thread-group leader.

### 6. Device run

**Needs an Android phone.** The guest binaries are already in the repository.

```bash
cargo test -p graft --test device_threads -- --ignored --nocapture
```

The test installs the freestanding guests, binds host `/proc`, sets `fake_root: true`, and runs two `PtraceBackend::exec` calls:

1. Start a `CLONE_VM | CLONE_THREAD` thread. Both TIDs `openat` `/etc/hostname`. The leader joins. `gettid` of the worker differs from `getpid`. Then fork, write from the child, and `wait4`. Install a handler and receive an injected `SIGUSR1`. A worker that is not the leader `execve`s `/bin/next`. That image writes `exec` and exits 0.
2. Repeat containment: a worker thread and a child process that open `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs.

**Check.** The test reports `1 passed`. Save the output. The thread check shows two TIDs sharing the guest path. The fork check shows a followed child. The signal check shows the D4 A forwarded set. The exec check shows a non-leader `execve`. The containment check shows a worker or child cannot open a host path.

## Scope

The host examples inspect threads, `fork`, and tests in this repository. They do not start Graft’s tracer. The native backend is a compatibility shim. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2. Pathname Unix sockets are [ptrace-unix-sockets](ptrace-unix-sockets.md).
