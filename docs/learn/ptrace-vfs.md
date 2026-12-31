# Dirfds, guest cwd, and hard links

## What this feature is

`openat(dirfd, "hostname")` does not name a file by itself. The kernel joins `"hostname"` to the directory that `dirfd` already opened. Inside a Graft guest that directory is a **host** path under the rootfs. The tracer therefore reads `/proc/<tid>/fd/<n>`, reverse-maps the host path back to a guest directory, and resolves the relative name from there.

The same slice returns the **guest** cwd from `getcwd`, keeps directory fds coherent across `dup3` and `close_range`, and emulates hard links when Android refuses `linkat`. Fake root is the next slice: [ptrace-fake-root](ptrace-fake-root.md). The ignored `device_vfs` test calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[fd and cwd tracking](fd-and-cwd-tracking.md) is the concept note. [Virtual filesystem and path resolution](virtual-filesystem-and-path-resolution.md), [Static path slice](ptrace-path-slice.md), and [Shebang, guest loader, and /proc/self/exe](ptrace-loader-exec.md) are the earlier slices this feature extends. Phase 1 used `proot --link2symlink` for the same Android hard-link refusal; see [proot backend](proot-backend.md).

## Where it lives

| Item | Location |
| --- | --- |
| Reverse map and resolve-from-directory | `crates/oci-core/src/runtime_path.rs`: `RuntimePath::to_guest`, `resolve_at` |
| Procfs classification | `crates/backend-ptrace/src/procfs.rs`: `fd_path`, `classify_fd_link` |
| Hard-link backing files | `crates/backend-ptrace/src/hardlink.rs` |
| Syscall numbers and path args | `crates/backend-ptrace/src/syscalls.rs` |
| Tracer | `crates/backend-ptrace/src/tracer.rs`: dirfd rewrite, `getcwd`, `fchdir`, `readlinkat` detranslate, `stat` / `getdents64` patches |
| Decisions | [docs/decisions/013-ptrace-vfs.md](../decisions/013-ptrace-vfs.md) |
| Tests | `oci-core` runtime-path tests, `backend-ptrace` unit tests, `crates/cli/tests/device_vfs.rs` |
| Runs on | Reverse-map, dirfd classification, and hard-link bookkeeping on any host. Real `exec` on aarch64 Linux or Android. |

## Concepts

### Why `openat(dirfd, "name")` cannot be translated from the path string alone

`"hostname"` is not a guest path until you know which directory it is relative to. `AT_FDCWD` means “use the tracked guest cwd.” Any other dirfd is a kernel index. The tracer cannot assume that index still names the path the guest first opened: `dup3` can copy it, and `close_range` can free it. The next lookup re-reads procfs.

An absolute path ignores the dirfd and starts at guest `/`. A relative path against a pipe, socket, or `anon_inode:` is `ENOTDIR`. A deleted file (`... (deleted)`) is `ENOENT`. A missing fd is `EBADF`. A host path that does not reverse-map is `ENOENT`, so the guest never sees the host path.

### Why `/proc/<tid>/fd/N` returns a host path

The kernel stores the file the tracer actually opened. After the path slice, that file lives under the rootfs or a bind host. `readlink` of the procfs link therefore returns a host path such as `<rootfs>/etc`. Graft reverse-maps it: the longest matching bind host prefix wins; otherwise a path under the rootfs becomes the guest path with that prefix removed. `RuntimePath::resolve_at` then walks the relative name from that guest directory. `..` still cannot climb above guest `/` or a bind root.

`/proc/<tid>/cwd` is also a host path. After a successful `chdir`, the kernel cwd is the translated host directory. `getcwd` must still return the tracked guest string, never the rootfs path.

### Why pipes and deleted files are ENOTDIR and ENOENT

A pipe or socket has no filesystem path. Opening `"hostname"` relative to that fd is not a directory lookup, so Linux returns `ENOTDIR`. An open file that was later unlinked still appears in procfs with a ` (deleted)` suffix. A new relative open against that fd cannot find a name in the guest tree, so Graft returns `ENOENT`.

### Why getcwd must return the guest cwd

Many programs print the cwd, store it, or join it with a relative name. If `getcwd` returned `<rootfs>/etc`, the next `open` of that string would be an absolute host path. The path slice would then look for that host path *inside* the rootfs and fail, or worse, a different rewrite might leak the host layout. Graft emulates `getcwd`: write the tracked guest cwd plus NUL, return the byte count including NUL, `ERANGE` if the buffer is short, `EFAULT` if the pointer is bad.

### Why dup3 then a relative open is the coherence test

`dup3(old, new)` makes `new` refer to the same open file as `old`. If the tracer kept a private fd table and missed `dup3`, a later `openat(new, "hostname")` would resolve against the wrong directory. D4 A lets allowed `dup`, `dup3`, `fcntl`, `close`, and `close_range` run. The next dirfd lookup re-reads `/proc/<tid>/fd/<n>`. After `close_range` closes a directory fd, a later relative open of that number is `EBADF`.

### Why Android refuses linkat, and why a copy is not a hard link

A hard link is a second directory entry for the same inode. Writes through either name change the same bytes. `stat` reports `st_nlink` of 2. Unlinking one name leaves the other. Android refuses `link` for an untrusted app with `EACCES` or `EPERM`. Copying the file would give two independent inodes: a later write through one name would not appear in the other.

D2 A tries a real `linkat` first. On success the guest sees a real hard link. On `EACCES` or `EPERM`, Graft keeps one shared content file named `.graft-hl.<n>` and makes each guest name a symlink to that file. Resolution of either guest name follows the symlink to the shared content. Directory hard links stay `EPERM`.

`proot --link2symlink` is the Phase 1 form of the same refusal. proot’s names and Graft’s `.graft-hl.` backing files are both compatibility shims. Graft’s form still has to look like a regular file to the guest.

### How stat and getdents64 hide the emulation

`lstat` of an emulated name would otherwise report a symlink. Graft patches `newfstatat`, `fstat`, and `statx` so the guest sees the backing file’s `st_ino` and `st_dev`, a regular-file type, and `st_nlink` equal to the number of guest names. `getdents64` hides `.graft-hl.` names and reports each guest name as `DT_REG`. Guest `readlink` of an emulated name returns `EINVAL`, as `readlink` of a regular file does.

Ordinary `readlinkat` paths are rewritten. A result that is a host path under the rootfs or a bind is reverse-mapped, including `/proc/self/cwd` and `/proc/self/fd/<n>`. A relative symlink target stays unchanged. The loader-exec `/proc/.../exe` answers stay in place.

### Why SCM_RIGHTS is a later reason procfs stays authoritative

A Unix socket can pass an fd with `SCM_RIGHTS`. The receiver never called `open`, so a table updated only on `open` would miss the new fd. Procfs remains the source of truth. After `ptrace-unix-sockets`, a received directory fd reverse-maps from `/proc/<tid>/fd` and a relative `openat` succeeds. If a procfs read fails, D3 A falls back to the side table of directory-ness. A received fd never entered that table through `open`, so the relative open returns `ENOENT` rather than guessing.

## Examples you can run on a Linux host

### See a dirfd open and a guest-style cwd

```bash
python3 - <<'PY'
import os
fd = os.open("/etc", os.O_RDONLY)
print(os.read(os.open("hostname", os.O_RDONLY, dir_fd=fd), 64))
os.chdir("/etc")
print("cwd", os.getcwd())
dup = os.dup(fd)
print("dup fd", dup)
print(os.listdir(fd)[:3])
PY
```

Expected: the hostname bytes, `cwd /etc`, a duplicate fd number, and a few names from `/etc`. The relative open used the directory fd, not the process cwd after `chdir`. On a Graft guest the same sequence must still print a guest cwd.

### Reverse-map a host path

```bash
cargo test -p oci-core --lib runtime_path --locked
```

Expected: reverse-map tests pass, including longest bind host prefix and a miss for a host path outside the rootfs and binds. `resolve_at("/etc", "hostname")` finds the same file as `/etc/hostname`.

### Hard links share an inode; a copy does not

```bash
tmpdir=$(mktemp -d)
echo shared > "$tmpdir/a"
ln "$tmpdir/a" "$tmpdir/b"
stat -c '%i %h %F' "$tmpdir/a" "$tmpdir/b"
echo changed > "$tmpdir/a"
cat "$tmpdir/b"
cp "$tmpdir/a" "$tmpdir/c"
echo other > "$tmpdir/a"
echo "copy still:" && cat "$tmpdir/c"
rm -rf "$tmpdir"
```

Expected: `a` and `b` share an inode and link count 2, and `b` shows `changed`. After the copy, writing `a` leaves `c` unchanged. That is why a refused `linkat` cannot be repaired with `cp`.

### Host tests of the tracer

```bash
cargo test -p backend-ptrace --lib --locked
```

Expected: dirfd rewrite, pipe `ENOTDIR`, deleted `ENOENT`, missing fd `EBADF`, guest `getcwd`, `fchdir`, `dup3` then relative open, hard-link bookkeeping, `openat2` `-ENOSYS`, `execveat` `-ENOSYS`, `/proc/self/exe`, and trapped `rseq` repair all pass.

### A small Rust sketch of reverse map

Save this as `/tmp/to_guest.rs`:

```rust
use std::path::{Path, PathBuf};

fn to_guest(rootfs: &Path, host: &Path) -> Option<String> {
    let rest = host.strip_prefix(rootfs).ok()?;
    if rest.as_os_str().is_empty() {
        return Some("/".into());
    }
    Some(format!("/{}", rest.display()))
}

fn main() {
    let root = PathBuf::from("/tmp/root");
    println!("{:?}", to_guest(&root, Path::new("/tmp/root/etc")));
    println!("{:?}", to_guest(&root, Path::new("/etc")));
}
```

```bash
rustc /tmp/to_guest.rs -o /tmp/to_guest && /tmp/to_guest
```

Expected: `Some("/etc")` and `None`. Graft’s reverse map also tries bind host prefixes before the rootfs.

## Exercises

### 1. Absolute paths ignore the dirfd

`openat(dirfd, "/etc/hostname")` uses a directory fd of 5. Where does Graft start the walk?

**Check.** At guest `/`. An absolute path ignores the dirfd.

### 2. Why procfs, not only an open table

Name one way an fd can appear without a matching `open` in that process.

**Check.** `SCM_RIGHTS` fd passing, or `dup3` / `fcntl(F_DUPFD)` copying an existing fd. Procfs already shows the host path of the new number.

### 3. getcwd and the host rootfs

The guest `chdir`s to `/etc`. The kernel cwd is `<rootfs>/etc`. What must `getcwd` return, and why?

**Check.** `/etc`. The guest cwd is a guest path. Returning the host path would leak the rootfs layout and break later absolute opens of that string.

### 4. A copy is not a hard link

After `linkat("a", "b")` is emulated, a write through `a` must be visible through `b`. Why does copying `a` to `b` fail that check?

**Check.** A copy creates a second inode. The two names no longer share content.

### 5. Device run

**Needs an Android phone.** The guest binary is already in the repository.

```bash
cargo test -p graft --test device_vfs -- --ignored --nocapture
```

The test installs the freestanding guest, binds host `/proc`, and runs four `PtraceBackend::exec` calls:

1. Open `/etc`, open `hostname` relative to that fd, `chdir` to `/etc`, print `getcwd`, `dup3` the directory fd, and open `hostname` against the duplicate. `getcwd` must be `/etc`.
2. Create a hard link, `stat` both names, unlink one name, and read the remaining name. Both stats must show a regular file and link count 2 before the unlink. After the unlink the remaining name must still hold the original bytes.
3. Repeat the path-slice containment check: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs.
4. Close the directory fd with `close_range`. A later relative open of that number must observe `EBADF`.

**Check.** The test reports `1 passed`. Save the output. The dirfd and `dup3` checks show that a relative open used the reverse-mapped directory. The `getcwd` check shows the guest cwd, not a host path. The hard-link check shows shared content and a patched link count.

## Scope

The host examples inspect directories, hard links, and tests in this repository. They do not change how the host kernel resolves paths outside Graft. The native backend is a compatibility shim. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.
