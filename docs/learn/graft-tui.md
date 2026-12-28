# Graft terminal screen

## What this feature is

`graft tui` opens a full-screen view in the terminal. You type an image such as `stefanprodan/podinfo`, an optional tag, and optional registry credentials, then press Enter. Graft runs the image in the background of the same process and shows its output in a log. The container stops when you stop it or close the screen. To keep a container running after you close the screen, start it with `graft run -d` and watch it with `graft tui --attach ID`; see [Detached containers](cli-detach.md).

## Where it lives

| Item | Location |
| --- | --- |
| Screen | `crates/cli/src/tui/`: `mod.rs` (terminal loop and worker), `app.rs` (state and keys), `log.rs`, `view.rs` |
| Run sequence | `crates/cli/src/run.rs`: `run_captured`, `Capture`, `Messages` |
| Backend | `crates/backend-proot/src/capture.rs` and `exec_captured` in `lib.rs` |
| Timeouts | `crates/oci-core/src/registry.rs`: `build_agent_with` and `ReadTimeout` |
| Decisions | [docs/decisions/007-graft-tui.md](../decisions/007-graft-tui.md) |
| Tests | `crates/cli/src/tui/tests.rs`, `crates/cli/tests/run.rs`, `crates/backend-proot/tests/signals.rs` |
| Runs on | A Linux host with a fake `proot`. A real container needs an Android phone. |

## Concepts

### Terminals and raw mode

A terminal is a device file. `isatty` tells whether a file descriptor is one, and Rust exposes that as `IsTerminal`. `graft tui` checks stdin and stdout before it starts.

Normally the kernel's line discipline collects a whole line, echoes what you type, and turns Ctrl-C into `SIGINT`. Raw mode turns those behaviors off, so the program receives each key as it is pressed. `crossterm` switches modes with `termios` settings and also enters the alternate screen, a separate display buffer that leaves your shell history intact.

If the program exits without restoring the terminal, the shell is left in a strange state. `Screen` restores it in `Drop`, and a panic hook restores it before a panic message is printed.

### Pipes and file descriptors

Every process starts with three descriptors: 0 for input, 1 for output, and 2 for errors. A pipe is a kernel buffer with a read end and a write end. `Stdio::piped()` creates one and connects the write end to the child.

The buffer is finite, usually 64 KiB on Linux. When it is full, the writer blocks. Graft therefore reads stdout and stderr on two threads at the same time. Reading one stream to the end before starting the other could deadlock if the other stream filled up.

A reader sees end of file once every copy of the write end is closed. If some leftover process still holds one, the reader would wait forever. Graft polls each pipe and gives up a second after `proot` exits.

### Process groups and signals

The kernel groups related processes. A terminal sends Ctrl-C and hangup signals to its foreground process group. `process_group(0)` makes `proot` the leader of a new group, so terminal signals reach only Graft.

`SIGTERM` asks a process to exit and can be handled or ignored. `SIGKILL` cannot be caught. `StopHandle` sends `SIGTERM` first and escalates to `SIGKILL` after 10 seconds or on a second request. `kill(-pgid, SIGKILL)` signals the whole group.

Signal handlers are process-wide. The normal `exec` installs handlers that forward signals to the guest. Captured execution leaves them alone, so `ShutdownSignals` can notice `SIGHUP` when the terminal closes and let the screen clean up. The screen then exits with `128 + signal`, which is 129 for `SIGHUP`.

A signal can be ignored with `SIG_IGN`, and `execve` keeps that setting. Android's zygote, the parent of every app, ignores `SIGHUP`, and Termux starts its shell without resetting it. Programs in Termux therefore usually start with `SIGHUP` ignored. `ShutdownSignals` installs its `SIGHUP` handler anyway, so a closed Termux session still reaches the screen. An ignored `SIGINT` or `SIGTERM` stays ignored.

### Escape sequences

Programs color text and move the cursor by writing bytes that start with the escape character `0x1b`. For example, `ESC [ 31 m` selects red. `sanitize` removes these sequences and other control characters, so guest output stays plain text inside the log.

### Rust: threads, channels, and shared state

The worker thread owns the run. It sends `WorkerEvent` values through a bounded `sync_channel`. The screen drains that channel between key presses. A bounded channel applies backpressure when output arrives faster than the screen draws.

`StopHandle` is an `Arc<AtomicU8>`. Cloning it shares one counter, and `stop` can be called from any thread without a mutex.

`thread::scope` lets the reader threads borrow the output callback. The scope waits for both threads before returning, so the borrow cannot outlive the callback.

### Rust: callbacks and testable state

`Messages` is a `&dyn Fn(&str)`. `graft run` passes a function that writes to stderr, and the screen passes a closure that sends to the channel.

`App::key` changes state and returns an `Action`. It never touches the terminal. Tests press keys on an `App` directly, and `ratatui`'s `TestBackend` renders into memory.

### Timeouts on sockets

`SO_RCVTIMEO` makes a blocked socket read return after a set time. Graft limits each read to 60 seconds. A large download that keeps making progress can take as long as it needs, while a stalled connection fails.

### Shared network

`proot` does not create a network namespace. A server in the guest listens on the phone's own network stack. Unprivileged processes cannot bind ports below 1024, so configure servers to use 1024 or higher. `stefanprodan/podinfo` serves JSON on port 9898.

## Examples you can run on a Linux host

### See a pipe and its descriptors

```bash
sh -c 'ls -l /proc/$$/fd; sleep 0' | cat
```

Descriptor 1 is a pipe.

### Watch raw mode

```bash
stty -a | head -5
stty raw -echo; stty sane
```

### See an inherited ignored signal

```bash
grep SigIgn /proc/self/status
(trap '' HUP; grep SigIgn /proc/self/status)
```

`SigIgn` is a hexadecimal mask of ignored signals. Its lowest bit is `SIGHUP`, so an odd last digit means `SIGHUP` is ignored. On a Termux phone the first line usually already shows that bit.

### Escape sequences

```bash
printf '\033[31mred\033[0m\n' | cat -v
```

`cat -v` shows the escape byte as `^[`.

### Capture a child and stop it

Save this as `capture.rs` in a temporary directory.

```rust
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn main() {
    let mut child = Command::new("sh")
        .args(["-c", "echo started; echo warning >&2; exec sleep 30"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();

    let (tx, rx) = mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out_tx = tx.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            out_tx.send(line.unwrap()).unwrap();
        }
    });
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            tx.send(format!("ERR  {}", line.unwrap())).unwrap();
        }
    });

    let stop = Arc::new(AtomicBool::new(false));
    let handle = stop.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        handle.store(true, Ordering::SeqCst);
    });

    while child.try_wait().unwrap().is_none() {
        while let Ok(line) = rx.try_recv() {
            println!("{line}");
        }
        if stop.load(Ordering::SeqCst) {
            child.kill().unwrap();
        }
        thread::sleep(Duration::from_millis(10));
    }
    for line in rx {
        println!("{line}");
    }
    println!("{}", child.wait().unwrap());
}
```

```bash
rustc capture.rs && ./capture
```

### A socket read timeout

```python
import socket

server = socket.create_server(("127.0.0.1", 0))
client = socket.create_connection(server.getsockname())
client.settimeout(0.5)
try:
    client.recv(1)
except TimeoutError:
    print("read timed out")
```

### Run Graft’s tests

```bash
cargo test -p graft tui
cargo test -p backend-proot --test signals captured
```

## Exercises

### 1. Why two readers?

A child writes 1 MiB to stderr and then closes stdout. What happens if the parent reads all of stdout before reading stderr?

**Check.** The child blocks once the stderr pipe is full, stdout never closes, and both processes wait forever.

### 2. Process groups

Print the process group of the child in `capture.rs` with `ps -o pid,pgid -p <pid>`. Then remove `process_group(0)` and compare.

**Check.** With `process_group(0)` the group ID equals the child's PID. Without it, the child shares the parent's group.

### 3. Graceful then forced

What does Graft send on the first Stop, and when does it use `SIGKILL`?

**Check.** `SIGTERM` to the guest. `SIGKILL` follows after 10 seconds or on a second Stop.

### 4. Hangup

Why does captured execution not install the forwarding signal handlers?

**Check.** Those handlers would replace the screen's `SIGHUP` and `SIGTERM` handlers, and the screen would not know to exit.

### 5. Strip an escape

In `crates/cli/src/tui/log.rs`, follow `"\u{1b}[1;32mok"` through `sanitize`.

**Check.** The result is `ok`. `skip_csi` consumes bytes up to the final `m`.

### 6. Scroll position

The log is scrolled up by 5 rows and a new line arrives that wraps onto 3 rows. What is the new offset, and why?

**Check.** 8. The offset counts wrapped rows hidden below the view, so increasing it keeps the same rows on screen.

### 7. Add a key

Add a `Key::End` that jumps back to the newest output. Write a test that calls `app.key(Key::End)`.

**Check.** Handle it with `self.log.follow()` and assert `app.log.is_following()`.

### 8. Per-read or total timeout

A 500 MiB layer downloads at 1 MiB/s. What would a 60-second total timeout do?

**Check.** It would fail the download. A per-read timeout only fails when no bytes arrive for 60 seconds.

### 9. Credentials

You type a username and password and start `ghcr.io/stefanprodan/podinfo`. Which registry receives them, and does the guest see them?

**Check.** `ghcr.io` or its token service. They stay on `RunContext` and `PullOptions` and are not placed in the guest environment.

### 10. Run a server on a phone

**Needs an Android phone.** `stefanprodan/podinfo` is a public image with a `linux/arm64` build that serves JSON on port 9898.

```bash
cargo build -p graft
termux-wake-lock
./target/debug/graft tui
```

Enter `stefanprodan/podinfo` in the Image field and press Enter. Open `http://127.0.0.1:9898` in the phone's browser, or run `curl http://127.0.0.1:9898` in another Termux session. Return to the screen, press Ctrl-C to stop the container, and choose Quit.

**Check.** The response is podinfo's JSON, the log shows its output, and `ls ~/.local/share/graft/containers` is empty afterwards.

### 11. Ignored hangup

Why does `ShutdownSignals` replace an inherited `SIG_IGN` for `SIGHUP`, and what would happen on Termux if it did not?

**Check.** Termux passes on Android's ignored `SIGHUP`. Without the handler, `SIGHUP` would do nothing, and closing the terminal would end the screen with a terminal error and status 125 instead of 129.
