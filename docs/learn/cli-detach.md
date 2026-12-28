# Detached containers

## What this feature is

`graft run -d` starts a container in the background, prints a short id, and gives you the shell back. A separate Graft process, the supervisor, stays with that container. Later you can list it with `graft ps`, read its output with `graft logs`, watch it with `graft tui --attach`, stop it with `graft stop`, and delete its record with `graft rm`.

## Where it lives

| Item | Location |
| --- | --- |
| Commands | `crates/cli/src/detach/mod.rs`: `ps`, `logs`, `stop`, `rm`, `request_stop` |
| Launcher and supervisor | `crates/cli/src/detach/supervisor.rs` |
| Records and cleanup | `crates/cli/src/detach/record.rs` |
| Log rotation and tailing | `crates/cli/src/detach/log.rs`: `LogWriter`, `LogTail` |
| Viewer | `crates/cli/src/tui/attach.rs` |
| System calls | `crates/cli/src/sys.rs` |
| Backend | `crates/backend-proot/src/lib.rs` (`exec_detached`), `capture.rs` (`SupervisorSignals`), `sys.rs` (`kill_with_parent`) |
| Decisions | [docs/decisions/008-cli-detach.md](../decisions/008-cli-detach.md) |
| Tests | `crates/cli/tests/detach.rs`, `crates/cli/tests/device_detach.rs`, `crates/backend-proot/tests/signals.rs` |
| Runs on | A Linux host with a fake `proot`. A real container needs an Android phone. |

## Concepts

### Sessions and process groups

A process group is a set of processes the kernel can signal together. A session is a set of process groups that share one controlling terminal. Your shell starts a session for its terminal, and each job you run is a group in it.

When the terminal closes, the kernel sends `SIGHUP` to the session leader, and the shell usually passes it on to its jobs. A program started with `&` is still in that session.

`setsid()` creates a new session whose leader is the caller. The new session has no controlling terminal, so closing the old one does not reach it. A process that already leads a process group cannot call `setsid()`, which is why the launcher does not use `process_group(0)` on the supervisor.

### Re-executing a program

A classic Unix daemon forks and keeps running in the child. In a multithreaded Rust program that is unsafe: the child has only the calling thread, and a lock held by another thread stays locked forever. Graft instead starts its own binary again with `Command` and a private `__supervise` argument.

`std::env::current_exe()` reads `/proc/self/exe`. Play Store Termux starts programs through Android's system linker, so that link can name the linker. `termux-exec` records the real program in `TERMUX_EXEC__PROC_SELF_EXE`, and Graft prefers that path when it is set.

The launcher creates a `UnixStream::pair()` and hands one end to the supervisor as stdin. The supervisor writes one JSON line when `proot` has started or when setup failed. If the socket closes with no line, the supervisor died during startup.

### File descriptors and redirection

`std::io::pipe()` returns a reader and a writer. Graft clones the writer and gives one copy to `proot`'s stdout and the other to its stderr. Both streams then land in one kernel buffer in the order they were written.

A pipe reports end of file only when every copy of its write end is closed. `Command` keeps its own copies after `spawn`, so Graft drops the `Command` right away. The same rule explains why the supervisor points its stdin, stdout, and stderr at `/dev/null`: if it kept the launcher's stdout, `id=$(graft run -d ...)` would wait forever.

Rust opens files with `O_CLOEXEC`, so `proot` does not inherit the lock file. That matters because a `flock` lasts until the last descriptor for that open file is closed.

### Log rotation

A long-running server can fill storage with output. The supervisor copies output into `log.0` and counts the bytes. At 10 MiB it creates `log.1` holding the newest 5 MiB, points the `log` symlink at it with an atomic `rename`, and unlinks `log.0`.

Unlinking removes a name. The data stays until the last open descriptor is closed, so a reader that still holds `log.0` can finish it. `LogWriter` guards appends and rotation with one `Mutex`.

### Liveness

Process ids are reused. A number stored in a file may later belong to an unrelated process.

`flock` attaches a lock to an open file. The kernel releases it when the process exits, even after `SIGKILL`. The supervisor holds an exclusive lock on `lock`, and other commands try a non-blocking shared lock. If that fails, the supervisor is alive. Shared probes do not block each other.

Before sending a signal, Graft also compares the start time in field 22 of `/proc/<pid>/stat`. The command name in field 2 can contain spaces and parentheses, so parsing starts after the last `)`.

### Stopping a process tree

`graft stop` sends `SIGTERM` to the supervisor. `SupervisorSignals` counts it in an `AtomicU32`, which is safe to touch from a signal handler. The wait loop turns the first count into `SIGTERM` for the guest and kills `proot`'s process group after 10 seconds or on a second count.

`execve` resets caught signals to their default action but keeps ignored ones. `SupervisorSignals` therefore installs handlers even where the launcher inherited `SIG_IGN`, for example under `nohup`. The guest starts with normal dispositions.

`prctl(PR_SET_PDEATHSIG, SIGKILL)` asks the kernel to kill a process when the thread that created it dies. Graft sets it in a `pre_exec` closure, which runs between `fork` and `exec` and may call only async-signal-safe functions. The closure then checks `getppid()`, in case the parent died before `prctl` ran. The supervisor spawns and waits on the same thread, because the signal is tied to that thread.

### Tailing a file

`LogTail` keeps an open descriptor, the generation number, and an offset. Each poll reads what is new. At the end of the file it checks the `log` symlink. If the next generation is current, it finishes the old file and continues at 5 MiB in the new one, skipping the bytes copied during rotation. If two or more rotations happened, some output is gone and the reader reports a gap.

### Android background limits

Doze and battery optimization suspend apps while the screen is off. `termux-wake-lock` asks Android to keep the CPU available, and exempting Termux from battery optimization reduces throttling. Android 12 and later can also kill an app's child processes when there are too many of them, often around 32. Each detached container uses at least a supervisor, `proot`, and the guest. A frozen process still holds its lock, so `graft ps` shows it as running.

## Examples you can run on a Linux host

### Start a new session

```bash
setsid sh -c 'ps -o pid,pgid,sid,tty -p $$'
ps -o pid,pgid,sid,tty -p $$
```

Under `setsid`, the process id, group, and session are equal and there is no terminal.

### One pipe for both streams

Save this as `shared.rs` in a temporary directory.

```rust
use std::io::{self, Read};
use std::process::Command;

fn main() {
    let (mut reader, writer) = io::pipe().unwrap();
    let mut command = Command::new("sh");
    command
        .args(["-c", "echo one; echo two >&2; echo three"])
        .stdout(writer.try_clone().unwrap())
        .stderr(writer);
    let mut child = command.spawn().unwrap();
    drop(command);

    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    print!("{text}");
    child.wait().unwrap();
}
```

```bash
rustc shared.rs && ./shared
```

`io::pipe` needs Rust 1.87 or later.

### A lock that dies with its process

```python
import fcntl, os, subprocess, sys, tempfile, time

path = tempfile.mktemp()
holder = subprocess.Popen([sys.executable, "-c", f"""
import fcntl, time
f = open({path!r}, "w")
fcntl.flock(f, fcntl.LOCK_EX)
print("held", flush=True)
time.sleep(30)
"""], stdout=subprocess.PIPE)
holder.stdout.readline()

probe = open(path)
try:
    fcntl.flock(probe, fcntl.LOCK_SH | fcntl.LOCK_NB)
except BlockingIOError:
    print("alive")
holder.kill()
holder.wait()
fcntl.flock(probe, fcntl.LOCK_SH | fcntl.LOCK_NB)
print("gone")
os.unlink(path)
```

### Read a start time

```bash
python3 -c 'import os; s=open(f"/proc/{os.getpid()}/stat").read(); print(s[s.rindex(")")+2:].split()[19])'
```

### Tail a file across a rotation

```python
import os, tempfile

d = tempfile.mkdtemp()
old = os.path.join(d, "log.0")
with open(old, "wb") as f:
    f.write(b"0123456789")
reader = open(old, "rb")
seen = reader.read(3)

new = os.path.join(d, "log.1")
with open(new, "wb") as f:
    f.write(b"56789" + b"abc")
os.unlink(old)

seen += reader.read()
reader = open(new, "rb")
reader.seek(5)
seen += reader.read()
print(seen)
```

### Parent-death signal

```python
import ctypes, os, signal, time

parent = os.getpid()
child = os.fork()
if child == 0:
    ctypes.CDLL(None).prctl(1, signal.SIGKILL)  # PR_SET_PDEATHSIG
    if os.getppid() != parent:
        os._exit(1)
    time.sleep(30)
    os._exit(0)
print(child, flush=True)
time.sleep(1)
```

After the script exits, `ps -p <child>` no longer finds the child.

### Run Graft’s tests

```bash
cargo test -p graft detach
cargo test -p graft --test detach
cargo test -p backend-proot --test signals detached
```

## Exercises

### 1. Background or detached

Why does `sleep 100 &` usually end when you close the terminal, while a process started through `setsid` does not?

**Check.** The background job stays in the shell's session and receives `SIGHUP`. `setsid` puts the process in a new session without that terminal.

### 2. The forgotten write end

Remove `drop(command)` from `shared.rs` and run it. What happens?

**Check.** `read_to_string` never returns, because `command` still holds the write ends.

### 3. Rotation arithmetic

A log with a 10 MiB cap receives 23 MiB. Which generation is current and how large is it?

**Check.** `log.0` fills at 10 MiB, `log.1` at 15, `log.2` at 20. `log.3` starts with 5 MiB and holds 8 MiB after the last 3 MiB.

### 4. Falling behind

A reader holds `log.4` and finds that `log` points to `log.6`. What does `LogTail` do?

**Check.** It finishes `log.4`, reports a gap, and continues at offset 0 of `log.6`.

### 5. Reused process id

A record says supervisor 4242 started at tick 1000. `/proc/4242/stat` now shows tick 9000. What should `graft stop` do?

**Check.** Refuse to signal it. That is a different process.

### 6. Ignored signals

Why does `SupervisorSignals` use an empty handler for `SIGUSR1` instead of `SIG_IGN`?

**Check.** `SIG_IGN` would survive `execve` into `proot` and the guest. A handler is reset to the default.

### 7. Parent-death signal and threads

What would go wrong if the supervisor spawned `proot` on a short-lived worker thread?

**Check.** `PR_SET_PDEATHSIG` fires when the spawning thread exits, so `proot` would be killed as soon as that worker ended.

### 8. Stale records

You kill a supervisor with `SIGKILL`. What does the next `graft ps` find and do?

**Check.** The lock is free and `status` is `running`. It removes the leftover container directory and the record and prints a warning.

### 9. Change the cap

In `crates/cli/src/detach/log.rs`, add a test that writes 100 bytes one at a time into a writer capped at 8 and checks that `LogTail` returns all of them.

**Check.** Poll the tail after each byte and compare the collected bytes with the input.

### 10. A detached server on a phone

**Needs an Android phone.**

```bash
cargo build -p graft
termux-wake-lock
id=$(./target/debug/graft run -d stefanprodan/podinfo:latest)
./target/debug/graft ps
curl http://127.0.0.1:9898
```

Turn the screen off for a while, then turn it back on and run:

```bash
./target/debug/graft ps
curl http://127.0.0.1:9898
./target/debug/graft logs "$id"
./target/debug/graft stop "$id"
./target/debug/graft ps -a
./target/debug/graft rm "$id"
termux-wake-unlock
```

**Check.** The server still answers after the screen was off, `graft ps -a` shows `exited(...)`, and `ls ~/.local/share/graft/containers` is empty.
