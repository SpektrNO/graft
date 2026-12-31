# Unix sockets and SCM_RIGHTS

## What this feature is

Guests use Unix-domain sockets for local IPC: a pathname under the guest filesystem, or an abstract name. Pathname sockets are filesystem paths, so `bind`, `connect`, and `sendto` need the same guest-to-host translation as `openat`. Replies from `getsockname`, `getpeername`, `accept`, and `recvfrom` need the reverse translation, so the guest sees guest paths.

`SCM_RIGHTS` is a control message that passes an open file descriptor to another process. The receiver gets a new fd without calling `open`. That is why [fd and cwd tracking](fd-and-cwd-tracking.md) treats `/proc/<tid>/fd` as the source of truth.

This is Phase 2 milestone 8. On `main`, `PtraceBackend::exec` translates pathname `AF_UNIX` addresses and rewrites `accept` to `accept4`. See [Unix sockets, SCM_RIGHTS, and openat2](ptrace-unix-sockets.md). Plan Decision 6 lists the socket calls. Backlog id: `ptrace-unix-sockets`. `openat2` stays cancelled with `-ENOSYS` so libc falls back to `openat`.

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `backend-ptrace` syscall handlers; fd truth in `procfs` |
| Plan | Decision 6 (AF_UNIX path translation and detranslation); Phase 2 milestone 8 |
| Status | Pathname rewrite, `accept4` repair, and `SCM_RIGHTS` dirfd follow-up are implemented. `openat2` stays `-ENOSYS`. |
| Host | Unix sockets and `SCM_RIGHTS` can be practiced on a normal Linux machine. |

## Concepts

### Pathname sockets live in the guest tree

A Unix socket address can be a filesystem path. If the guest binds `/tmp/svc.sock`, the kernel must create that socket node under the translated host path inside the rootfs, or under a bind. Otherwise the socket appears on the host filesystem, outside the guest view.

Abstract sockets (a leading NUL in the Linux address) are not filesystem paths. They do not need path translation. Do not treat an abstract name as a guest path.

### Translate on the way in, detranslate on the way out

Calls that take a pathname: `bind`, `connect`, `sendto`, `sendmsg`.

Calls that return a pathname: `getsockname`, `getpeername`, `accept`, `recvfrom`, `recvmsg`.

The guest must not observe the host rootfs prefix in a returned address.

### SCM_RIGHTS

`sendmsg` can carry `SCM_RIGHTS` ancillary data: one or more fds. The receiving process calls `recvmsg` and finds new fd numbers in that control message. Those fds refer to the same open files. A later `openat` relative to a received directory fd must work. Procfs shows the host path of the received fd, which the resolver reverse-maps.

`pidfd_getfd` is another way an fd appears without `open`. The plan stubs it with `ENOSYS` in v2.

### openat2

`openat2` adds a `resolve` flag word, including `RESOLVE_IN_ROOT` and `RESOLVE_BENEATH`. Flattening those flags into a plain `openat` can change the meaning of the lookup. If emulation is incomplete, return `ENOSYS` and let libc use `openat`. On many Android releases `openat2` is already trapped, so `SIGSYS` follows its entry stop.

## Example you can run on a Linux host

```bash
python3 - << 'PY'
import array, os, socket, tempfile

root = tempfile.mkdtemp(prefix="graft-unix-")
sock_path = os.path.join(root, "svc.sock")
dir_path = os.path.join(root, "etc")
os.mkdir(dir_path)
open(os.path.join(dir_path, "hostname"), "w").write("socket-guest\n")

# Parent listens on a pathname socket.
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(1)

pid = os.fork()
if pid == 0:
    srv.close()
    cli = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    cli.connect(sock_path)
    dirfd = os.open(dir_path, os.O_RDONLY | os.O_DIRECTORY)
    # Pass the directory fd to the parent.
    cli.sendmsg([b"fd"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [dirfd]))])
    os.close(dirfd)
    cli.close()
    os._exit(0)

srv_conn, _ = srv.accept()
msg, anc, flags, addr = srv_conn.recvmsg(16, socket.CMSG_LEN(4))
received = None
for level, typ, data in anc:
    if level == socket.SOL_SOCKET and typ == socket.SCM_RIGHTS:
        received = array.array("i")
        received.frombytes(data[:4])
        received = received[0]
print("payload", msg)
print("received fd", received)
print("proc path", os.readlink(f"/proc/self/fd/{received}"))
rel = os.open("hostname", os.O_RDONLY, dir_fd=received)
print("relative read", os.read(rel, 32))
os.close(rel)
os.close(received)
srv_conn.close()
srv.close()
os.waitpid(pid, 0)
PY
```

Expected: the parent receives payload `fd`, the received fd’s proc path is the temp `etc` directory, and the relative open reads `socket-guest`. The parent never called `open` on that directory. A tracer that learned fds only from `open` syscalls would not know this fd.

See the socket node on the filesystem:

```bash
python3 - << 'PY'
import os, socket, tempfile
root = tempfile.mkdtemp(prefix="graft-bind-")
path = os.path.join(root, "a.sock")
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(path)
print("socket node exists", os.path.exists(path))
print("type bits", oct(os.stat(path).st_mode))
s.close()
PY
```

The node is created at the path passed to `bind`. Graft’s job is to make that path the translated host path.

## Exercises

### 1. Which calls need translation?

Classify `bind`, `read`, `getsockname`, and `connect` on a pathname `AF_UNIX` socket: translate the path in, detranslate the path out, or pass through.

**Check.** `bind` and `connect`: translate in. `getsockname`: detranslate out. `read`: pass through; it does not take a path.

### 2. Abstract names

The socket address begins with a NUL byte. Does the tracer rewrite it as a guest filesystem path?

**Check.** No. Abstract addresses are not filesystem paths.

### 3. Why SCM_RIGHTS breaks a syscall-only fd table

Process A opens a directory and sends the fd to process B. Process B calls `openat` on the received fd. Which process executed `open` for that directory fd in B?

**Check.** Neither, for B’s fd number. B received the fd through `recvmsg`. Procfs in B shows the host path anyway.

### 4. openat2 fallback

`openat2` arrives with `RESOLVE_IN_ROOT`, and the tracer’s emulation of that flag is incomplete. What should the tracer return?

**Check.** `ENOSYS`, so libc can fall back to `openat`. Do not flatten the flag into a plain open if that changes lookup rules.

### 5. Backlog position

Which feature implements this, and which milestone comes immediately before it?

**Check.** `ptrace-unix-sockets`. The previous milestone is `ptrace-threads` (threads, clone races, signals).

## Phone note

The Python example runs on a Linux host. **Needs an Android phone** to confirm pathname sockets inside a guest rootfs on Termux, and to confirm `SCM_RIGHTS` still shows up in the child’s `/proc/<tid>/fd`. If that proc read is denied, the plan fails the `SCM_RIGHTS` selftest rather than guessing.
