# fd and cwd tracking

## What this feature is

Not every path is absolute. `openat(dirfd, "hostname")` means “open `hostname` relative to this directory fd.” `open("hostname")` means “relative to the current working directory.” `getcwd` must return the **guest** cwd, not the host path of the rootfs.

Graft therefore tracks two things:

- what directory a directory fd refers to
- the guest’s current working directory

The plan’s source of truth for “which host path does this fd name?” is procfs: `/proc/<tid>/fd/<n>` and `/proc/<tid>/cwd`. The in-memory table stores only what procfs cannot tell you.

`crates/backend-ptrace/src/procfs.rs` has `cwd` and `fd_path`. The tracer reverse-maps those host paths for dirfd opens. Plan Decision 4 is the spec. Backlog id: `ptrace-vfs`. See [Dirfds, guest cwd, and hard links](ptrace-vfs.md). The earlier slice `ptrace-path-slice` translates `AT_FDCWD` relative paths against a tracked cwd and updates that cwd on successful `chdir`. See [Static path slice](ptrace-path-slice.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace`, module `procfs`; path policy still in `oci-core` `vfs_policy` |
| Plan | Decision 4, Virtual `fd_table`; Section 5.2 |
| Status | The tracer reverse-maps `/proc/<tid>/fd`, returns guest `getcwd`, and keeps directory fds coherent across `dup3` and `close_range`. After `SCM_RIGHTS`, a received directory fd still reverse-maps from procfs. `readlinkat` of `/proc/self/exe` still returns the remembered guest ELF path. |
| Device | Reading a child’s `/proc` is part of the phone probe. The same procfs files exist on a normal Linux host for processes you own. |

## Concepts

### File descriptors

A file descriptor is a small integer index into the process’s open-file table. `0`, `1`, and `2` are stdin, stdout, and stderr at start. `open` returns the lowest free index. `dup` and `dup3` make another index refer to the same open file. `close` frees an index. `O_CLOEXEC` means “close this fd if the process execs.”

`AT_FDCWD` is a special dirfd value meaning “use the current working directory,” not fd `-100` as a real open file. On Linux, `AT_FDCWD` is `-100`.

### Why procfs is the default source of truth

A table updated only when the tracer sees `open` misses fds that appear without an `open` in that process:

- `SCM_RIGHTS` passes an fd to another process over a Unix socket. The receiver gets a new fd and never called `open`.
- `pidfd_getfd` can do the same. The plan stubs `pidfd_getfd` with `ENOSYS` in v2, and still treats procfs as authoritative.

Other calls are easy to mirror incorrectly: `dup`, `dup3`, `fcntl(F_DUPFD*)`, `O_CLOEXEC`, and `close_range`, which closes a whole span in one syscall. The kernel already tracks the fd table. `readlink /proc/<tid>/fd/N` asks the kernel what host path that fd names.

### What procfs does not give

`readlink` on `/proc/<tid>/fd/N` returns the **host** path. Graft must reverse-map that host path through the bind table, longest prefix first, to recover a guest directory. That guest directory is the base for a relative `openat`.

Also missing from procfs:

- the guest cwd. The tracer updates guest cwd after a successful `chdir` or `fchdir`.
- the guest `/proc/self/exe` after a loader rewrite. See [execve and dynamic loaders](execve-and-dynamic-loaders.md).
- `O_CLOEXEC`. The virtual side table remembers it. On `execve`, drop `CLOEXEC` fds from that side table; procfs will already have dropped them from the kernel table.

Special cases:

- `O_PATH` fds still appear in `/proc/<tid>/fd`, so dirfd resolution can use them. Do not open through an `O_PATH` fd yourself without the `AT_EMPTY_PATH` rules.
- A deleted file shows as `... (deleted)`. Treat that fd as unusable for new relative opens and return `ENOENT`.
- Pipes, sockets, and `anon_inode:` have no path. Relative `openat` on those fds fails with `ENOTDIR`, matching the kernel.

### Resolver input for openat(dirfd, path)

- `path` is absolute → ignore dirfd, resolve from guest `/`.
- `dirfd == AT_FDCWD` → start at the guest cwd.
- otherwise readlink `/proc/<tid>/fd/<dirfd>`, reverse-map to a guest directory, then resolve `path` against that directory.

`chdir` and `fchdir` update the guest cwd only when the syscall succeeds. `getcwd` returns the guest cwd string, not the host rootfs path.

### Android proc visibility

Android mounts `/proc` with `hidepid=2`. Processes of the same UID remain visible. The tracer is the parent, so reading the child’s `cwd` and `fd` directory is the expected case. If an OEM policy denies that read, the plan’s fallback is the virtual table, and the `SCM_RIGHTS` selftest fails rather than guessing.

### Selftest cases the plan names

`dup3` then a relative open; `O_CLOEXEC` across exec; `SCM_RIGHTS` then a relative open; `close_range`; `openat` with `O_PATH | O_DIRECTORY`.

## Example you can run on a Linux host

```bash
python3 - << 'PY'
import os, tempfile

root = tempfile.mkdtemp(prefix="graft-fd-")
os.mkdir(os.path.join(root, "etc"))
open(os.path.join(root, "etc", "hostname"), "w").write("guest\n")

# Directory fd, then a relative open. This is what openat does.
dirfd = os.open(os.path.join(root, "etc"), os.O_RDONLY | os.O_DIRECTORY)
fd = os.open("hostname", os.O_RDONLY, dir_fd=dirfd)
print("read", os.read(fd, 20))
print("fd link", os.readlink(f"/proc/self/fd/{fd}"))
print("dirfd link", os.readlink(f"/proc/self/fd/{dirfd}"))
print("cwd", os.getcwd())
print("proc cwd", os.readlink("/proc/self/cwd"))

os.close(fd)
os.close(dirfd)

# A pipe has no filesystem path. Relative opens against it are ENOTDIR.
r, w = os.pipe()
try:
    os.open("hostname", os.O_RDONLY, dir_fd=r)
except OSError as e:
    print("pipe relative open", e.errno, e.strerror)
print("pipe link", os.readlink(f"/proc/self/fd/{r}"))
os.close(r); os.close(w)

# Deleted file.
path = os.path.join(root, "gone")
open(path, "w").write("x")
g = os.open(path, os.O_RDONLY)
os.unlink(path)
print("deleted link", os.readlink(f"/proc/self/fd/{g}"))
os.close(g)
PY
```

Expected:

- The relative open reads `guest`.
- `/proc/self/fd/N` shows the host path of the temp file.
- `/proc/self/cwd` matches `os.getcwd()`.
- The pipe’s fd link looks like `pipe:[...]`.
- The relative open on the pipe fails (`ENOTDIR` or the platform’s equivalent error).
- The unlinked file’s fd link ends with `(deleted)`.

`AT_FDCWD` in a real `openat`:

```bash
python3 - << 'PY'
import ctypes, os
libc = ctypes.CDLL("libc.so.6", use_errno=True)
AT_FDCWD = -100
# Use the process cwd. Create a file there only under /tmp.
os.chdir("/tmp")
open("/tmp/graft-atfdcwd.txt", "w").write("cwd-relative\n")
fd = libc.openat(AT_FDCWD, b"graft-atfdcwd.txt", os.O_RDONLY)
print("openat AT_FDCWD fd", fd)
if fd >= 0:
    print(os.read(fd, 20))
    os.close(fd)
PY
```

On a glibc host this prints the file contents. The number `-100` is `AT_FDCWD`. Graft’s tracer, at a syscall stop, reads that value from the dirfd argument and uses the guest cwd when it matches.

`dup3` practice:

```bash
python3 - << 'PY'
import os
fd = os.open("/tmp/graft-atfdcwd.txt", os.O_RDONLY)
new = os.dup3(fd, 10, 0)
print("dup3", new, os.readlink(f"/proc/self/fd/{new}"))
os.close(fd); os.close(new)
PY
```

Both fd numbers name the same host file. A virtual table that forgets `dup3` will break the next relative open. Procfs still shows the path.

## Exercises

### 1. Choose the base

For each call, name the directory resolution starts from: (a) `openat(AT_FDCWD, "a")`, (b) `openat(5, "a")`, (c) `openat(5, "/a")`.

**Check.** (a) guest cwd. (b) the guest directory obtained by reverse-mapping fd 5. (c) guest `/`; the absolute path ignores dirfd.

### 2. Reverse map

`/proc/<tid>/fd/5` reads `/data/root/etc`. Rootfs is `/data/root`. No bind matches. What guest directory is fd 5?

**Check.** `/etc`.

### 3. Deleted and pipes

Fd 7’s proc link is `/data/root/tmp/x (deleted)`. Fd 8’s proc link is `pipe:[123]`. The guest calls `openat` on each with relative path `y`. Which errno does each call get?

**Check.** Fd 7: `ENOENT`. Fd 8: `ENOTDIR`.

### 4. getcwd

The host process cwd is `/data/root/home`. The guest ran `chdir("/home")` successfully inside a rootfs at `/data/root`. What should the guest’s `getcwd` return?

**Check.** `/home`. Returning `/data/root/home` would leak the host path and break guest programs.

### 5. Read the plan’s fallback

If the phone denies reading `/proc/<child>/fd`, what does the plan say to do?

**Check.** Fall back to the virtual table, and fail the `SCM_RIGHTS` selftest rather than guessing. The device probe records whether child `/proc` is readable.

## Phone note

The Python examples run on a Linux host against your own process. **Needs an Android phone** to confirm the tracer can read `/proc/<child>/cwd` and `/proc/<child>/fd` for a child it started. `hidepid=2` is expected; denial by an OEM policy is a recorded probe failure, not something to work around in these notes.
