# Fake root and sidecar metadata

## What this feature is

Many Linux programs assume they can run as uid 0, `chown` files, and `stat` a file to see owner 0. Graft runs as an ordinary Android app user. It cannot become real root, and it often cannot change file owners or create device nodes.

**Fake root** means the guest is told it is uid 0, while the real process credentials stay the app user. **Sidecar metadata** is a file beside the rootfs that remembers uid, gid, mode, and device nodes the filesystem could not store.

On this tree:

- extract writes a version-1 sidecar beside the rootfs (`oci-core` `extract`)
- `RuntimeSpec` already has `fake_root: bool` and `meta_db: Option<PathBuf>`
- `PtraceBackend::exec` presents virtual uid 0 when `fake_root` is set, patches `stat` from the sidecar, and emulates refused `chown` and `mknod`

Plan Section 4.2 (what extract records) and Section 5.4 (identity) are the spec. Backlog ids: `oci-layer-extract` records metadata; `ptrace-fake-root` emulates it at runtime. Phase 1 `proot -0` is the earlier, external form of fake root.

## Where it lives

| Item | Location |
| --- | --- |
| Extract-time record | `oci-core` `extract`, sidecar path in `RuntimeSpec.meta_db` |
| Runtime emulation | `backend-ptrace` syscall and `SIGSYS` handlers; Phase 1 uses `proot -0` |
| Plan | Sections 4.2, 4.4, and 5.4; Decision 6 identity calls |
| Status | Extract writes sidecar v1. Runtime fake-root emulation is implemented in `backend-ptrace`. See [ptrace-fake-root](ptrace-fake-root.md). Exact bytes: [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md). |

## Concepts

### Real credentials and virtual credentials

Every process has a real uid and gid. The app’s uid is not 0. Syscalls that **get** credentials (`getuid`, `geteuid`, `getgid`, `getegid`, `getresuid`, `getresgid`, `getgroups`) can return virtual ids when `fake_root` is set. Initially those virtual ids are 0.

Syscalls that **set** credentials are on Android’s app blocklist and usually raise `SIGSYS` after their entry stop: `setuid`, `setgid`, `setreuid`, `setregid`, `setresuid`, `setresgid`, `setgroups`, `setfsuid`, `setfsgid`. The plan says to update the virtual credentials and return 0. The real credentials do not change. `setresuid` is noted as allowed by the AOSP blocklist comment and may run as a normal syscall; handle both the syscall path and the `SIGSYS` path.

`capget` reports a fake full capability set when `fake_root` is set. `capset` returns 0 in virtual state and does not change real credentials.

This is presentation for compatibility. It does not grant the app Android privileges it does not have. A guest that tries a real privileged operation still fails at the kernel or at the repaired syscall boundary. Graft is not a sandbox and not a root exploit; fake root only answers identity questions the guest asks.

### stat results come from the sidecar

`newfstatat`, `fstat`, and `statx` return a struct that includes uid, gid, and mode. When `fake_root` is set, the tracer patches those exit buffers from the sidecar. A path with no sidecar record defaults to `0:0`.

Do not patch host bind mounts that are intentionally the real Termux files, unless that bind is marked for fake root. A bind of a real host file should keep showing the real host owner when the bind is meant to expose the host file as itself.

### chown and mknod

`fchownat` tries the real call. When the real call fails with `EPERM`, the tracer updates the sidecar and returns 0 to the guest. Later `stat` reads that record.

`mknodat` records the node in the sidecar if the real call fails. The device node does not have to exist as a real host device. Extract does the same at unpack time: skip device nodes and record them.

Mode bits the app UID is allowed to set are applied on the real file. Uid and gid that `chown` cannot set are recorded. Xattrs that fail are skipped.

### Why a sidecar instead of trusting the filesystem

The rootfs filesystem stores the app user as owner, because that is who created the files. If `stat` returned the real owner, guest programs that check for uid 0 would refuse to run or would “fix” permissions incorrectly. The sidecar is the guest’s view of ownership. The real inode keeps the owner the kernel requires.

The plan rejects SQLite for this index. The format is a small versioned binary file, written atomically (temp file, then rename), because Phase 2 reads what Phase 1 wrote. Extract always records uid, gid, and mode for created nodes so a rootful host and a Termux app UID produce the same sidecar. See [content-addressable store](content-addressable-store.md) for the same rename pattern.

### proot -0

Phase 1 passes `-0` to `proot` when fake root is requested. `proot` performs the credential presentation. Graft still has to record metadata `proot` cannot apply, and Phase 2 must reproduce the presentation without `proot`.

## Example you can run on a Linux host

See your real identity. On a normal user account this is not uid 0.

```bash
id
python3 - << 'PY'
import os
print("uid", os.getuid(), "euid", os.geteuid())
print("gid", os.getgid(), "egid", os.getegid())
st = os.stat("/tmp")
print("/tmp owner", st.st_uid, st.st_gid, "mode", oct(st.st_mode))
PY
```

A sidecar model in a text file, so the idea is visible. Graft’s real sidecar is binary; the lookup rule is the same.

```bash
python3 - << 'PY'
import json, os, tempfile

root = tempfile.mkdtemp(prefix="graft-meta-")
path = os.path.join(root, "etc-hostname")
open(path, "w").write("demo\n")
real = os.stat(path)

sidecar = {
    "etc/hostname": {"uid": 0, "gid": 0, "mode": 0o644},
}

def stat_for_guest(guest_path, fake_root):
    st = os.stat(path)
    uid, gid, mode = st.st_uid, st.st_gid, st.st_mode & 0o777
    if fake_root:
        rec = sidecar.get(guest_path, {"uid": 0, "gid": 0, "mode": mode})
        uid, gid, mode = rec["uid"], rec["gid"], rec["mode"]
    return uid, gid, oct(mode)

print("real owner", real.st_uid, real.st_gid)
print("guest stat fake_root off", stat_for_guest("etc/hostname", False))
print("guest stat fake_root on", stat_for_guest("etc/hostname", True))
print("missing record defaults", stat_for_guest("etc/missing", True))

# chown fails for a normal user; record the requested owner instead.
try:
    os.chown(path, 0, 0)
    print("chown succeeded; this host is running as root")
except PermissionError:
    sidecar["etc/hostname"] = {"uid": 0, "gid": 0, "mode": 0o644}
    print("chown EPERM; sidecar updated", sidecar["etc/hostname"])
PY
```

Expected on a non-root host: real owner is your uid, guest stat with fake root shows `0 0`, and the failed `chown` updates the sidecar.

Virtual credential getters, as a model:

```bash
python3 - << 'PY'
class Creds:
    def __init__(self, fake_root):
        self.fake_root = fake_root
        self.uid = 0 if fake_root else None
    def getuid(self, real_uid):
        return 0 if self.fake_root else real_uid
    def setuid(self, new_uid):
        if self.fake_root:
            self.uid = new_uid
            return 0
        raise PermissionError("real setuid not available")

c = Creds(fake_root=True)
print("getuid", c.getuid(real_uid=10123))
print("setuid", c.setuid(1000), "virtual uid now", c.uid)
PY
```

Expected: `getuid` prints 0, `setuid` returns 0, and the virtual uid becomes 1000. The Python process’s real uid does not change. Confirm with `id` afterward.

## Exercises

### 1. Real versus virtual

`fake_root` is true. The app uid is 10123. What does the guest’s `getuid` return, and what uid does the kernel still use for the real process?

**Check.** The guest sees 0. The kernel process remains uid 10123.

### 2. Default stat owner

Fake root is on. `stat("/usr/bin/env")` has no sidecar record. Which uid and gid does the patched result show?

**Check.** `0:0`.

### 3. Bind exception

The spec binds the host file used for a real Termux path, and that bind is not marked `fake_root`. Should `stat` on that guest path be patched to `0:0`?

**Check.** No. Host binds that are intentionally the real files keep their real metadata unless the bind is marked for fake root.

### 4. Failed chown

The guest calls `chown("/etc/hostname", 0, 0)`. The real syscall returns `EPERM`. What does the tracer return to the guest, and what must `stat` show afterward?

**Check.** Return 0 to the guest. Record uid 0 and gid 0 in the sidecar. A later `stat` shows owner `0:0`.

### 5. Read the spec fields

In Graft `main`, which `RuntimeSpec` fields carry fake root and the sidecar path? Are those fields populated by a working CLI today?

**Check.** `fake_root` and `meta_db`. Yes. `graft run` fills both through `to_runtime_spec` and starts `ProotBackend`. `fake_root` is `true`, which makes `proot` use `-0`, and `meta_db` names the container’s sidecar. The `proot` backend ignores `meta_db`.

## Phone note

`id` in Termux shows the app user. **Needs an Android phone** to observe that `chown` to uid 0 fails and that `proot -0 id` reports uid 0 in Phase 1. Do not treat that report as real root. Native fake root is [ptrace-fake-root](ptrace-fake-root.md).
