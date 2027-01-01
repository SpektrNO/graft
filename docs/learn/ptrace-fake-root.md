# Virtual uid 0, sidecar stat, and chown / mknod

## What this feature is

Many Linux programs ask `getuid`, see 0, `stat` a file, and expect owner `0:0`. They also `chown` extracted files and `mknod` device nodes. Graft runs as an ordinary Android app user. That user cannot become real root, and the kernel often refuses `chown` and `mknod`.

**Fake root** is presentation. When `RuntimeSpec.fake_root` is true, the tracer answers credential getters with a virtual identity that starts at uid 0. The real process credentials stay the app user. **Sidecar metadata** is the version-1 file extract already writes. Runtime `stat` of a rootfs path reads uid, gid, and mode from that file. A refused `chown` or `mknod` updates the sidecar and returns 0 to the guest.

The ignored `device_fake_root` test calls `PtraceBackend::exec` directly. A phone can also start a foreground guest with `graft --backend native run`; see [CLI backend selection](cli-backend-select.md). Threads in one group share those virtual credentials; see [ptrace-threads](ptrace-threads.md).

[Fake root and sidecar metadata](fake-root-and-sidecar-metadata.md) is the concept note. [Layer extract and whiteouts](layer-extract-and-whiteouts.md) is the prerequisite for sidecar v1. [Dirfds, guest cwd, and hard links](ptrace-vfs.md) is the prerequisite for reverse-map `stat` lookup. [Android SIGSYS repair](ptrace-sigsys.md) is the prerequisite for a trapped `setuid`. Phase 1 used `proot -0`; see [proot backend](proot-backend.md).

## Where it lives

| Item | Location |
| --- | --- |
| Sidecar index | `crates/oci-core/src/sidecar.rs`: `SidecarIndex`, `sidecar_key` |
| Virtual credentials | `crates/backend-ptrace/src/creds.rs` |
| Stat field patch | `crates/backend-ptrace/src/idstat.rs` |
| Syscall numbers | `crates/backend-ptrace/src/syscalls.rs` |
| Tracer | `crates/backend-ptrace/src/tracer.rs`: identity calls, sidecar `stat` patch, `chown`, `mknod`, `statfs` |
| Decisions | [docs/decisions/014-ptrace-fake-root.md](../decisions/014-ptrace-fake-root.md) |
| Tests | `oci-core` sidecar tests, `backend-ptrace` unit tests, `crates/cli/tests/device_fake_root.rs` |
| Runs on | Sidecar index, virtual creds, and scripted `stat` / `chown` / `mknod` on any host. Real `exec` on aarch64 Linux or Android. Android `chown` and `mknod` refusal is observed on a phone. |

## Concepts

### Why the app user cannot become real root

Linux credentials are kernel state. `setuid(0)` succeeds only if the process is already privileged. An untrusted Android app is not privileged. Even a successful-looking identity change would not give the app Android’s root capabilities. Graft therefore keeps the real uid and presents a virtual uid. A guest that later tries a real privileged operation still fails at the kernel or at a repaired syscall. Fake root is a compatibility shim, not a sandbox and not real root.

### Why `stat` of a rootfs file would otherwise show the app UID

The rootfs files were created by the app user, so the inode owner is that app UID. Package scripts that check `st_uid == 0` would refuse to run, or would try to “fix” ownership. The tracer patches `newfstatat`, `fstat`, and `statx` after the hard-link patch: first the guest sees a regular file with the shared inode, then uid, gid, and mode come from the sidecar. Extract stores tar permission bits such as `0o755`. Those bits replace the permission part of `st_mode`. The kernel file type stays, so a regular executable remains `S_IFREG` and BusyBox ash will still accept it during `PATH` search.

### Why sidecar v1 exists, and why a missing record defaults to `0:0`

Extract cannot always apply the archive’s uid and gid, so it records them. Sidecar keys are relative guest paths with `/` separators and no leading slash. The last record for a path wins. Runtime updates rewrite the same version-1 bytes with a temp file and rename.

If a rootfs path has no record, D4 A reports uid 0 and gid 0 and keeps the kernel mode and type. That default matches plan Section 5.4: a guest looking at an unrecorded rootfs file still sees root ownership.

### Why bind mounts keep host metadata unless marked

A bind of a real Termux file is meant to expose that host file as itself. D5 A leaves kernel uid, gid, and mode when reverse-map lands on a bind. `BindMount` still has no fake-root marker. `chown` and `mknod` of a bind keep the kernel result after path translation.

### Why `setresuid` must be handled even when the phone allows it

The recorded phone traps `setuid` with `SIGSYS`. The same probe allowed `setresuid` and returned 0. If the tracer left an allowed setter to the kernel, the tracee’s real credentials could change. D2 A cancels every allowed setter, including `setresuid`, updates only the virtual table, and returns 0 or the D8 A errno. A trapped setter takes the same virtual update in the `SIGSYS` handler. When `fake_root` is false, a trapped `setuid` stays `-EPERM`.

### Why `chown` can succeed for the guest after `EPERM`

`fchownat` and `fchown` are translated so the guest cannot name a host path. The tracer tries the real call. On success it records the new owner. On `EPERM` or `EACCES` of a rootfs path with `fake_root` true, it writes the sidecar and returns 0. A later `stat` shows the recorded owner. `-1` for uid or gid leaves that id unchanged.

### Why extract skipped device nodes, and how runtime `mknod` records them

An untrusted app cannot create character or block devices. Extract skips those tar entries and writes a kind-2 sidecar record. The path is then absent from disk. Runtime `mknodat` tries the real call. On `EPERM` or `EACCES`, D6 A writes the sidecar record and creates a placeholder regular file so `stat` can succeed. A later `stat` of a kind-2 placeholder reports the recorded type and `st_rdev`. `unlink` removes both.

FIFOs are inode records. Graft creates the FIFO with `mkfifo` when the host allows it, matching extract.

### Why `statfs` still needs path translation even when the filesystem stats stay real

`statfs("/data/...")` would report the host filesystem of whatever path the guest named. D7 A translates the `statfs` path onto the rootfs or a bind, then keeps the kernel filesystem stats. `fstatfs` uses the already translated fd. Graft does not invent `f_type`. An untranslated guest path must not name a host filesystem.

## Examples you can run on a Linux host

### See the real uid and a refused chown

```bash
id
python3 - <<'PY'
import os, tempfile, pathlib
print("uid", os.getuid(), "euid", os.geteuid())
path = pathlib.Path(tempfile.mkdtemp()) / "owned"
path.write_text("x\n")
st = path.stat()
print("owner", st.st_uid, st.st_gid, "mode", oct(st.st_mode))
try:
    os.chown(path, 0, 0)
    print("chown to 0 succeeded")
except PermissionError as err:
    print("chown to 0 failed:", err)
PY
```

Expected on a normal user account: uid is not 0, `stat` shows that user, and `chown` to 0 fails. That is the host fact fake root hides from the guest.

### Sidecar lookup with last record wins

```bash
cargo test -p oci-core --lib sidecar --locked
```

Expected: a v1 sidecar round-trips, lookup of `etc/hostname` returns the last recorded uid, gid, and mode, and an atomic rewrite replaces one path while leaving the others.

### Host tests of the tracer

```bash
cargo test -p backend-ptrace --lib --locked
```

Expected: with `fake_root` true, `getuid` returns 0 and does not run the real call; with `fake_root` false, `getuid` passes through. A trapped `setuid` updates virtual creds only when `fake_root` is true. An allowed `setresuid` is cancelled. `newfstatat` patches sidecar owner and defaults a missing record to `0:0`. A bind path keeps the kernel owner. Failed `fchownat` and `mknodat` update the sidecar. `statfs` rewrites under the rootfs. Prior slices still hold.

### A small Rust sketch of virtual getuid

Save this as `/tmp/fake_uid.rs`:

```rust
fn guest_getuid(fake_root: bool, real_uid: u32, virtual_uid: u32) -> u32 {
    if fake_root { virtual_uid } else { real_uid }
}

fn main() {
    println!("{}", guest_getuid(true, 10123, 0));
    println!("{}", guest_getuid(false, 10123, 0));
}
```

```bash
rustc /tmp/fake_uid.rs -o /tmp/fake_uid && /tmp/fake_uid
```

Expected: `0` then `10123`. Graft’s getters use the same branch. Setters never write `real_uid`.

## Exercises

### 1. Presentation is not privilege

The guest calls `getuid` and sees 0. Can that guest `chown` a file owned by another Android app?

**Check.** No. Fake root answers the identity question. The real credentials stay the app user, so a real privileged operation still fails unless the tracer emulates that specific call.

### 2. Missing sidecar record

`fake_root` is true. `/etc/hostname` exists in the rootfs and has no sidecar record. What uid and gid does `stat` report, and what happens to mode?

**Check.** Uid 0 and gid 0. Kernel mode and type stay.

### 3. Bind versus rootfs

The guest stats `/proc/self` through a bind of host `/proc`, then stats `/etc/hostname` in the rootfs. Which result is patched?

**Check.** Only the rootfs path. The bind keeps the kernel owner.

### 4. Allowed setresuid

The phone allows `setresuid`. Why must the tracer still cancel it when `fake_root` is true?

**Check.** An allowed setter that reaches the kernel can change the tracee’s real credentials. D2 A updates only virtual creds.

### 5. Device run

**Needs an Android phone.** The guest binary is already in the repository.

```bash
cargo test -p graft --test device_fake_root -- --ignored --nocapture
```

The test installs the freestanding guest, writes a v1 sidecar that records `etc/hostname` as `0:0`, binds host `/proc`, sets `fake_root: true`, and runs two `PtraceBackend::exec` calls:

1. Print `getuid`, `stat` `/etc/hostname`, `chown` that file to uid 0, `stat` it again, `mknod` a character device, and `stat` that node. `getuid` must be 0. Both stats of `/etc/hostname` must show owner `0:0`. The device stat must show a character device.
2. Repeat containment: opening `/system/bin/sh` must observe `ENOENT` when that path is absent from the rootfs. `statfs` or `chown` of that same missing guest path must also observe `ENOENT`, never a host result.

**Check.** The test reports `1 passed`. Save the output. The uid check shows virtual identity. The `stat` and `chown` checks show sidecar ownership. The `mknod` check shows a recorded character device. The containment check shows that leftover path syscalls cannot name a host file.

## Scope

The host examples inspect credentials, sidecar lookup, and tests in this repository. They do not grant root and they do not change how the host kernel stores file owners. The native backend is a compatibility shim. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.
