# Image config and runtime spec

## What this feature is

The image config says how the image’s author expected the container to start: which program, which arguments, which environment, which working directory. The user can override those with flags. Graft merges the two into one **runtime spec**: a rootfs path, an argument vector, an environment, a cwd, bind mounts, and whether the guest should see uid 0.

The spec is data. A backend consumes it. `proot` and the native tracer are two ways to execute the same spec.

On `main`:

- `crates/oci-core/src/config.rs` loads the stored image config and merges it with run overrides.
- `crates/oci-core/src/container.rs` copies the image into a per-container directory, writes the guest DNS files, and builds the bind list.
- `crates/cli/src/spec.rs` maps the result onto `runtime_api::RuntimeSpec`. `graft run` calls it before starting the backend.
- `crates/runtime-api/src/lib.rs` defines `BindMount`, `RuntimeSpec`, and `RuntimeBackend`. `backend-proot` runs a spec.

Plan sections: 3 (the struct), 4.3 (runtime spec), and 2 (guest DNS and default binds). Backlog ids: `oci-runtime-spec`, `cli-run`, and later `cli-backend-select`. Locked choices: [docs/decisions/003-oci-runtime-spec.md](../decisions/003-oci-runtime-spec.md).

## Where it lives

| Item | Location |
| --- | --- |
| Merge logic | `oci-core`, module `config` |
| Container copy, DNS, binds | `oci-core`, module `container` |
| Spec types | `runtime-api` (types present) |
| Mapping | `graft`, `to_runtime_spec` in `crates/cli/src/spec.rs` |
| Plan | Sections 2, 3, and 4.3 |
| Status | Implemented. `graft run` parses `-e`, `-w`, `-v`, and the trailing command and runs the prepared container with `proot`. |
| Host tests | `crates/oci-core/tests/config.rs` and the unit test in `crates/cli/src/spec.rs` |

## Concepts

### Image config fields

The config blob is JSON. The fields Graft cares about for start-up are:

| Image field | Meaning |
| --- | --- |
| `Entrypoint` | The fixed program, if the author set one |
| `Cmd` | Default arguments |
| `Env` | `KEY=VALUE` strings |
| `WorkingDir` | Guest cwd, or empty |

The manifest blob names the config blob in `config.digest`. `load_image_config` reads the manifest from the store, follows that digest, and parses the config. Because both blobs are already on disk, this works after Graft restarts.

A missing or `null` field means empty. A field of the wrong type, such as `"Cmd": "sh"`, is an `Error::Config`. Other fields such as `User` or `ExposedPorts` are ignored.

### Merge rules

`merge_config(&image, &options)` is a pure function: it reads no files and no environment variables, and returns `argv`, `env`, and `cwd`.

- If the user passes a command, that command replaces `Cmd`. `Entrypoint` stays in front.
- If the user passes no command, the process argv is `Entrypoint` followed by `Cmd`.
- `-e KEY=VALUE` adds or replaces one environment variable. The key keeps its first position.
- `-w` replaces `WorkingDir`. With neither, cwd is `/`.
- `-v` adds a bind: a host path that appears at a guest path.

argv is a list of separate strings, which is what `execve` receives. Graft never splits an argument on spaces or expands `$VARS`. A shell does that before it calls a program.

`RunOptions` implements `Default` by hand so that `fake_root` starts as `true`. A derived `Default` would have set every `bool` to `false`.

### The spec the backend sees

From `runtime-api`:

```rust
pub struct BindMount {
    pub host: PathBuf,
    pub guest: String,
}

pub struct RuntimeSpec {
    pub rootfs: PathBuf,
    pub entrypoint_argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: String,
    pub binds: Vec<BindMount>,
    pub fake_root: bool,
    pub meta_db: Option<PathBuf>,
}
```

`rootfs` is a host path to the container’s copy of the image. `cwd` is a guest path. `entrypoint_argv` is the final argv, already merged. `meta_db` is the container’s sidecar path. `fake_root` asks the backend to present uid 0 inside the guest. See [fake root and sidecar metadata](fake-root-and-sidecar-metadata.md).

`oci-core` returns its own `PreparedContainer` with the same fields plus `id`, `dir`, and `manifest_digest`. The CLI copies them across in `to_runtime_spec`. That keeps `oci-core` and `runtime-api` independent of each other.

The trait returns `Result<i32, String>`. The plan’s sketch uses `anyhow::Result<i32>`. The CLI is the place for `anyhow`; libraries use `thiserror`. The trait’s job is the same either way: run this spec, return the guest exit code.

### One copy per container

The unpacked image at `<store>/images/sha256/<manifest-hex>/` is shared. Each container gets its own `<store>/containers/<id>/{rootfs,meta}`.

On Linux a file name points at an **inode**, which holds the bytes’ location, the owner, and the mode. A hard link is a second name for the same inode. If a container file were hard-linked to the image, writing to it would change the image. So every file is a new inode with copied bytes. Hard links that already exist inside the image are recreated between the copied files, tracked by `(device, inode)`.

The copy walks with `symlink_metadata`, which describes a symlink itself. Symlinks are recreated with the same target and never followed.

Preparation builds the copy under `<store>/tmp/` and then renames it into `containers/`. A rename on one filesystem is atomic, so a half-built container is never visible there.

### Guest DNS is generated

Android does not provide a usable host `/etc/resolv.conf` for a Linux guest. Graft writes `etc/resolv.conf` and a minimal `etc/hosts` into the container copy before start. The first source with a valid address wins:

1. Termux `$PREFIX/etc/resolv.conf`, if the `resolv-conf` package installed it.
2. `getprop net.dns1` and `net.dns2`.
3. The fallback `1.1.1.1` and `8.8.8.8`, overridable with `RunOptions.fallback_dns` or `GRAFT_DNS_FALLBACK`.

Addresses are checked with `std::net::IpAddr`, duplicates are dropped, and at most three are kept.

The runner’s own pull uses Android DNS. The guest’s resolver uses the file Graft wrote. Those are two different paths.

Images sometimes ship `etc/resolv.conf` as a symlink. Opening that path for writing would follow the link. Graft unlinks the old node and creates a new file with `create_new(true)`, which is `O_CREAT | O_EXCL` and fails if anything already exists at that name.

### Default binds

Namespaces and `mount` are unavailable. A bind is a path translation the backend performs, plus making the host file reachable. Default binds, in order:

- `/dev/null`, `/dev/zero`, `/dev/urandom`, and `/dev/random` if present
- the pts used for stdio, found with `readlink /proc/self/fd/0` through `2`
- `/proc` and `/sys`

Do not assume a full Linux `/dev`. User `-v` binds are added to this list. A user bind with the same guest path replaces the default.

### Environment cleaning

The guest environment must not inherit Termux hooks that belong to the host process. `termux-exec` is a bionic preload; a musl or glibc guest breaks if that preload leaks in. Graft builds the guest environment only from image `Env` and the overrides, and fills in `PATH` and `HOME` when they are missing. An `LD_LIBRARY_PATH` that the image sets itself is kept.

### Injecting the host for tests

`HostContext` holds the facts that normally come from the machine: the Termux file, Android properties, the device root, stdio ttys, and `GRAFT_DNS_FALLBACK`. Production calls `HostContext::from_process()`. Tests fill in the struct, so they behave the same on any Linux host.

## Example you can run on a Linux host

Run the implementation’s tests from a Graft checkout:

```bash
cargo test -p oci-core --test config
cargo test -p oci-core --test config fallback_dns_and_overrides
cargo test -p graft spec
```

Practice the merge with a local JSON file:

```bash
cat > /tmp/graft-config.json << 'EOF'
{
  "config": {
    "Entrypoint": ["/bin/sh"],
    "Cmd": ["-c", "echo from-image"],
    "Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root"],
    "WorkingDir": "/root"
  }
}
EOF

python3 - << 'PY'
import json
cfg = json.load(open("/tmp/graft-config.json"))["config"]

def merge(cfg, user_cmd, env_flags, workdir_flag):
    entry = list(cfg.get("Entrypoint") or [])
    cmd = list(user_cmd) if user_cmd else list(cfg.get("Cmd") or [])
    argv = entry + cmd
    env = {}
    for item in cfg.get("Env") or []:
        k, _, v = item.partition("=")
        env[k] = v
    for item in env_flags:
        k, _, v = item.partition("=")
        env[k] = v
    cwd = workdir_flag if workdir_flag is not None else (cfg.get("WorkingDir") or "/")
    return argv, env, cwd

print("image default:", merge(cfg, None, [], None))
print("user command:", merge(cfg, ["-c", "echo from-user"], ["HOME=/tmp"], "/"))
PY
```

Expected shape:

- Default argv is `/bin/sh -c echo from-image`, cwd `/root`.
- With a user command and flags, argv is `/bin/sh -c echo from-user`, `HOME` is `/tmp`, cwd is `/`.

The files Graft writes when no host source has a nameserver:

```bash
printf 'nameserver 1.1.1.1\nnameserver 8.8.8.8\n' > /tmp/graft-resolv.conf
printf '127.0.0.1 localhost\n::1 localhost ip6-localhost ip6-loopback\n' > /tmp/graft-hosts
cat /tmp/graft-resolv.conf /tmp/graft-hosts
```

Compare a hard link with a copy:

```bash
rm -rf /tmp/graft-copy && mkdir /tmp/graft-copy && cd /tmp/graft-copy
echo image > image
ln image linked
cp image copied
ls -i image linked copied
printf X | dd of=linked conv=notrunc status=none
cat image copied
cd - >/dev/null
```

Expected: `image` and `linked` share an inode number, `image` now reads `Xmage`, and `copied` still reads `image`.

See what stdio points at, the same way `HostContext::from_process()` does:

```bash
readlink /proc/self/fd/0
echo hi | sh -c 'readlink /proc/self/fd/0'
```

In a terminal the first line is usually `/dev/pts/<n>`. The second is `pipe:[...]`, which adds no bind.

Inspect the mapping:

```bash
# from a Graft checkout
sed -n '1,25p' crates/cli/src/spec.rs
```

## Exercises

### 1. Merge argv

Image: `Entrypoint = ["python3"]`, `Cmd = ["-m", "http.server"]`. The user passes the trailing command `-c 'print(1)'`. The user command is `["-c", "print(1)"]`. The rule is: the user command replaces `Cmd`, and `Entrypoint` stays in front. What is argv?

**Check.** `["python3", "-c", "print(1)"]`. The image `Cmd` (`-m http.server`) is discarded. If the user passes no trailing command, argv is `["python3", "-m", "http.server"]`. See `user_command_replaces_cmd` in `crates/oci-core/tests/config.rs`.

### 2. Environment override

Image `Env` contains `HOME=/root` and `LANG=C`. The user passes `-e HOME=/home/guest`. What is the merged list, in order?

**Check.** `HOME=/home/guest`, `LANG=C`, then the default `PATH`. `HOME` stays first because an override replaces the value in place. `PATH` is appended because neither side set it.

### 3. cwd is a guest path

`RuntimeSpec.cwd` is `/root`. `RuntimeSpec.rootfs` is `/data/data/.../rootfs`. Which path does the guest process observe as its working directory after a correct start? What does `merge_config` return for the overrides `/a/../b` and `/..`?

**Check.** The guest observes `/root`. The host directory is an implementation detail of the backend. `/a/../b` becomes `/b`, and `/..` is an `Error::Config` because it climbs above the guest root.

### 4. Why DNS is written into the rootfs

Name the file Graft writes, and one reason the guest cannot reuse Android’s normal name lookup unchanged.

**Check.** `etc/resolv.conf` (and `etc/hosts`) in the container copy. A musl or glibc guest reads `resolv.conf`. Android does not provide that file in the form those libcs expect. The runner process can use bionic; the guest process inside the rootfs cannot rely on the host’s missing file.

### 5. DNS source order

`GRAFT_DNS_FALLBACK=9.9.9.9` is set, there is no Termux file, and `getprop net.dns1` returns `192.0.2.2`. What does the guest `resolv.conf` contain?

**Check.** Only `nameserver 192.0.2.2`. Sources are not mixed, and the override replaces only the fallback. Read `build_resolv_conf` in `crates/oci-core/src/container.rs`.

### 6. Replace a symlink safely

```bash
rm -rf /tmp/graft-link && mkdir /tmp/graft-link
echo outside > /tmp/graft-link/outside
ln -s /tmp/graft-link/outside /tmp/graft-link/resolv.conf
echo changed > /tmp/graft-link/resolv.conf
cat /tmp/graft-link/outside
```

What happened, and how does Graft avoid it?

**Check.** The shell followed the symlink and overwrote `outside`. Graft calls `remove_node`, which unlinks the symlink itself, and then opens a new file with `create_new(true)`. The test `symlinked_resolv_conf_is_replaced` checks this.

### 7. Read-only directories

An image has `etc` with mode `0o555`. Why can a normal user not create `etc/resolv.conf` there, and what does `WritableDir` in `container.rs` do?

**Check.** Creating a name in a directory needs write and execute permission on that directory. `WritableDir` adds owner write and execute, and restores the original mode afterward. Its `Drop` implementation restores the mode even when an error returns early.

### 8. Crate boundaries

Run `cargo tree -p oci-core --depth 1` and `cargo tree -p runtime-api`. Where do the two meet?

**Check.** Neither depends on the other. `crates/cli/src/spec.rs` depends on both and maps `PreparedContainer` onto `RuntimeSpec`, turning `meta_db` into `Some(path)`. `ProotBackend::exec` runs that spec with Termux `proot`.

## Phone note

**Needs an Android phone** to read a real `$PREFIX/etc/resolv.conf` and `getprop net.dns1`, and to check that the stdio pts bind works under Termux. Merge, copy, DNS selection, and binds are covered by the host tests in `oci-core`.
