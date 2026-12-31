# Signals and threads

## What this feature is

A guest is rarely one single-threaded process that never receives a signal. Shells start pipelines. Package managers spawn children. `make -j` runs threads. Ctrl-C sends `SIGINT`. The tracer has to follow every new thread and process, keep per-thread syscall state, and deliver signals without losing stops.

This lesson covers thread groups, `clone`, the race between a child stop and the clone event, `execve` from a thread that is not the leader, and signal stops. It builds on [aarch64 ptrace tracer](aarch64-ptrace-tracer.md) and [scratch memory](scratch-memory.md).

On `main`, `PtraceBackend::exec` follows every TID. See [Threads, clone races, non-leader execve, and signals](ptrace-threads.md). Unix sockets and `SCM_RIGHTS` are the following milestone, `ptrace-unix-sockets`; fd passing is introduced in [fd and cwd tracking](fd-and-cwd-tracking.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, module `tracer` |
| Plan | Section 5.1; Phase 2 milestone 7; risk “waitpid race on clone/vfork” |
| Status | Concept note. The tracer implementation is in [ptrace-threads](ptrace-threads.md). |
| Host | Threads, `fork`, and signals can be practiced on a normal Linux machine. Graft’s tracer options are exercised on the phone. |

## Concepts

### Process, thread, TID, and TGID

Linux schedules threads. A **thread group** is what userspace usually calls a process. Each thread has a thread id, **TID**. The thread group id, **TGID**, is the TID of the group leader. `getpid` returns the TGID. `gettid` returns the TID.

`/proc/<pid>` for a process and `/proc/<tid>` for a thread both exist. Graft’s procfs reads use the TID that stopped, because that is the thread whose registers and fds the stop refers to. Threads in one group share the fd table and the address space.

### clone, fork, and CLONE_VM

`fork` creates a new process with a copied address space. `clone` is the general syscall. Flags decide what is shared:

- `CLONE_VM` — share the address space. This is how threads are created. Scratch mapping and slot table are shared; each TID still needs its own slot.
- without `CLONE_VM` — new address space, new scratch mapping.
- `CLONE_THREAD` — join the same thread group.
- `CLONE_VFORK` — the parent waits until the child execs or exits. The tracer must not assume the parent is runnable during that window.

With `PTRACE_O_TRACECLONE`, `TRACEFORK`, and `TRACEVFORK`, the kernel reports a ptrace event and stops the new task. The tracer attaches its options to the new TID and records per-TID state.

### The pending-stop race

A new child can receive `SIGSTOP` and stop before the tracer has seen `PTRACE_EVENT_CLONE` or `PTRACE_EVENT_FORK` for that child. If the tracer ignores unknown TIDs, that stop is lost and the child stays stopped forever.

The plan keeps a **pending-stop map** keyed by TID. When a stop arrives for a TID that is not fully set up, remember it. When the clone or fork event arrives, apply the remembered stop. The risk table says to stress this with a threaded Go binary and `make -j`.

`waitpid(-1, ..., __WALL)` is what lets one tracer loop see every traced thread.

### One mutator, many runners

One tracer thread owns register writes, scratch allocation, and the fd side table. Tracee threads may run in parallel. That is safe only if:

- each TID in a syscall owns its scratch slot until its own exit stop
- shared tables are updated only by the tracer thread, at stops
- a TID’s state machine (`Running` versus `InSyscall`) is not advanced by another thread’s stop

### exec from a non-leader thread

`execve` can be called by a thread that is not the group leader. On success, the other threads in the group disappear, the address space is replaced, and the surviving thread becomes the new leader. The tracer drops thread state for the vanished TIDs, drops the old scratch mapping on `PTRACE_EVENT_EXEC`, and keeps the execing TID. A failed exec leaves every thread and the old mapping in place. When the phone refuses that later `execve`, the tracer maps the image itself and leaves sibling threads stopped. `SIGKILL` would kill the surviving thread too, and ending the leader with `exit` can hang the wait for that leader thread.

### Signals under ptrace

When a tracee is about to receive a signal, the tracer sees a signal-delivery stop. The tracer can suppress the signal, inject it, or resume and let the tracee handle it. Graft’s Phase 1 backend forwards signals so the guest sees Ctrl-C. The native backend must do the same for ordinary signals.

Special cases already covered elsewhere:

- `SIGSYS` from seccomp is repaired and not delivered. A `SIGSYS` caused by a `-1` cancel is swallowed too. See [syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md).
- A syscall interrupted by a signal may exit with a restart code. Leave registers alone so `SA_RESTART` works.
- aarch64 has no red zone, so a signal frame must not be allowed to overwrite scratch bytes. That is why scratch is not stored below `sp`.

`PTRACE_O_EXITKILL` means tracees die if the tracer exits. Without it, a crashed tracer could leave guest processes running untranslated.

`exit` ends one thread. `exit_group` ends the whole group. The plan lets both pass through without path translation. The tracer still has to notice the resulting death stops and drop per-TID state.

## Example you can run on a Linux host

### Threads share an address space and an fd table

```bash
python3 - << 'PY'
import os, threading, time

fd = os.open("/tmp/graft-thread-fd.txt", os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o644)
seen = {}

def worker(name):
    # Same fd number is valid in this thread because the table is shared.
    os.write(fd, f"{name}\n".encode())
    seen[name] = threading.get_native_id()

threads = [threading.Thread(target=worker, args=(f"t{i}",)) for i in range(3)]
for t in threads: t.start()
for t in threads: t.join()
os.close(fd)
print("native thread ids", seen)
print("leader pid", os.getpid())
print(open("/tmp/graft-thread-fd.txt").read())
PY
```

Expected: three different native thread ids, one process pid, and three lines in the file. A tracer that kept fd state only for the first TID would still be wrong if it ignored the shared table; procfs on any TID in the group shows the same opens.

### fork creates a new process

```bash
python3 - << 'PY'
import os
pid = os.fork()
if pid == 0:
    print("child", os.getpid(), "parent", os.getppid())
    os._exit(0)
else:
    waited, status = os.waitpid(pid, 0)
    print("parent reaped", waited, "status", status)
PY
```

Expected: the child prints its own pid, the parent reaps that pid. A new process does not share the parent’s address space after `fork`, so Graft allocates a new scratch mapping for it.

### Signals and a handler

```bash
python3 - << 'PY'
import os, signal, time

got = []

def handler(sig, frame):
    got.append(sig)

signal.signal(signal.SIGUSR1, handler)
os.kill(os.getpid(), signal.SIGUSR1)
time.sleep(0.05)
print("handled", got, "SIGUSR1", int(signal.SIGUSR1))
PY
```

Expected: `handled` contains `SIGUSR1`. Under ptrace, this delivery would first stop in the tracer. Resuming without suppressing the signal lets this handler run.

### Optional: watch clone with strace on your own command

```bash
strace -f -e trace=clone,clone3,execve,wait4 python3 -c 'import threading; t=threading.Thread(target=lambda: None); t.start(); t.join()' 2>&1 | tail -n 20
```

You should see `clone` (or `clone3`) creating a thread, and `wait4` or a futex wait in the parent. Graft’s tracer will see the same events as ptrace stops, for the guest only.

## Exercises

### 1. TID versus pid

A process has three threads. `getpid` in each thread returns 4400. One thread’s `gettid` returns 4407. What are the TGID and that thread’s TID?

**Check.** TGID 4400. TID 4407. The leader’s TID equals the TGID.

### 2. Shared scratch

Thread 4407 and thread 4400 both run in one process with `CLONE_VM`. Do they share the scratch mapping? Do they share a scratch slot while both are inside a syscall?

**Check.** They share the mapping and the slot table. They do not share a slot while both syscalls are in flight. Each TID keeps its slot until its own exit stop.

### 3. Lost stop

A new TID stops with `SIGSTOP` before the tracer processes `PTRACE_EVENT_CLONE`. What does the pending-stop map do?

**Check.** Record the stop under that TID. When the clone event arrives, apply the recorded stop so the new thread is initialized and then resumed. Dropping the early stop leaves the thread stuck.

### 4. exec kills sibling threads

A non-leader thread successfully calls `execve`. What happens to the other TIDs in the group, and to the scratch mapping?

**Check.** The other threads disappear. The scratch mapping is dropped on `PTRACE_EVENT_EXEC` and allocated again at the next stop. Per-TID state for vanished threads is removed. The execing thread continues as the new leader.

### 5. SIGINT

The user types Ctrl-C while the guest is running. What should the tracer do with `SIGINT`?

**Check.** Forward it so the guest observes `SIGINT`, matching Phase 1 signal forwarding. This is an ordinary signal, not `SIGSYS`. Do not leave the guest stopped without delivering or explicitly suppressing the signal.

### 6. Read the backlog gate

Which backlog feature covers threads, clone races, exec from a non-leader thread, and signals? What must already work before that feature, according to the Phase 2 order?

**Check.** `ptrace-threads`. Before it: device probe, static path slice, `SIGSYS` repair, loader exec, VFS/dirfd, and fake root. Threads are milestone 7 because the earlier slices can be proven with one thread.

## Phone note

Host exercises show threads and signals. **Needs an Android phone** to run the ignored `device_threads` test. That run records whether `TRACECLONE` and child stops behave on that kernel.
