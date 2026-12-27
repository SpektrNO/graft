# Content-addressable store

## What this feature is

After a blob is downloaded and its digest matches, Graft keeps the bytes under a name taken from that digest. The same layer downloaded twice occupies one file. A tag can move; the bytes for `sha256:abc…` do not.

This is a **content-addressable store**: the address of an object is a hash of its content. Git objects and OCI blobs use the same idea.

`crates/oci-core/src/store.rs` implements the layout in plan Section 4.1: stream to a temp file, hash while streaming, rename into `blobs/sha256/<hex>`. The default store root is `~/.local/share/graft`, overridden by `GRAFT_STORE`. `/sdcard` is the wrong place: it is often `noexec`, and it is not app-private.

The store module is part of `oci-registry-pull` and is reused by extract. There is no separate backlog row named “store”; the registry feature owns the blob directory, and extract reads layers from it.

## Where it lives

| Item | Location |
| --- | --- |
| Crate | `oci-core`, module `store` |
| Plan | Section 4.1 (rename into `blobs/sha256/<hex>`); Section 2 (store location) |
| Status | Implemented. Extract reads compressed layers from `blobs/sha256/` and writes `<store>/images/sha256/<manifest-hex>/{rootfs,meta}`. |

## Concepts

### Digest as filename

SHA-256 maps any byte string to 32 bytes, written as 64 hex characters. Two different files are extraordinarily unlikely to share a digest. Graft can therefore:

1. Compute the digest of the bytes it received.
2. Compare that digest with the name the manifest promised.
3. Store the file at `blobs/sha256/<hex>` if they match.

The `sha256:` prefix is the algorithm name. The filename uses the hex only, inside a directory named for the algorithm, so a future algorithm would get its own directory.

### Atomic rename

Writing directly to the final path is unsafe if the process dies halfway: a later run might treat a partial file as a complete blob. The usual pattern is:

1. Write all bytes to a temporary file in the same filesystem.
2. `fsync` if durability matters.
3. `rename` the temporary file to `blobs/sha256/<hex>`.

`rename` within one filesystem replaces the directory entry in one step. Readers see either the old name or the complete new file. The temporary file and the final path must be on the same filesystem; `rename` across filesystems fails.

### Hash while streaming

A layer can be large. Holding the whole blob in memory is unnecessary. Read a chunk, write the chunk, and feed the same chunk to the hasher. At the end, the hasher’s output is the digest of exactly the bytes that were written.

In Rust, `sha2::Sha256` implements the digest trait: `update` for each chunk, `finalize` at the end. The plan picks `sha2` for this.

### What the store does not do

The store keeps compressed layer blobs and config blobs. Pull does not unpack them. Unpacking is [layer extract and whiteouts](layer-extract-and-whiteouts.md). The store also does not decide which layers an image needs; the manifest does.

## Example you can run on a Linux host

```bash
mkdir -p /tmp/graft-store/blobs/sha256 /tmp/graft-store/tmp
printf 'hello graft\n' > /tmp/graft-store/tmp/incoming
DIGEST=$(sha256sum /tmp/graft-store/tmp/incoming | awk '{print $1}')
echo "digest $DIGEST"
# Pretend the manifest asked for this digest.
EXPECTED=$DIGEST
ACTUAL=$(sha256sum /tmp/graft-store/tmp/incoming | awk '{print $1}')
if [ "$ACTUAL" != "$EXPECTED" ]; then echo "reject"; exit 1; fi
mv /tmp/graft-store/tmp/incoming "/tmp/graft-store/blobs/sha256/$DIGEST"
ls -l /tmp/graft-store/blobs/sha256
sha256sum "/tmp/graft-store/blobs/sha256/$DIGEST"
```

The file’s name is its digest. Run the same steps again with the same bytes: the destination path is identical, so a second download can be skipped once the file is already present and its hash still matches.

A short Rust version of “hash while copying”:

```rust
use std::env;
use std::fs::File;
use std::io::{Read, Write};

// rustc needs the sha2 crate for a real build. This sketch shows the loop.
// For a host exercise without extra crates, use sha256sum as above,
// or: python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' FILE

fn copy_and_count(mut input: File, mut output: File) -> std::io::Result<u64> {
    let mut buf = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 { break; }
        output.write_all(&buf[..n])?;
        total += n as u64;
    }
    Ok(total)
}

fn main() {
    let path = env::args().nth(1).expect("path");
    let input = File::open(&path).unwrap();
    let output = File::create("/tmp/graft-store-copy").unwrap();
    let n = copy_and_count(input, output).unwrap();
    println!("copied {n} bytes");
}
```

Save that as `/tmp/copy_count.rs`, run `rustc /tmp/copy_count.rs -o /tmp/copy_count && /tmp/copy_count /tmp/graft-store/blobs/sha256/*`. The loop is the shape of a streaming pull. The missing piece in a real store is updating SHA-256 on each `buf[..n]` before the write is considered part of the blob.

Python one-liner for the digest:

```bash
python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' /tmp/graft-store/blobs/sha256/*
```

## Exercises

### 1. Same bytes, same name

Store `hello graft\n` twice using the shell recipe. How many files should `blobs/sha256` contain?

**Check.** One file. The second store computes the same digest and finds the path already present.

### 2. One byte changes the address

Append one byte to a copy of the file and hash it. Does the hex string share a long prefix with the original?

**Check.** The new digest is different. SHA-256 does not preserve prefixes when the input changes. Do not use “starts with the same characters” as an identity check; compare the full digest.

### 3. Reject before rename

Write a small script: hash a temp file, compare with an expected digest passed as an argument, and `mv` only on match. Run it once with the correct digest and once with a wrong digest. After the wrong run, the temp file must still exist and `blobs/sha256` must be unchanged.

**Check.** Match: temp file is gone and the blob path exists. Mismatch: script exits non-zero, temp file remains, blob directory has no new file.

### 4. Same filesystem

Explain why the temp file should be created under the store directory (for example `store/tmp`) rather than under `/tmp` on a machine where `/tmp` is a different filesystem.

**Check.** `rename` cannot move a file across filesystems. A temp file beside the blob directory can be renamed into `blobs/sha256`. A temp file on another mount would need a copy, which reopens the partial-file problem unless the copy is itself done via temp-and-rename.

### 5. Read the store

What does `Store::ingest` do when the computed digest does not match the expected digest?

**Check.** It returns a digest-mismatch error, deletes the temp file, and does not rename anything into `blobs/sha256/`.

## Phone note

**Needs an Android phone** to confirm the real store path: app-private storage, enough free space for layers, and a filesystem that allows the runner to execute unpacked binaries later. Hard-link cloning of an unpacked tree is allowed only after a probe shows hard links work on that private filesystem. Shared storage is not a substitute.
