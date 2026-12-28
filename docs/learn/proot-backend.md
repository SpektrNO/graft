# proot backend

## What this feature is

Phase 1 does not invent a container runtime from scratch. After Graft has a rootfs and a `RuntimeSpec`, the **proot backend** starts the guest by executing Termux `proot`. `proot` is an existing userspace program that uses `ptrace` to translate paths, so a process can run with a different root directory without the `chroot` syscall and without root.

Graft’s job in Phase 1 is to invoke `proot` correctly: root, working directory, binds, a cleaned environment, signal forwarding, and the child’s exit status. Replacing `proot` with Graft’s own tracer is Phase 2.

On `main`:

- `crates/backend-proot/src/lib.rs` defines `ProotBackend` and `ProotHost` and implements `RuntimeBackend::exec`.
- `src/command.rs` validates the spec, finds `proot`, and builds its arguments and environment.
- `src/guest.rs` finds the guest’s `env` binary inside the rootfs.
- `src/signals.rs` waits for `proot` and forwards signals to the guest.
- `src/sys.rs` holds the unsafe signal calls.
- `crates/cli/tests/device_proot.rs` is an ignored test for a phone. `graft run` calls the backend.

Plan Section 4.4 is the design source. Backlog id: `proot-backend`. Locked choices: [docs/decisions/004-proot-backend.md](../decisions/004-proot-backend.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-proot` |
| Plan | Section 4 Phase 1, especially 4.4; Phase 1 exit criteria |
| Status | Implemented. `graft run` uses this backend. |
| Host tests | Unit tests in `crates/backend-proot/src/`, `tests/backend.rs`, and `tests/signals.rs` |
| Device test | `crates/cli/tests/device_proot.rs` |
| Runs on | **Needs an Android phone** with Termux `proot` for the real backend. The host tests use a fake `proot` script. Graft’s supported host is Termux. |

## Concepts

### What proot changes

A normal process sees the host filesystem. `chroot` would change the root, but `chroot` needs privilege Graft does not have. `proot` lets the guest run as the app user and rewrites path arguments when the guest makes syscalls such as `openat`. The guest asks for `/etc/hostname`; `proot` turns that into a path under the `-r` rootfs, unless a bind says otherwise.

Graft always builds the same argument list:

```text
proot --kill-on-exit --link2symlink [-0] -r <rootfs> -w <cwd> [-b <host>:<guest>]... /usr/bin/env -i -- [KEY=VALUE]... <argv>...
```

| Flag | Role |
| --- | --- |
| `--kill-on-exit` | Stop leftover guest processes when the main command ends, and report that command’s status |
| `--link2symlink` | Imitate hard links with symlinks |
| `-0` | Present uid 0 inside the guest (fake root), only when `fake_root` is true |
| `-r` | Guest root is this host directory |
| `-w` | Guest working directory |
| `-b` | Bind a host path into the guest, once per bind |

`proot` has no `--` terminator. The first argument that does not start with `-` begins the guest command. `meta_db` is ignored because `proot` cannot read the sidecar.

`build_command` returns a `ProotCommand` value with `program`, `args`, and `env` and starts nothing. Tests can compare that value directly.

### Starting a process from Rust

`std::process::Command` describes a child process. `args` adds each argument as a separate string, so no shell splits or expands them. `env_clear` drops the inherited environment, and `envs` adds back only the chosen variables. `spawn` starts the child and returns a `Child` handle. `try_wait` returns `Ok(None)` while the child runs and `Ok(Some(status))` once it has exited.

The kernel side is `execve(path, argv, envp)`. The new program receives exactly those two lists. Anything Graft wants the guest to see must be in them.

### Two environments

`proot` passes its own environment on to the guest and always sets `PWD`. `proot` also needs `PROOT_TMP_DIR` for its temporary files. If Graft gave the guest’s variables to `proot`, the guest would also see `PROOT_TMP_DIR` and `PWD`, and a guest `LD_PRELOAD` would be loaded into `proot`.

So Graft splits them:

- `proot` gets only `PROOT_TMP_DIR`, plus `PROOT_NO_SECCOMP=1` when `GRAFT_PROOT_NO_SECCOMP=1`.
- The guest command starts with the guest’s own `env -i -- KEY=VALUE ... argv`. `-i` clears the environment, `--` ends `env`’s options, and `env` then replaces itself with the guest command through `execve`.

The temp directory is the first existing absolute directory among `$TMPDIR`, `$PREFIX/tmp`, and `/tmp`. Android has no `/tmp`, and Termux normally sets `TMPDIR` to `$PREFIX/tmp`.

A program reads its environment from the `envp` list that `execve` handed it. In Rust, `std::env::vars_os()` walks that list. `/proc/<pid>/environ` is a separate view of the memory where the kernel placed those strings. Graft’s tests ask the started program for its own environment. A shell adds variables such as `PWD` before it starts a child, and a fake `proot` shell has no `LD_PRELOAD` to start helpers with on some Termux builds, so the tests use the test binary itself.

### What termux-exec adds

Termux loads the `termux-exec` library into its processes with `LD_PRELOAD`. That library replaces the C library’s `execve` function. On Android 10 and later, when the app is not allowed to execute files in its own data directory, `termux-exec` starts the program through `/system/bin/linker64` and adds `TERMUX_EXEC__PROC_SELF_EXE` to the new process’s environment. This happens inside the `execve` call, after Graft has built the environment, so `proot` can receive that variable too.

`proot` passes its environment on, and the guest’s `env -i` then discards it. The guest still sees only `RuntimeSpec.env`. The host tests ignore this one injected variable and reject any other extra one.

The fake `proot` in the signal tests has no `LD_PRELOAD` either. When this mode is active, it starts its fake guest through `/system/bin/linker64` itself.

### Finding env inside the rootfs

Alpine’s `/usr/bin/env` is a symlink to `/bin/busybox`. If Graft simply called `fs::metadata(rootfs.join("usr/bin/env"))`, the host kernel would follow that absolute target to the host’s `/bin/busybox`.

`guest.rs` walks the path one component at a time in guest space. It inspects each component with `symlink_metadata`. An absolute symlink target restarts at the guest `/`, and a relative one continues from the link’s directory. `..` stops at `/`. Binds are set up the way `proot` sets them up: the host side is canonicalized, and the guest side is resolved through any symlinks on the way. The longest matching guest prefix wins. After 40 symlinks the candidate counts as absent. The final file must be a regular file with the owner execute bit.

Graft passes the guest path `/usr/bin/env` itself, so BusyBox sees the `env` applet name in `argv[0]`. An image without `/usr/bin/env` or `/bin/env` is rejected.

### Hard links and link2symlink

A hard link is a second directory entry for the same inode. A symlink is a separate file whose contents are a path. Android’s SELinux policy refuses `link()` for app processes, so package managers that create hard links would fail.

With `--link2symlink`, `proot` moves the file to a hidden backing name and turns both names into symlinks that point at it. `proot` then rewrites `stat` results so the guest sees an ordinary hard-linked file. Without `PROOT_L2S_DIR`, the backing files live next to the original.

On the host, `ln /bin/busybox /tmp/bb` leaves a chain like this:

```text
bin/busybox            -> <rootfs>/bin/.l2s.busybox0001
bin/.l2s.busybox0001   -> <rootfs>/bin/.l2s.busybox0001.0002
bin/.l2s.busybox0001.0002   (the file itself; 0002 is the link count)
```

These targets are absolute host paths. `guest.rs` recognizes the `.l2s.` names and maps them back into the guest, so the next run of the same container still finds `env`.

The same rewriting reaches bound host directories. A hard link inside a bind turns the host file into a symlink and leaves `.l2s.*` files beside it. A hard link from the rootfs into a bind leaves a host entry that points into the container copy, and that entry dangles after the container is removed.

### Signals and process groups

A signal is an asynchronous notification from the kernel. Each signal has a disposition: default (`SIG_DFL`), ignored (`SIG_IGN`), or a handler. `execve` resets handlers to default and keeps ignores.

Graft forwards `SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGUSR1`, `SIGUSR2`, and `SIGTERM`. It sends them to the direct child of `proot`, because `proot` ignores most of them. The child is found by reading `/proc/<pid>/stat`, whose format is `pid (comm) state ppid ...`. The `comm` field may contain spaces and parentheses, so parsing starts after the last `)`.

`proot` forks short-lived probe children before it starts the guest. Those probes still run `proot`’s executable, so Graft compares `/proc/<pid>/exe` and only signals a child that has executed another program. When a process’s main thread has exited, that link is gone, so Graft reads it from a remaining thread under `/proc/<pid>/task`.

When you press Ctrl-C, the terminal driver sends `SIGINT` to every process in the foreground process group. Graft, `proot`, and the guest share that group, so the guest already got the signal. `SA_SIGINFO` gives the handler a `siginfo_t`, and `si_code` says where the signal came from:

| `si_code` | Source | Forwarded |
| --- | --- | --- |
| `SI_KERNEL` (128) | The kernel, for example Ctrl-C | No |
| `SI_USER` (0) | `kill` | Yes |
| `SI_TKILL` (-6) | `tgkill` | Yes |

A handler can interrupt any code, including code that holds the allocator’s lock. It must be async-signal-safe. Graft’s handler only sets a bit with `AtomicU32::fetch_or`. The wait loop takes the bits with `swap(0)`, forwards them, and sleeps 10 ms. If the guest child does not exist yet, the bits go back.

Signals that were already ignored stay ignored, so `nohup` keeps working. If Graft itself is killed with `SIGKILL`, `proot` and the guest keep running. Detached containers behave differently: their supervisor handles ignored signals too, and killing it also ends `proot`; see [Detached containers](cli-detach.md). `/proc/<pid>/status` lists caught signals in `SigCgt` and ignored ones in `SigIgn`, as hex bitmasks where bit `n - 1` is signal `n`.

### Unsafe code and the Drop guard

`std` cannot install a signal handler, so `sys.rs` calls `libc::sigaction` and `libc::kill`. Those are C functions whose contracts the compiler cannot check, which is why the calls sit in `unsafe` blocks. Keeping the library’s `unsafe` blocks in one private module means the rest of the library uses safe functions.

`SignalGuard::install` saves each previous `sigaction`. Its `Drop` implementation restores them. Rust runs `Drop` whenever the guard leaves scope, including an early `?` return, so handlers come back on every path. A static `Mutex<()>` allows one `exec` at a time because dispositions are process-wide.

### Wait status

`waitpid` returns an encoded integer. For a normal exit the exit code is in bits 8–15. For a signal death the signal number is in the low 7 bits. Rust decodes it with `ExitStatus::code()` and `ExitStatusExt::signal()`.

Shells report a signal death as `128 + signal`, so `SIGTERM` (15) becomes 143. Graft uses the same convention. Termux `proot` 5.1.107.104 and later already exit with `128 + signal` when the guest dies from a signal. Older builds return the status of the last guest process that exited normally, or 255 if none did. On 5.1.107.98, `sh -c '/bin/true; kill -TERM $$'` returns 0.

### What Phase 1 deliberately does not do

Phase 1 does not reimplement `proot`’s seccomp handling. Android apps run under a seccomp filter. A blocked syscall raises `SIGSYS` (“Bad system call”) instead of running. `proot` already turns many of those traps into `ENOSYS` so libc can fall back. If `apk` dies with `Bad system call`, the plan says the bug is the invocation or the Termux `proot` build, and Phase 1 stops until that is understood.

`proot` also uses seccomp to speed up tracing. `GRAFT_PROOT_NO_SECCOMP=1` passes `PROOT_NO_SECCOMP=1` to turn that acceleration off on a device that needs it. Any value of `PROOT_NO_SECCOMP` disables it, so Graft leaves the variable out by default.

The native backend will have to do that repair itself. That is [syscall cancel and SIGSYS](syscall-cancel-and-sigsys.md).

### ptrace must be allowed

`proot` traces its child. On stock AOSP, an app may `ptrace` its own children. Some OEM builds deny `PTRACE_TRACEME`. If `strace true` fails on the device, both backends fail. Graft does not probe this at startup. `proot` prints its own error and exits 1, and `exec` returns `Ok(1)`.

Graft is not a sandbox. The guest shares Android’s network namespace. Binds can expose host paths on purpose. A determined guest can still interfere with its own process. Do not describe `proot` mode as isolation.

### Supported Termux host

v1 targets F-Droid or GitHub Termux (`targetSdkVersion` 28), which can still execute files in app-private storage. Play Store Termux is out of scope until that host decision is reopened. The plan records why: newer `targetSdk` values block `execve` of app-data files. That is a platform rule, not something Phase 1 works around.

### Exit criteria

Phase 1 is done when, on an unrooted device, Graft can pull `alpine:latest` for `linux/arm64`, run `sh`, `apk add`, resolve a name, complete a TLS fetch, and read back a file from a `-v` bind.

## Example you can run on a Linux host

Run the implementation’s tests from a Graft checkout. They need no `proot`.

```bash
cargo test -p backend-proot
cargo test -p backend-proot --test signals
cargo test -p backend-proot --lib argument_order_with_and_without_fake_root
```

Start a child with a cleared environment and decode how it ended:

```bash
cat > /tmp/graft-proc.rs << 'EOF'
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("child") {
        for (key, value) in std::env::vars_os() {
            println!("{}={}", key.to_string_lossy(), value.to_string_lossy());
        }
        sleep(Duration::from_millis(100));
        std::process::exit(7);
    }

    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("child")
        .env_clear()
        .env("PROOT_TMP_DIR", "/tmp")
        .env("PATH", "/usr/bin:/bin")
        .spawn()
        .unwrap();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        sleep(Duration::from_millis(10));
    };
    println!("code={:?} signal={:?}", status.code(), status.signal());

    let status = Command::new("/bin/sh").args(["-c", "kill -TERM $$"]).status().unwrap();
    println!("code={:?} signal={:?}", status.code(), status.signal());
    println!("graft status={}", 128 + status.signal().unwrap());
}
EOF
rustc -o /tmp/graft-proc /tmp/graft-proc.rs && /tmp/graft-proc
```

Expected: only `PATH` and `PROOT_TMP_DIR` are printed, then `code=Some(7) signal=None`, `code=None signal=Some(15)`, and `graft status=143`.

Separate two environments with `env -i --`:

```bash
PROOT_TMP_DIR=/tmp env -i -- PATH=/usr/bin:/bin -K=-v /usr/bin/env
env -i -- PATH=/usr/bin:/bin no-such-command; echo "status=$?"
```

Expected: only `PATH=/usr/bin:/bin` and `-K=-v`, then `status=127` for the missing command.

A variable that `termux-exec` adds to `proot` is dropped the same way:

```bash
TERMUX_EXEC__PROC_SELF_EXE=/data/proot env -i -- HOME=/root /usr/bin/env
```

Expected: only `HOME=/root`.

Compare a hard link with a symlink:

```bash
rm -rf /tmp/graft-links && mkdir /tmp/graft-links
cd /tmp/graft-links
echo data > original
ln original hard
ln -s original soft
stat -c '%n inode=%i links=%h type=%F' original hard soft
rm original
cat hard
cat soft || echo "soft is dangling"
cd - >/dev/null
```

Expected: `original` and `hard` share an inode with link count 2, and `soft` has its own inode. After `rm original`, `hard` still reads `data` and `soft` is dangling.

Find a child through `/proc` and read its signal masks:

```bash
python3 - << 'PY'
import os, signal, subprocess, time

def children(parent):
    found = []
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            stat = open(f"/proc/{name}/stat").read()
        except OSError:
            continue
        fields = stat[stat.rindex(")") + 1:].split()
        if int(fields[1]) == parent:
            found.append(int(name))
    return found

def mask(pid, field):
    for line in open(f"/proc/{pid}/status"):
        if line.startswith(field + ":"):
            return int(line.split()[1], 16)

script = "trap ':' TERM; sleep 10; exit $?"
fake = subprocess.Popen(["sh", "-c", script])
while not children(fake.pid):
    time.sleep(0.01)
guest = children(fake.pid)[0]
time.sleep(0.1)
term = 1 << (signal.SIGTERM - 1)
print("fake proot catches TERM:", bool(mask(fake.pid, "SigCgt") & term))
print("guest catches TERM:", bool(mask(guest, "SigCgt") & term))
os.kill(guest, signal.SIGTERM)
print("status:", fake.wait())
PY
```

Expected: `True`, `False`, and `status: 143`. The shell’s trap kept it alive, and `execve` gave `sleep` the default disposition.

Follow an absolute symlink inside a rootfs:

```bash
rm -rf /tmp/graft-root && mkdir -p /tmp/graft-root/bin /tmp/graft-root/usr/bin
touch /tmp/graft-root/bin/busybox && chmod +x /tmp/graft-root/bin/busybox
ln -s /bin/busybox /tmp/graft-root/usr/bin/env
readlink -f /tmp/graft-root/usr/bin/env
python3 - << 'PY'
import os
root = "/tmp/graft-root"
current, pending = [], ["usr", "bin", "env"]
while pending:
    part = pending.pop(0)
    if part in ("", "."):
        continue
    if part == "..":
        current = current[:-1]
        continue
    current.append(part)
    host = os.path.join(root, *current)
    if os.path.islink(host):
        target = os.readlink(host)
        current = [] if target.startswith("/") else current[:-1]
        pending = target.split("/") + pending
print(os.path.join(root, *current))
PY
```

Expected: `readlink -f` names a host path such as `/usr/bin/busybox`, while the guest walk finds `/tmp/graft-root/bin/busybox`.

See a `Drop` guard run on an early return:

```bash
cat > /tmp/graft-guard.rs << 'EOF'
struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        println!("restored handlers");
    }
}

fn exec() -> Result<i32, String> {
    let _guard = Guard;
    Err("spawn failed".to_string())?;
    Ok(0)
}

fn main() {
    println!("{:?}", exec());
}
EOF
rustc -o /tmp/graft-guard /tmp/graft-guard.rs && /tmp/graft-guard
```

Expected: `restored handlers` before `Err("spawn failed")`.

## Exercises

### 1. Who translates the path in Phase 1?

The guest opens `/etc/resolv.conf`. Which program rewrites that path while Graft is still in Phase 1?

**Check.** Termux `proot`, started by `backend-proot`. Graft prepared the rootfs and the flags. Phase 1 does not yet rewrite the syscall itself.

### 2. Write the argument list

A spec has rootfs `/s/rootfs`, cwd `/`, `fake_root = false`, one bind `/dev/null` → `/dev/null`, env `HOME=/root`, and argv `["sh", "-c", "exit 3"]`. The image has `/usr/bin/env`. Write the arguments after `proot`.

**Check.** `--kill-on-exit --link2symlink -r /s/rootfs -w / -b /dev/null:/dev/null /usr/bin/env -i -- HOME=/root sh -c "exit 3"`. `-0` is omitted. Compare `argument_order_with_and_without_fake_root` in `src/command.rs`.

### 3. Rejected input

Why does validation reject `argv[0]` of `a=b` or `-`, and a bind host of `/data/x:y`?

**Check.** `env` would treat `a=b` as another assignment and `-` as another `-i`. `-b host:guest` splits on the first `:`, so the bind would be misread.

### 4. Which variables reach proot?

The host has `TMPDIR=/t`, `LD_PRELOAD=libtermux-exec.so`, and `GRAFT_PROOT_NO_SECCOMP=1`. What environment does `proot` get, and what does the guest get?

**Check.** `proot` gets `PROOT_TMP_DIR=/t` and `PROOT_NO_SECCOMP=1`. The guest gets exactly `RuntimeSpec.env`. `GRAFT_PROOT_NO_SECCOMP=yes` would be an error.

### 5. Ctrl-C versus kill

You press Ctrl-C in the terminal. Later another program runs `kill -INT <graft pid>`. Which of the two does Graft forward, and to which process?

**Check.** Only the `kill`. Ctrl-C arrives with `SI_KERNEL` and the whole foreground group already received it. The forwarded signal goes to the direct child of `proot`. See `kernel_signals_are_not_forwarded` and `forwards_each_signal_to_the_guest`.

### 6. Background jobs and signals

```bash
sh -c 'sleep 5 & grep SigIgn /proc/$!/status; kill $!'
```

Decode the mask. Why does `tests/signals.rs` run `sleep` in the foreground?

**Check.** The mask includes `0x6`: bits 1 and 2, so `SIGINT` (2) and `SIGQUIT` (3) are ignored. Other bits may be set if your shell already ignores more signals. A non-interactive shell starts background jobs that way, so forwarding those signals to a background `sleep` would do nothing.

### 7. Decode a wait status

```bash
python3 -c 'import os; s = os.system("kill -KILL $$"); print(s, os.WTERMSIG(s))'
```

What does `exec` return when `proot` dies this way?

**Check.** The raw status is `9` and `WTERMSIG` is `9`. `exec` returns `Ok(137)`, which is `128 + 9`.

### 8. Bad system call

Phase 1 runs `apk` and the process dies with `Bad system call`. According to the plan, what should you investigate first?

**Check.** The `proot` invocation or the Termux `proot` build, including whether this device needs `PROOT_NO_SECCOMP=1`, which Graft sets when `GRAFT_PROOT_NO_SECCOMP=1`. Phase 1 does not start by writing a new seccomp bridge.

### 9. Phone check

**Needs an Android phone.** Run `strace true` in Termux. Record whether it works. If it fails, record that both Graft backends are expected to fail on this device until tracing a child is allowed.

**Check.** Success: `strace` runs `true` and exits 0. Failure: a permission error from ptrace. Either result is a valid observation; write down the Android version and the result. Do not change device security settings as part of this exercise.

### 10. Run the device test

**Needs an Android phone.** From the repository root in Termux:

```bash
pkg install proot
cargo test -p graft --test device_proot -- --ignored --nocapture
```

Read `crates/cli/tests/device_proot.rs` and explain why the test records the guest environment with `awk`.

**Check.** The run reports `1 passed`. The test pulls `alpine:latest` into a private store, prepares a container, and checks that the guest wrote `graft-device-ok`, saw uid `0`, started with exactly the spec’s environment, and that a later run returned `7`. `awk`’s `ENVIRON` holds the environment `awk` received from `execve`. A shell would add variables of its own.

### 11. Observe a child’s environment

You want to know exactly which variables a child process received. Why is `sh -c 'env'` a poor probe, and what does `crates/backend-proot/tests/backend.rs` do instead?

**Check.** The shell adds variables such as `PWD` before starting `env`. The test runs its own binary as the fake `proot` and records the `envp` list that binary received from `execve`. `records_environment_when_proc_environ_is_unavailable` shows that this works even when `/proc/self/environ` cannot be read.

### 12. A variable Graft did not set

On a phone, the fake `proot` receives `PROOT_TMP_DIR` and `TERMUX_EXEC__PROC_SELF_EXE`. Where did the second variable come from, and does the guest see it?

**Check.** `termux-exec`, loaded into Graft through `LD_PRELOAD`, adds it while intercepting `execve`. `proot` keeps it, and the guest’s `env -i` removes it, so the guest does not see it. See `ignores_only_the_termux_exec_variable` in `crates/backend-proot/tests/backend.rs`.

## What comes next

[Graft CLI and runtime backend](graft-cli-and-runtime-backend.md) shows how `graft run` uses this backend. When Phase 1 exit passes on a device, Phase 2 starts. The native tracer has to do the path rewrite, the fake root, and the `SIGSYS` repair that `proot` currently provides. The next lesson is [aarch64 ptrace tracer](aarch64-ptrace-tracer.md).
