# Unix sockets, SCM_RIGHTS, and openat2

## What this feature is

A pathname Unix socket is a filesystem node. If a guest binds `/tmp/graft.sock`, the kernel must create that node under the translated host path inside the rootfs. Returned addresses from `getsockname` and related calls must show the guest path, not the host rootfs prefix.

After this feature, `PtraceBackend::exec` translates pathname `AF_UNIX` addresses on `bind`, `connect`, `sendto`, and `sendmsg`, detranslates returned pathnames, leaves abstract and unnamed addresses alone, rewrites `accept` to `accept4`, and keeps `openat2` cancelled with `-ENOSYS`. `SCM_RIGHTS` stays on the kernel path. The next relative `openat` on a received directory fd still reverse-maps `/proc/<tid>/fd`.

The ignored `device_unix_sockets` test calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md).

[Unix sockets and SCM_RIGHTS](unix-sockets-and-scm-rights.md) is the concept note. [fd and cwd tracking](fd-and-cwd-tracking.md) is the prerequisite for received fds. [Dirfds, guest cwd, and hard links](ptrace-vfs.md) is the prerequisite for reverse-map and relative `openat`. [Android SIGSYS repair](ptrace-sigsys.md) is the prerequisite for trapped `accept`. [Threads, clone races, non-leader execve, and signals](ptrace-threads.md) is the prerequisite for a forked child that connects and passes an fd.

## Where it lives

| Item | Location |
| --- | --- |
| Address classify and aliases | `crates/backend-ptrace/src/unixsock.rs` |
| Syscall numbers and follow rules | `crates/backend-ptrace/src/syscalls.rs` |
| Tracer rewrite | `crates/backend-ptrace/src/tracer.rs` |
| Seccomp table | `crates/backend-ptrace/src/seccomp.rs`: `accept` is no longer a named `-ENOSYS` row |
| Decisions | [docs/decisions/016-ptrace-unix-sockets.md](../decisions/016-ptrace-unix-sockets.md) |
| Tests | `backend-ptrace` unit tests, `crates/cli/tests/device_unix_sockets.rs` |
| Runs on | Classify, abstract pass-through, and reverse-map on any host. Real socket `exec` on aarch64 Linux or Android. Phone `accept` repair is observed on a device. |

## Concepts

### Why a pathname Unix socket is a filesystem path

`sockaddr_un` is a 2-byte family plus a 108-byte `sun_path`. If the first `sun_path` byte is not NUL, the rest is a filesystem path. `bind` creates a socket inode at that path. An untranslated guest bind of `/tmp/graft.sock` would create a node on the host filesystem. The tracer resolves the guest path the same way `openat` does, writes the host `sockaddr_un` into that TID’s scratch slot, and points the syscall at the slot.

`bind` does not follow the last symlink. `connect`, `sendto`, and `sendmsg` follow it, matching a lookup. A relative pathname resolves against the stopped process guest cwd.

### Why an abstract address is not a guest path

Linux abstract sockets set `sun_path[0]` to NUL. The name lives in the kernel abstract namespace, not in the guest tree. The tracer leaves that address unchanged. An unnamed address has `addrlen` 2 and is also left alone. Two guests on one phone can still collide in the host abstract namespace until a later isolation feature.

### Why `getsockname` must not show the host rootfs prefix

The kernel fills the host path it actually used. If the guest saw `/data/.../root/tmp/graft.sock`, later connects and logs would leak the host layout. On a successful exit of `getsockname`, `getpeername`, `accept`, `accept4`, `recvfrom`, and `recvmsg`, the tracer reverse-maps a pathname, including a D4 A alias, and writes the guest path back. `msg_namelen` and the `getsockname` length pointer are in-out, so the guest length is updated too.

A reverse-map miss becomes an unnamed `AF_UNIX` address (D5 A). `AF_INET` and `AF_INET6` stay unchanged until `ptrace-private-net`. Containers still share Android’s network.

### Why Android traps `accept` and why `accept4` is the repair

The recorded phone traps `accept` with `SIGSYS`. ADR 011 returned `-ENOSYS` so a static guest could survive. glibc calls `accept`. D2 A rewrites `accept` to `accept4` at the entry stop by writing `NT_ARM_SYSTEM_CALL` with 242 and flags 0. The tracer does not poke `x8` alone. An allowed `accept` on a later device still takes that rewrite. On exit the peer address is detranslated. `accept4` keeps its flags and is detranslated the same way.

### Why `SCM_RIGHTS` installs an fd with no `open` in the receiver

`sendmsg` can carry `SCM_RIGHTS` ancillary data. The receiving process calls `recvmsg` and finds new fd numbers. Those fds refer to the same open files. The tracer does not copy fds itself. After a successful `recvmsg`, `/proc/<tid>/fd/<n>` of a received directory fd reverse-maps, and a relative `openat` on that fd succeeds. A received fd never entered the open-time side table, so a failed procfs read returns `ENOENT` rather than a guessed host path.

`pidfd_getfd` stays `-ENOSYS`.

### Why a translated host path can exceed the 108-byte `sun_path`

A Termux rootfs path plus `/tmp/graft.sock` often exceeds 107 pathname bytes. Truncating would collide. Returning `ENAMETOOLONG` would break ordinary `/tmp` sockets on a phone. D4 A binds or connects through a short alias that fits `sun_path`, remembers the guest path, and detranslates the alias back. After a successful bind the tracer also places a node at the translated host path so the guest tree contains the socket name.

### Why incomplete `openat2` emulation returns `-ENOSYS`

`openat2` adds a `resolve` flag word, including `RESOLVE_IN_ROOT` and `RESOLVE_BENEATH`. Flattening those flags into a plain `openat` can change the lookup. D3 A keeps cancelling `openat2` with `-ENOSYS` so libc can fall back to `openat`. This slice does not emulate those flags.

## Examples you can run on a Linux host

### Decode a pathname, an abstract name, and an unnamed address

```bash
python3 - << 'PY'
def classify(raw, addrlen):
    if addrlen < 2 or addrlen > 128:
        return "EINVAL"
    family = raw[0] | (raw[1] << 8)
    if family != 1:
        return "other-family"
    if addrlen == 2:
        return "unnamed"
    path = raw[2:addrlen]
    if path[0] == 0:
        return "abstract"
    end = path.find(b"\0")
    if end < 0:
        end = len(path)
    return "pathname " + path[:end].decode()

print(classify(b"\x01\x00/tmp/graft.sock\x00", 18))
print(classify(b"\x01\x00\x00graftabs", 11))
print(classify(b"\x01\x00", 2))
print(classify(b"\x02\x00" + b"\x00"*14, 16))
PY
```

Expected: `pathname /tmp/graft.sock`, `abstract`, `unnamed`, and `other-family`.

### Pass a directory fd with SCM_RIGHTS

```bash
python3 - << 'PY'
import array, os, socket, tempfile

root = tempfile.mkdtemp(prefix="graft-unix-")
sock_path = os.path.join(root, "svc.sock")
dir_path = os.path.join(root, "etc")
os.mkdir(dir_path)
open(os.path.join(dir_path, "hostname"), "w").write("socket-guest\n")

srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(1)
pid = os.fork()
if pid == 0:
    srv.close()
    cli = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    cli.connect(sock_path)
    dirfd = os.open(dir_path, os.O_RDONLY | os.O_DIRECTORY)
    cli.sendmsg([b"fd"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [dirfd]))])
    os._exit(0)

conn, _ = srv.accept()
msg, anc, flags, addr = conn.recvmsg(16, socket.CMSG_LEN(4))
received = None
for level, typ, data in anc:
    if level == socket.SOL_SOCKET and typ == socket.SCM_RIGHTS:
        received = array.array("i")
        received.frombytes(data[:4])
        received = received[0]
print("proc", os.readlink(f"/proc/self/fd/{received}"))
print("read", os.read(os.open("hostname", os.O_RDONLY, dir_fd=received), 32))
os.waitpid(pid, 0)
PY
```

Expected: the received fd’s proc path is the temp `etc` directory, and the relative open reads `socket-guest`. The parent never called `open` on that directory.

### See that a long path does not fit sun_path

```bash
python3 - << 'PY'
sun_path = 108
host = "/data/data/com.termux/files/home/" + ("n" * 80) + "/tmp/graft.sock"
print("host bytes", len(host))
print("fits", len(host) < sun_path)
print("alias fits", len("/tmp/g1234/s1") < sun_path)
PY
```

Expected: the host path does not fit, and a short alias does. Graft uses that alias and still shows the guest `/tmp/graft.sock`.

### Read the rewrite in this repository

```bash
grep -n "unix_translate_in\|NR_ACCEPT4\|needs_alias" crates/backend-ptrace/src/syscalls.rs crates/backend-ptrace/src/unixsock.rs | head
```

## Exercises

### 1. Translate in, detranslate out

Classify `bind`, `getsockname`, `read`, and `connect` on a pathname `AF_UNIX` socket.

**Check.** `bind` and `connect` translate in. `getsockname` detranslates out. `read` passes through.

### 2. Abstract names

The socket address begins with a NUL byte. Does the tracer rewrite it as a guest filesystem path?

**Check.** No. Abstract addresses are not filesystem paths.

### 3. Why accept is rewritten at entry

The recorded phone traps `accept`. Why does D2 A rewrite the call to `accept4` instead of returning `-ENOSYS` after `SIGSYS`?

**Check.** glibc calls `accept`. Rewriting at entry avoids the trap and uses the Decision 3 syscall-number write. Returning `-ENOSYS` would break a glibc server.

### 4. SCM_RIGHTS and procfs

Process A opens `/etc` and sends that fd to process B. Process B calls `openat` of `hostname` on the received fd. Which process executed `open` for B’s directory fd?

**Check.** Neither, for B’s fd number. B received the fd through `recvmsg`. `/proc/<tid>/fd` in B still names the host directory, which the resolver reverse-maps.

### 5. sun_path overflow

A translated host path is 140 bytes. What does D4 A do, and what does the guest see from `getsockname`?

**Check.** Bind or connect through a short alias that fits `sun_path`. Detranslation returns the guest path.

### 6. Device run

**Needs an Android phone.** The guest binary is already in the repository.

```bash
cargo test -p graft --test device_unix_sockets -- --ignored --nocapture
```

The test installs the freestanding guest, binds host `/proc`, sets `fake_root: true`, and runs two `PtraceBackend::exec` calls:

1. Bind `/tmp/graft.sock`, listen, and let a forked child connect. `getsockname` must return a guest path. The parent `accept`s; the tracer rewrites that call to `accept4`. The child sends the `/etc` directory fd with `SCM_RIGHTS`. The parent `openat`s `hostname` relative to that fd. An abstract socket exchanges one byte. `openat2` of `/etc/hostname` returns `-ENOSYS`.
2. Containment: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs. Binding `/system/bin/graft.sock` must also fail when that guest path does not exist in the rootfs.

**Check.** The test reports `1 passed`. Save the output. The bind check shows the socket node under the rootfs `/tmp`. The `getsockname` check shows a guest path without the host rootfs prefix. The `SCM_RIGHTS` check shows a relative open on a received directory fd. The abstract check shows a leading-NUL address still connects. The containment check shows a missing guest socket path does not create a host node.

## Scope

The host examples inspect Unix sockets and tests in this repository. They do not start Graft’s tracer. The native backend is a compatibility shim. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2. Foreground `graft --backend native run` is [CLI backend selection](cli-backend-select.md).
