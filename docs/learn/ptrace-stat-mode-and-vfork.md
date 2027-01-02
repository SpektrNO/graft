# Sidecar file type, vfork, and a later native exec

## What this feature is

Alpine `sh -c 'id -u; cat /etc/os-release'` is two later programs after the shell has started. The phone refuses kernel `execve` of those app-data files with `EACCES`, so the tracer maps each program itself. Three OS facts decide whether that later start can finish:

- `stat` mode is a file type plus permission bits. Ash's `PATH` search calls `newfstatat` and skips a name whose type is not a regular file.
- `vfork` leaves the child sharing the parent address space until the child execs or exits. `PTRACE_EVENT_VFORK_DONE` then stops the parent with `SIGTRAP`.
- A userspace map is not a kernel `execve`. It does not split that shared address space, and it must not make the child the tracer's session leader.

This lesson is the later native start. [Virtual uid 0, sidecar stat, and chown / mknod](ptrace-fake-root.md) is the prerequisite for sidecar `st_mode`. [Threads, clone races, non-leader execve, and signals](ptrace-threads.md) is the prerequisite for `vfork` and the later `EACCES` mapper. [Shebang, guest loader, and /proc/self/exe](ptrace-loader-exec.md) is the prerequisite for mapping a dynamic guest. [CLI backend selection](cli-backend-select.md) is the prerequisite for `graft --backend native run`.

## Where it lives

| Item | Location |
| --- | --- |
| Sidecar mode merge | `crates/backend-ptrace/src/idstat.rs`: `merge_mode`, `patch_stat`, `patch_statx` |
| Vfork-done resume | `crates/backend-ptrace/src/tracer.rs`: `on_stop` |
| Vfork detach and session leader | `crates/backend-ptrace/src/tracer.rs`: `detach_vfork_share`, `keep_session_leader` |
| Debug switch | `graft --debug`, `crates/backend-ptrace/src/debug.rs` |
| Decisions | [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md), [docs/decisions/015-ptrace-threads.md](../decisions/015-ptrace-threads.md), [docs/decisions/018-later-native-exec.md](../decisions/018-later-native-exec.md) |
| Tests | `backend-ptrace` unit tests, `graft` parser tests |
| Runs on | Mode merge, parser, and scripted tracer stops on any host. Real later exec on aarch64 Linux or Android. |

## Concepts

### Why `st_mode` is a type and a permission, not only `755`

Linux stores file type and permission in one `mode_t`. The type lives in `S_IFMT`, mask `0o170000`. A regular file is `S_IFREG`, `0o100000`. An executable regular file with mode `755` is therefore `0o100755`, not `0o755`.

`S_ISREG(mode)` tests those type bits. BusyBox ash uses that test while it searches `PATH`. If `newfstatat("/usr/bin/id")` returns `0o777`, the type bits are zero, ash treats the name as not a regular executable, and it prints `Permission denied` without calling `execve`.

Extract writes the tar permission bits into the sidecar, such as `0o755` or `0o777`, and does not store a file type. Fake root used to copy that sidecar value over all of `st_mode`. The kernel had reported `0o100755`. After the patch the guest saw `0o777`. The fix keeps the kernel type when the sidecar value has no type bits:

```text
kernel  0o100755
sidecar 0o777
result  0o100777
```

A sidecar mode that already includes a type, such as a runtime `mknod` record `0o020666`, still replaces `st_mode`. `statx` stores mode in 16 bits, so the same merge runs on the widened value and writes the low 16 bits back.

In Rust, `mode & 0o170000` isolates the type. `merge_mode` is a pure function over two integers, which is why the host test can check it without ptrace.

### Why `vfork` is not `fork`, and why `VFORK_DONE` is `SIGTRAP`

`fork` copies the address space. The child gets a private copy, and the parent keeps running. `vfork` is `clone` with `CLONE_VM | CLONE_VFORK`. The child borrows the parent address space, and the parent stays suspended until the child calls `execve` or exits. That design exists so a shell can start a program without copying a large address space first. Alpine ash uses it.

`PTRACE_O_TRACEVFORK` reports two events. `PTRACE_EVENT_VFORK` stops the parent when the child is created. `PTRACE_EVENT_VFORK_DONE` stops the parent when the child has exec'd or exited. The wait status for that event is `SIGTRAP`. A tracer that resumes a signal-delivery stop by delivering the signal sends `SIGTRAP` to the shell. The shell dies. The correct resume passes signal 0, which continues the parent and discards the ptrace stop signal.

The kernel reports event 5 for `VFORK_DONE`. Event 0 is an ordinary stop. A log line `event=5` is that parent stop, not a new child.

### Why a refused `execve` leaves the vfork share in place

A successful kernel `execve` throws away the caller's address space and builds a new one. For a vfork child, that is also the moment the parent is released: the child no longer needs the borrowed memory.

The phone returns `EACCES` for `execve` of a file under Termux app storage. The later mapper then runs in the stopped child. `MAP_FIXED` places the loader and the guest at chosen addresses. Those addresses are still the parent's addresses, because the failed `execve` did not split the address space. Mapping `id` into that share overwrites the shell. The child can print `0` and exit. The parent then resumes into memory the child has already replaced.

The repair is to finish a kernel `execve` the phone will allow, before mapping the guest. `/system/bin/linker64` is a host binary the app can execute. The tracer writes that path into the child's scratch slot, rewinds the failed syscall, and runs `execve("/system/bin/linker64")`. The child stops at `PTRACE_EVENT_EXEC` with a private address space. The parent receives `VFORK_DONE` and can continue. Scratch is gone after exec, so the tracer waits for the new program's first syscall, replaces that syscall with `mmap`, and only then maps the guest.

The injected `execve` must not go through the guest path rewrite. The rewrite would turn `/system/bin/linker64` into a rootfs path. The detach wait loop resumes that syscall itself and does not call `on_entry`.

### Why the session leader must stay the shell

`PtraceBackend::exec` returns when the session leader exits, then kills the remaining traced tree. The first guest process is that leader. A later userspace start used to set the leader to whichever TID had just exec'd. After ash vforks, that TID is the child. `id` prints `0` and calls `exit_group`. The tracer treats that exit as the end of the run and kills the shell. `cat` never starts.

A child is its own thread group. The tracer updates the session leader only when the exec'ing thread group is already the session leader. A worker thread of the shell still replaces the leader TID, because that worker's thread group is the shell. A vfork or fork child does not.

`/bin/sh -c '/usr/bin/id -u'` hid both bugs. The shell itself was the exec'ing TID, so the leader stayed the shell, and the process was supposed to exit after `id`.

### Why the diagnostics are behind `--debug`

The investigation printed every syscall entry, clone, and wait event. Those lines found the missing mapper, the `0o777` mode, and the `VFORK_DONE` stop. A normal run does not need them. `--debug` turns on the useful lines: ptrace events, the later `execve` result, the `stat` mode the guest sees, and the vfork detach. Without `--debug`, a successful native run prints only the guest's own output. Fault dumps that already existed stay as they were.

## Examples you can run on a Linux host

### See file type and permission as one mode

```bash
python3 - <<'PY'
import os, stat, tempfile, pathlib
path = pathlib.Path(tempfile.mkdtemp()) / "tool"
path.write_text("x\n")
path.chmod(0o755)
mode = path.stat().st_mode
print(oct(mode), "regular", stat.S_ISREG(mode), "perm", oct(stat.S_IMODE(mode)))
print("permission bits alone look regular:", stat.S_ISREG(0o755))
PY
```

Expected: the real mode includes `0o100000`, `S_ISREG` is true, and `S_ISREG(0o755)` is false. That false result is what ash saw after the sidecar patch dropped the type.

### Merge a sidecar mode in Rust

Save this as `/tmp/merge_mode.rs`:

```rust
fn merge_mode(kernel: u32, sidecar: u32) -> u32 {
    if sidecar & 0o170000 != 0 {
        sidecar
    } else {
        (kernel & 0o170000) | (sidecar & 0o7777)
    }
}

fn main() {
    println!("{:#o}", merge_mode(0o100755, 0o777));
    println!("{:#o}", merge_mode(0o100755, 0o100644));
}
```

```bash
rustc /tmp/merge_mode.rs -o /tmp/merge_mode && /tmp/merge_mode
```

Expected: `0o100777` then `0o100644`. The first line keeps the kernel type. The second line accepts a sidecar mode that already has a type.

### Host tests of the later start

```bash
cargo test -p backend-ptrace --lib --locked patches_uid_gid_mode_and_char_device
cargo test -p backend-ptrace --lib --locked vfork
cargo test -p graft --bin graft backend_flag
```

Expected: sidecar permission bits keep `S_IFREG`, `VFORK_DONE` resumes with signal 0, a vfork child without scratch refuses to map the shared image, a child start keeps the shell leader, and `--debug` parses before `run` and after it.

## Exercises

### 1. Permission bits are not a mode

The kernel reports `st_mode` `0o100755` for `/usr/bin/id`. The sidecar record stores `0o777`. What mode does the guest see after the fix, and what did ash do when it saw `0o777`?

**Check.** The guest sees `0o100777`. With `0o777`, `S_ISREG` is false, so ash printed `Permission denied` and never called `execve`.

### 2. A sidecar mode that already has a type

A runtime device record stores mode `0o020666`. The buffer currently holds a placeholder regular-file mode. Which value wins, and why is that different from the tar permission case?

**Check.** `0o020666` already has type bits, so it replaces `st_mode`. Tar records store permission bits only, so those keep the kernel type.

### 3. Delivering the vfork-done signal

The parent stops with `SIGTRAP` and event 5. The tracer resumes with signal 5. What happens to the shell, and what should the tracer resume with?

**Check.** Signal 5 is `SIGTRAP`. Delivering it kills the shell. Resume with signal 0.

### 4. Mapping while the parent is suspended

A vfork child is stopped after `execve` returns `EACCES`. The tracer maps the musl loader with `MAP_FIXED` and starts `id`. Why can `id` print `0` and `cat` still fail to run?

**Check.** The child still shares the parent address space, so the map overwrites the shell. The child's exit is also treated as the session end if the child became the leader. `cat` is the shell's next command, and the shell is gone.

### 5. Why the linker exec comes first

Why does the tracer exec `/system/bin/linker64` before mapping the guest, and why must that injected `execve` skip the guest path rewrite?

**Check.** A successful kernel exec gives the child a private address space and releases the parent. The guest rewrite would replace `/system/bin/linker64` with a rootfs path, and the phone would refuse that exec too.

### 6. Debug switch

**Needs an Android phone.** From the repository root in Termux:

```bash
cargo build -p graft
./target/debug/graft --backend native run alpine:latest /bin/sh -c 'id -u; cat /etc/os-release'
./target/debug/graft --debug --backend native run alpine:latest /bin/sh -c 'id -u; cat /etc/os-release'
```

**Check.** Both commands print `0` and an os-release line, and the shell runs `cat` after `id`. The first command prints no `graft-ptrace:` lines. The second prints `graft-ptrace:` diagnostics, including the later `execve` result and, for a vfork child, `vfork-detach`.

## Scope

The host examples inspect `st_mode`, run the merge sketch, and run unit tests. They do not start Alpine under the tracer. The native backend is a compatibility shim. It is not a security sandbox.
