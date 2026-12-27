# Virtual filesystem and path resolution

## What this feature is

The guest believes its root is `/` and that `/etc/hostname` is a file in the image. On the host, that file lives under the rootfs directory, and some guest paths are **binds** to host files such as `/dev/null`. Before the kernel opens anything, Graft must turn a guest path into a host path.

That translation is the virtual filesystem policy. It canonicalizes the path in guest space: `.`, `..`, and symlinks, with a limit so a symlink loop fails with `ELOOP`. Bind mounts match by longest guest prefix. The result is a host path, written into the tracee’s scratch slot.

`crates/oci-core/src/vfs_policy.rs` implements extract-time containment: normalize tar names, resolve relative in-root symlink parents, and refuse absolute parent targets. Runtime bind matching, dirfd resolution, and guest `ELOOP` policy stay later features. The module stays free of ptrace so it can be unit-tested on a Linux host. Plan Section 5.2 is the runtime spec. The first native slice, `ptrace-path-slice`, translates absolute paths for a static binary. The fuller resolver, including dirfds, is `ptrace-vfs` and depends on [fd and cwd tracking](fd-and-cwd-tracking.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `oci-core`, module `vfs_policy` |
| Plan | Section 5.2 Path policy; Phase 2 milestones 2 and 5 |
| Status | Extract-time containment is implemented. Runtime bind matching and dirfd resolution remain later features. |
| Tests | Host unit tests. The tracer only consumes the host path the policy returns. |

## Concepts

### Guest space and host space

Keep two vocabularies separate:

- A **guest path** is what the program asked for: `/bin/sh`, `../etc/hostname`, `/dev/null`.
- A **host path** is what the kernel must open: `<rootfs>/bin/sh`, or the real `/dev/null` for a bind.

The guest must not see host paths in results that are supposed to be guest paths. `readlink` of a symlink, `getcwd`, and `/proc/self/exe` are translated back. That reverse step is **detranslation**.

### Canonicalize before matching binds

A guest path can contain `.` and `..` and can pass through symlinks. Matching binds on the raw string is wrong: `/dev/../dev/null` and `/dev/null` name the same guest file after normalization, and a symlink can land on a bind.

Resolution walks the path one component at a time:

1. Start at guest `/` for an absolute path, or at the guest directory the fd rules select for a relative path.
2. For each component, apply `.` (stay), `..` (parent, without climbing above guest `/` or above a bind root), or a name.
3. If the name is a symlink and this step is allowed to follow it, read the target. An absolute target restarts at guest `/`. A relative target continues from the symlink’s directory.
4. Stop with `ELOOP` after too many symlink follows.

`..` must not climb above a bind root or guest `/`. Otherwise a guest could walk out of the translated tree by spelling `../..`.

### Follow or not follow the last symlink

The resolver API has to say whether the final component is followed:

| Follow the last symlink | Do not follow |
| --- | --- |
| `openat` without `O_NOFOLLOW` | `lstat`, `readlink` |
| `chdir`, `stat` | `unlink`, `rename` |
| | `symlink` linkpath, `O_NOFOLLOW` |

`symlinkat`’s target string is guest data. Store it unchanged. Do not rewrite the text of the symlink to a host path; later resolution will interpret it in guest space.

Intermediate symlinks are followed during lookup, subject to the loop cap. The final-component rule applies to the last name only.

### Longest bind prefix

Binds are a list of `(guest prefix, host path)`. After canonicalization, choose the bind whose guest prefix is the longest match. `/dev/null` wins over a shorter `/dev` bind if both exist. The remainder of the guest path is appended to the bind’s host path.

If no bind matches, the host path is the rootfs joined with the guest path.

A guest absolute path that does not exist inside the rootfs, and is not a bind, must not open the host’s file of the same name. Phase 2 exit criteria say a static binary can open a file inside the rootfs and cannot open `/system/bin/sh` by an absolute guest path that is absent from the rootfs.

### Containment is shared with extract

Extract already refused to write outside the root. Runtime resolution is the same discipline applied to guest lookups. A symlink stored as `/bin/busybox` is resolved starting at guest `/`, which maps into the rootfs, not at the host’s `/bin/busybox`.

## Example you can run on a Linux host

A small resolver model. It follows symlinks with a loop cap and applies longest-prefix binds. It is a teaching sketch, not Graft’s code.

```bash
rm -rf /tmp/graft-vfs
mkdir -p /tmp/graft-vfs/root/etc /tmp/graft-vfs/root/bin /tmp/graft-vfs/hostdev
echo image-hostname > /tmp/graft-vfs/root/etc/hostname
ln -s /etc/hostname /tmp/graft-vfs/root/etc/hostname.link
ln -s missing /tmp/graft-vfs/root/etc/dangling
echo host-null > /tmp/graft-vfs/hostdev/null

python3 - << 'PY'
import os

ROOT = "/tmp/graft-vfs/root"
BINDS = [("/dev/null", "/tmp/graft-vfs/hostdev/null")]
MAX_LINKS = 8

def guest_join(base, name):
    if name.startswith("/"):
        return os.path.normpath(name)
    return os.path.normpath(os.path.join(base, name))

def resolve(guest_path, follow_last):
    # Walk in guest space. Symlink targets are read from the rootfs model.
    pending = guest_path
    current_dir = "/"
    links = 0
    parts = [p for p in guest_path.split("/") if p not in ("", ".")]
    # Rebuild by walking; handle absolute start.
    stack_base = "/" if guest_path.startswith("/") else "/"
    # Simpler iterative walk:
    todo = []
    if guest_path.startswith("/"):
        walk_from = "/"
        todo = [p for p in guest_path.split("/") if p]
    else:
        walk_from = "/"
        todo = [p for p in guest_path.split("/") if p]
    guest = walk_from
    i = 0
    comps = todo
    while i < len(comps):
        name = comps[i]
        last = i == len(comps) - 1
        if name == "..":
            guest = os.path.dirname(guest.rstrip("/")) or "/"
            if not guest.startswith("/"):
                guest = "/"
            i += 1
            continue
        candidate = guest.rstrip("/") + "/" + name
        # Map candidate to the model rootfs for symlink reads, unless a bind matches exactly later.
        host_for_read = ROOT + candidate
        if os.path.islink(host_for_read) and (follow_last or not last):
            links += 1
            if links > MAX_LINKS:
                raise RuntimeError("ELOOP")
            target = os.readlink(host_for_read)
            if target.startswith("/"):
                guest = "/"
                rest = [p for p in target.split("/") if p] + comps[i+1:]
            else:
                rest = [p for p in target.split("/") if p] + comps[i+1:]
            comps = rest
            i = 0
            continue
        guest = candidate
        i += 1
    # Longest bind prefix.
    best = None
    for gprefix, hpath in BINDS:
        if guest == gprefix or guest.startswith(gprefix.rstrip("/") + "/"):
            if best is None or len(gprefix) > len(best[0]):
                best = (gprefix, hpath)
    if best:
        rest = guest[len(best[0]):]
        host = best[1] + rest
    else:
        host = ROOT + guest
    return guest, host

for path, follow in [("/etc/hostname", True), ("/etc/hostname.link", True),
                     ("/etc/../etc/hostname", True), ("/dev/null", True),
                     ("/etc/hostname.link", False)]:
    print(path, "follow" if follow else "nofollow", "->", resolve(path, follow))
PY
```

Expected:

- `/etc/hostname` maps under `/tmp/graft-vfs/root/etc/hostname`.
- `/etc/hostname.link` with follow maps to the same host file as `/etc/hostname`.
- `/etc/../etc/hostname` normalizes to the hostname file.
- `/dev/null` maps to the bind host path, not to `<root>/dev/null`.
- `/etc/hostname.link` without follow stays the symlink path itself, which is what `lstat` and `readlink` need.

Also try the loop cap yourself:

```bash
ln -s loop-b /tmp/graft-vfs/root/etc/loop-a
ln -s loop-a /tmp/graft-vfs/root/etc/loop-b
# Resolving /etc/loop-a with follow must stop with ELOOP rather than spinning.
```

You can call the Python `resolve` on `/etc/loop-a` after adding those links. It should raise `ELOOP`.

## Exercises

### 1. Host join

Rootfs is `/data/root`. Guest opens `/etc/hostname`. No bind matches. What host path should the kernel receive?

**Check.** `/data/root/etc/hostname`.

### 2. Longest prefix

Binds: `/dev` → `/host/dev`, and `/dev/null` → `/host/null`. Guest path `/dev/null`. Which bind wins?

**Check.** `/dev/null`, because it is the longer prefix.

### 3. Final symlink

The guest calls `readlink("/etc/hostname.link")`. Should the resolver follow the last symlink before answering?

**Check.** No. `readlink` returns the symlink’s target text. Following it would answer about the wrong inode. The target text is guest data and, if it is a host path that must be shown to the guest, it is detranslated separately when the plan says so (especially `/proc/self/exe` and `/proc/self/fd/*`).

### 4. Dot-dot at the root

Guest cwd is `/`. The process opens `../../etc/hostname`. After clamping `..` at guest `/`, what guest path remains, and may the lookup escape the rootfs?

**Check.** `..` at `/` stays at `/`. The path becomes `/etc/hostname`. It must not become a host path outside the rootfs.

### 5. Read the stub

What does `vfs_policy.rs` contain on `main`, and why is it in `oci-core` rather than `backend-ptrace`?

**Check.** It is a stub comment. Path canonicalization and bind matching are host-testable and must stay free of ptrace. The tracer writes the resulting host path into scratch memory; it does not own the policy.

## Phone note

Unit tests with a fixture rootfs run on the host. **Needs an Android phone** for the Phase 2 check that a static guest can open a rootfs file and cannot open a host path that the guest root does not contain. The guest binary for that check is `linux/arm64`.
