# Layer extract and whiteouts

## What this feature is

An image is a stack of layers. Each layer is a compressed tar archive. Graft decompresses each layer and unpacks it into one directory, the **rootfs**, in order from the bottom layer to the top. A later layer can add files, replace files, or hide files from earlier layers.

Hiding is done with **whiteouts**, not by rewriting the lower tar:

- `.wh.<name>` means “`<name>` is gone from this directory.”
- `.wh..wh..opq` means “this directory is opaque: hide every child that came from lower layers.”

Unpacking must stay inside the destination root. A layer is untrusted input. The plan requires containment by resolving paths, not by checking whether a string starts with the root path.

`crates/oci-core/src/extract.rs` unpacks stored gzip and zstd layers. Plan Section 4.2 is the spec. Backlog id: `oci-layer-extract`. Host tests cover whiteout order, opaque directories, a symlink that would escape the root, and a hard link that would escape the root. Layout and sidecar bytes: [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md).

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `oci-core`, module `extract` |
| Plan | Section 4.2 Extract and merge |
| Status | Implemented in `oci-core`. `graft run` calls it; there is no separate `graft extract` command. |
| Host tests | Yes. Extract must not depend on ptrace. |

## Concepts

### Tar entries are names plus types

A tar entry can be a regular file, a directory, a symlink, a hard link, or a device node. The name is a path relative to the archive root, such as `etc/hostname` or `bin/sh`.

Graft decompresses gzip or zstd first, then reads tar entries. The `tar` crate and `flate2` with the Rust backend are the planned libraries, so a phone build does not need a C zlib.

### Apply layers in order

Start with an empty directory. For each layer, bottom to top:

1. Apply whiteouts from this layer to the tree built so far.
2. Unpack this layer’s files on top.

Order matters. A file added in layer 1 and whiteout’d in layer 2 must be absent. The same file added again in layer 3 must be present. Applying every whiteout after every unpack, or unpacking in reverse, produces the wrong tree.

### Containment

For each entry, the extractor decides the destination path inside the rootfs:

1. Join the entry name to the destination root.
2. Normalize `.` and `..`.
3. Reject the entry if the normalized path is outside the root.
4. When creating parent directories, do not follow a symlink that leaves the root.

A string prefix check is not enough. `rootfs/../../outside` does not start with a naive prefix after join, and a symlink planted as `usr -> /some/other/place` can make a later write to `usr/passwd` land outside the tree even when the tar name `usr/passwd` looks relative. The extract rule is: resolve relative in-root parents (`bin -> usr/bin`) inside the destination, refuse an absolute parent symlink target, and never open that target as a host path.

Absolute symlink **targets** may be stored. Guests need links such as `/bin/sh -> /bin/busybox`. Extraction must not follow those targets as host paths. Following them at runtime is the backend’s job, and the backend resolves them in guest space. See [virtual filesystem and path resolution](virtual-filesystem-and-path-resolution.md).

Hard-link targets in the tar must name a file that already exists inside the root. A hard link to a path outside the root is rejected.

### Hard links on Android

A hard link is a second name for the same **inode**, the kernel object that holds a file's data location, owner, and mode. Both names see the same bytes, and `stat` reports the same inode number for each.

Android's SELinux policy for untrusted apps refuses the `link()` system call, so Termux usually gets `EACCES` (Permission denied). Other hosts may refuse with `EPERM` (Operation not permitted). When `fs::hard_link` fails with either error, Graft writes an independent copy of the target file and gives it the target's mode. Other errors still fail extract.

The copy has three precautions:

- It opens the target with `O_NOFOLLOW`, so the open fails instead of following a symlink. The flag's numeric value differs between x86_64 and aarch64, so the code takes it from `libc`.
- A file with mode `0o000` or `0o200` cannot be read even by its owner. Graft adds owner-read (`0o400`) just long enough to open it, then restores the original mode. The open file descriptor stays readable after that.
- Opening a FIFO for reading blocks until a writer appears. Graft does not open a FIFO target; it creates a new FIFO with `mkfifo`.

Graft does not use a symlink as the fallback. A symlink is a different kind of node and breaks when the original name is deleted or replaced.

### Whiteouts use the same containment rule

`.wh.passwd` in directory `etc` removes `etc/passwd` inside the root only. The whiteout file itself is not left in the guest tree as a visible file. An opaque marker clears prior children of that directory only. Neither operation may follow a symlink out of the tree. If `etc` is a symlink to somewhere outside the root, applying a whiteout through it must fail the extract.

### Metadata the app cannot apply

The unpacking process runs as the Termux app user. It can usually set permission bits it is allowed to set. It often cannot `chown` a file to uid 0, and it cannot create device nodes. The plan says:

- Apply mode bits the app UID is allowed to set.
- Record uid, gid, and mode in the **sidecar** for every created node, even when host `chown` succeeds (see [fake root and sidecar metadata](fake-root-and-sidecar-metadata.md)).
- Skip device nodes and record them.
- Skip xattrs that fail.

The materialized tree is one unpacked directory per image digest. A container receives a writable copy of that tree. Hard-link cloning is allowed on private storage only after a probe shows hard links work there; otherwise copy. Do not hard-link onto shared storage.

## Example you can run on a Linux host

This builds two tiny layers by hand and merges them, including a whiteout. It is a model of the rules, not Graft’s extractor.

```bash
rm -rf /tmp/graft-layers /tmp/graft-rootfs
mkdir -p /tmp/graft-layers/lower/etc /tmp/graft-layers/upper/etc /tmp/graft-rootfs

echo 'from-lower' > /tmp/graft-layers/lower/etc/hostname
echo 'keep-me'    > /tmp/graft-layers/lower/etc/motd
tar -C /tmp/graft-layers/lower -cf /tmp/graft-layers/lower.tar .

# Upper layer replaces hostname and hides motd.
echo 'from-upper' > /tmp/graft-layers/upper/etc/hostname
: > /tmp/graft-layers/upper/etc/.wh.motd
tar -C /tmp/graft-layers/upper -cf /tmp/graft-layers/upper.tar .

# Merge lower, then upper.
tar -C /tmp/graft-rootfs -xf /tmp/graft-layers/lower.tar
# Whiteout first, then unpack upper files. motd must disappear.
rm -f /tmp/graft-rootfs/etc/motd
tar -C /tmp/graft-rootfs -xf /tmp/graft-layers/upper.tar
rm -f /tmp/graft-rootfs/etc/.wh.motd

echo "hostname=$(cat /tmp/graft-rootfs/etc/hostname)"
if [ -e /tmp/graft-rootfs/etc/motd ]; then echo "motd still present"; else echo "motd hidden"; fi
ls -la /tmp/graft-rootfs/etc
```

Expected: `hostname=from-upper`, `motd hidden`, and no `.wh.motd` left in the rootfs.

A containment check you can run before trusting `tar -x`:

```bash
python3 - << 'PY'
import os
root = os.path.realpath("/tmp/graft-rootfs")

def contained(dest_root, entry_name):
    # Reject absolute names and any path that normalizes outside the root.
    if entry_name.startswith("/"):
        return False
    joined = os.path.normpath(os.path.join(dest_root, entry_name))
    return joined == dest_root or joined.startswith(dest_root + os.sep)

for name in ["etc/hostname", "../outside", "etc/../../outside", "/etc/passwd"]:
    print(name, "OK" if contained(root, name) else "REJECT")
PY
```

Expected: `etc/hostname` is OK. The other three are rejected. This check is still incomplete if a parent component is a symlink out of the root; the plan’s rule is to refuse that traversal when creating parents. Treat the Python snippet as the first half of the rule.

To see a symlink that must be stored but not followed during extract:

```bash
mkdir -p /tmp/graft-rootfs/bin
ln -s /bin/busybox /tmp/graft-rootfs/bin/sh
ls -l /tmp/graft-rootfs/bin/sh
# The link target is the guest path /bin/busybox. Extract must not open the host file /bin/busybox to "verify" it.
```

To see the difference between a hard link and the copy fallback, run this on a Linux host or in Termux:

```bash
d=$(mktemp -d)
echo hello > "$d/a"
chmod 750 "$d/a"
if ln "$d/a" "$d/b" 2>/dev/null; then
  echo "hard link created"
else
  echo "hard link refused, copying"
  cp "$d/a" "$d/b"
  chmod 750 "$d/b"
fi
ls -li "$d"
echo changed >> "$d/a"
echo "b now: $(cat "$d/b")"
rm -rf "$d"
```

Expected: with a hard link, `a` and `b` show the same inode number and `b` also contains `changed`. With the copy, the inode numbers differ, both modes are `-rwxr-x---`, and `b` still holds only `hello`.

This is the Rust check that decides whether to copy:

```rust
match fs::hard_link(&target, &dest) {
    Ok(()) => {}
    Err(err) if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) => {
        // write an independent copy of `target` at `dest`
    }
    Err(err) => return Err(err.into()),
}
```

## Exercises

### 1. Whiteout order

Layer A adds `etc/motd`. Layer B contains `.wh.motd`. Layer C adds `etc/motd` again. After a correct merge, does `etc/motd` exist?

**Check.** Yes. C is applied after B’s whiteout, so the file from C remains.

### 2. Opaque directory

Lower layers created `var/cache/a` and `var/cache/b`. The next layer contains `var/cache/.wh..wh..opq` and `var/cache/c`. Which names exist under `var/cache` after the merge?

**Check.** Only `c` (and the directory itself). The opaque marker hides `a` and `b`. The marker file is not left as a guest-visible name.

### 3. Reject escape by normalization

Using the Python function above, add a test for `etc/./hostname` and `foo/../etc/hostname`. Should both be accepted if they stay inside the root?

**Check.** Yes. `.` and an internal `..` that stays inside the root are normal. Rejection is for paths that leave the root, not for every `..`.

### 4. Symlink parent

Create `/tmp/graft-escape-root` and `/tmp/graft-outside`. Inside the root, make `usr` a symlink to `/tmp/graft-outside`. Then try to write `usr/passwd` with a normal shell redirection. Where did the file land? What must Graft’s extractor do if a tar layer does the same sequence?

**Check.** The shell write lands in `/tmp/graft-outside/passwd` because the shell follows the symlink. Graft’s extractor must fail the extract instead of writing outside the root. Clean up the practice directories afterward.

### 5. Read the extractor and the host tests

Open `crates/oci-core/src/extract.rs` and `crates/oci-core/tests/extract.rs`. Then read plan Section 4.2. List four unit tests the extractor must pass.

**Check.** The plan names whiteout order, opaque directories, symlink-escape extract, and hard-link escape. Digest mismatch belonged to pull. Config and env merge belong to the next lesson.

### 6. Hard-link fallback

A layer stores `bin/tool` with mode `0o200`, then a hard link `bin/tool2` pointing at `bin/tool`. On the phone, `link()` fails with `EACCES`. What does Graft do, what mode does each name have afterward, and what happens if `link()` had failed with `EXDEV` instead? Why would a symlink be a poor substitute?

**Check.** Graft adds owner-read to `bin/tool`, opens it with `O_NOFOLLOW`, restores `0o200`, and copies the bytes into a new `bin/tool2`. Both names end with mode `0o200` and different inodes. `EXDEV` fails extract. A symlink would change the node type and would dangle if `bin/tool` were later removed.

## Phone note

Host tests can prove containment and whiteout order with fixture tars. **Needs an Android phone** to confirm the unpacked tree can live on Termux private storage and that a later backend can execute a file from that tree. Do not unpack a rootfs onto `/sdcard`. The hard-link tests probe whether hard links work, so `cargo test -p oci-core --test extract` passes on both a Linux host and Termux.
