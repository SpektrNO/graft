# Static path slice

## What this feature is

A Linux program opens files by path. Inside a Graft container those paths are **guest** paths: `/etc/hostname` means the file in the image, not the phone's `/etc/hostname`. The native backend has to turn each guest path into a **host** path under the rootfs before the kernel runs the syscall.

This slice is the first time `PtraceBackend::exec` does that. It runs one statically linked aarch64 guest, rewrites `openat`, `newfstatat`, and `chdir`, and keeps a missing guest path from opening the host file of the same name. The ignored device test still calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[Scratch memory](scratch-memory.md) explains why the rewritten string must live in the tracee. [Virtual filesystem and path resolution](virtual-filesystem-and-path-resolution.md) explains guest versus host paths. This lesson shows how Graft's slice is built.

## Where it lives

| Item | Location |
| --- | --- |
| Resolver | `crates/oci-core/src/runtime_path.rs`: `RuntimePath`, `Follow` |
| ELF check | `crates/backend-ptrace/src/elf.rs` |
| Scratch slot | `crates/backend-ptrace/src/scratch.rs` |
| Syscall rules | `crates/backend-ptrace/src/syscalls.rs` |
| Tracer loop | `crates/backend-ptrace/src/tracer.rs` |
| Guest spawn | `crates/backend-ptrace/src/sys/child.rs`: `spawn_guest` |
| Decisions | [docs/decisions/010-ptrace-path-slice.md](../decisions/010-ptrace-path-slice.md) |
| Tests | `oci-core` runtime-path tests, `backend-ptrace` unit tests, `crates/cli/tests/device_path_slice.rs` |
| Runs on | Resolver tests on any host. Real `exec` on aarch64 Linux or Android. |

## Concepts

### Guest paths and host paths

The guest believes its root is `/`. On the host the same file lives at `<rootfs>/etc/hostname`. If the tracer passed `/etc/hostname` through unchanged, the kernel would open the host's file. Phase 2 requires the opposite: a guest path that does not exist in the rootfs must not open `/system/bin/sh` on the phone.

`RuntimePath::resolve` walks the guest path, then joins the canonical guest path onto the rootfs or a bind.

### Canonicalization and symlinks

A path can contain `.` and `..` and can pass through symlinks. The resolver applies those in guest space. `..` at `/` stays at `/`. An absolute symlink target restarts at guest `/`, so `/etc/hostname.link -> /etc/hostname` opens the rootfs file, not the host's `/etc/hostname`. More than 40 follows returns `ELOOP`.

`openat` without `O_NOFOLLOW` and `newfstatat` without `AT_SYMLINK_NOFOLLOW` follow the last symlink. With those flags, the last symlink is left unfollowed.

aarch64 `int` arguments are defined only in the low 32 bits. `AT_FDCWD` is `-100`, which can arrive as `0xffffff9c` rather than a sign-extended 64-bit value. The tracer sign-extends that register before comparing it with `AT_FDCWD`.

Binds match by longest guest prefix. `/dev/null` wins over a shorter `/dev` bind.

### Why the rewritten path lives in the tracee

A path argument is a pointer. The kernel copies the string from the tracee's memory. The tracer cannot point the syscall at a buffer in Graft's own address space. Graft writes the host path into a scratch slot in the guest and points the path register at that slot. The guest's original bytes stay unchanged.

aarch64 has no red zone, so the slot is not placed below `sp`.

### Remote `mmap` injection

After `PTRACE_EVENT_EXEC`, the new address space has no scratch mapping yet. On the first guest syscall stop the tracer:

1. Saves registers and `syscallno`.
2. Rewrites the call into `mmap` of 8192 anonymous bytes.
3. Reads the returned address at the mmap exit stop.
4. Restores the saved registers, rewinds `pc` by 4 so the original `svc` runs again, and restores `syscallno`.

The child's own `chdir` and `execve` happen before that event and use host paths the tracer already resolved. Those calls are not rewritten as guest paths.

### When `execve` returns `EACCES`

`execve` needs both the execute bit and permission from the mount and from SELinux. A Termux phone can answer `EACCES` for a file whose mode is `755` under `$HOME` or `$PREFIX`. Those directories are both app data. The child then maps the static ELF itself: `PT_LOAD` segments, `R_AARCH64_RELATIVE` relocations, and a fresh stack with `argc` and `argv`. It sends itself `SIGSTOP` before jumping to the entry point. That stop is how the tracer learns the guest has started, because a userspace start does not raise `PTRACE_EVENT_EXEC`. The first guest syscall still allocates the scratch slot.

### Reading a path from another process

At a rewritten syscall the tracer reads up to 4096 bytes from the path pointer, stopping at NUL. No NUL in 4096 bytes is `ENAMETOOLONG`. A fault is `EFAULT`. An empty path is `ENOENT`.

### Cancelling calls this slice does not handle

`openat2` is cancelled with `-ENOSYS`. A relative path whose dirfd is not `AT_FDCWD` is resolved by [Dirfds, guest cwd, and hard links](ptrace-vfs.md). Cancel writes `-1` through `NT_ARM_SYSTEM_CALL` and the intended `x0`. On the recorded phone a `-1` cancel raises `SIGSYS`; the tracer swallows that signal and writes `x0` again. A guest `SIGSYS` from a trapped syscall is repaired by [Android SIGSYS repair](ptrace-sigsys.md).

### Static ELF

A dynamic binary names a `PT_INTERP` loader. The kernel would open that loader in the host namespace. This slice started with a static aarch64 ELF. Shebang and `PT_INTERP` rewrite are [ptrace-loader-exec](ptrace-loader-exec.md).

## Examples

Resolve a guest path on the host, without ptrace:

```bash
python3 - << 'PY'
import os, tempfile, pathlib
root = pathlib.Path(tempfile.mkdtemp())
(root / "etc").mkdir()
(root / "etc" / "hostname").write_text("guest\n")
(root / "etc" / "hostname.link").symlink_to("/etc/hostname")
print("host path for /etc/hostname:", root / "etc" / "hostname")
print("symlink target is a guest path:", os.readlink(root / "etc" / "hostname.link"))
print("missing /system/bin/sh maps to:", root / "system" / "bin" / "sh")
PY
```

Expected: the printed host path is under the temporary root, the symlink target is `/etc/hostname`, and the missing shell path is also under that root, not `/system/bin/sh`.

See that a static binary has no interpreter:

```bash
printf 'int main(void){return 0;}\n' > /tmp/graft-static.c
cc -static -o /tmp/graft-static /tmp/graft-static.c
readelf -l /tmp/graft-static | grep INTERP || echo 'no PT_INTERP'
```

Expected: `no PT_INTERP` when the host compiler can produce a static binary.

## Exercises

### 1. Follow a guest symlink

Create a rootfs with `/etc/hostname` and `/etc/hostname.link -> /etc/hostname`. In guest space, what host file should `openat("/etc/hostname.link")` reach?

**Check.** `<rootfs>/etc/hostname`, not the host `/etc/hostname`.

### 2. Containment

The guest opens `/system/bin/sh` and that path is absent from the rootfs. Which host path should the kernel see?

**Check.** `<rootfs>/system/bin/sh`. The open then fails with `ENOENT` unless that file exists in the image.

### 3. Scratch instead of the stack

Why must the rewritten path stay valid until the kernel copies it, and why is memory below `sp` a poor place for it?

**Check.** The kernel reads the string during the syscall. aarch64 has no red zone, so a signal frame can overwrite bytes below `sp`.

### 4. Replay after `mmap`

After injecting `mmap`, why does the tracer rewind `pc` by 4?

**Check.** At the entry stop, `pc` is already past the `svc`. Restoring that `pc` would skip the original syscall. Rewinding 4 bytes re-executes the `svc`.

### 5. Device run

**Needs an Android phone.** The guest binary is already in the repository.

```bash
cargo test -p graft --test device_path_slice -- --ignored --nocapture
```

**Check.** The test installs the freestanding guest, runs `PtraceBackend::exec`, and expects exit status 0. The guest opens `/etc/hostname`, `chdir`s to `/etc`, opens `hostname` relative to the new cwd, and must not open `/system/bin/sh` from the host. A start failure prints the `execve` errno.

### 6. `EACCES` with mode `755`

The phone reports `errno 13` for a guest whose mode is `755`. Why is that not explained by a missing execute bit, and why is `$PREFIX` not a different execute domain from `$HOME`?

**Check.** `EACCES` is errno 13. Mode `755` already includes execute. On Termux, `$HOME` and `$PREFIX` are both app-data directories. The child can start the static image by mapping it when `execve` is denied.
