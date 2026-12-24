# Image config and runtime spec

## What this feature is

The image config says how the image’s author expected the container to start: which program, which arguments, which environment, which working directory. The user can override those with flags. Graft merges the two into one **runtime spec**: a rootfs path, an argument vector, an environment, a cwd, bind mounts, and whether the guest should see uid 0.

The spec is data. A backend consumes it. `proot` and the native tracer are two ways to execute the same spec.

On `main`:

- `crates/oci-core/src/config.rs` is a stub. It will merge image config with CLI flags.
- `crates/runtime-api/src/lib.rs` already defines `BindMount`, `RuntimeSpec`, and `RuntimeBackend`. Nothing fills a spec or runs one yet.

Plan sections: 3 (the struct), 4.3 (runtime spec), and 2 (guest DNS and default binds). Backlog ids: `oci-runtime-spec`, and later `cli-run` / `cli-backend-select`.

## Where it lives

| Item | Location |
| --- | --- |
| Merge logic | `oci-core`, module `config` (stub) |
| Spec types | `runtime-api` (types present) |
| Plan | Sections 2, 3, and 4.3 |
| Status | Config stub. Spec structs exist. CLI does not build a spec. |

## Concepts

### Image config fields

The config blob is JSON. The fields Graft cares about for start-up are:

| Image field | Meaning |
| --- | --- |
| `Entrypoint` | The fixed program, if the author set one |
| `Cmd` | Default arguments |
| `Env` | `KEY=VALUE` strings |
| `WorkingDir` | Guest cwd, or empty |

The OCI merge rule used by common runners:

- If the user passes a command, that command replaces `Cmd`. `Entrypoint` stays in front unless the user also replaces the entrypoint.
- If the user passes no command, the process argv is `Entrypoint` followed by `Cmd`.
- `-e KEY=VALUE` adds or replaces one environment variable.
- `-w` replaces `WorkingDir`.
- `-v` adds a bind: a host path that appears at a guest path.

The plan says: merge image `Entrypoint`, `Cmd`, `Env`, and `WorkingDir` with `-e`, `-w`, `-v`, and a trailing command.

### The spec the backend sees

From the scaffold:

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

`rootfs` is a host path to the unpacked tree. `cwd` is a guest path. `entrypoint_argv` is the final argv, already merged. `meta_db` is the sidecar path when metadata must be remembered. `fake_root` asks the backend to present uid 0 inside the guest. See [fake root and sidecar metadata](fake-root-and-sidecar-metadata.md).

The scaffold trait returns `Result<i32, String>`. The plan’s sketch uses `anyhow::Result<i32>`. The CLI is the place for `anyhow`; libraries use `thiserror`. The trait’s job is the same either way: run this spec, return the guest exit code.

### Guest DNS is generated

Android does not provide a usable host `/etc/resolv.conf` for a Linux guest. Graft writes `$ROOTFS/etc/resolv.conf` and a minimal `$ROOTFS/etc/hosts` before start. The plan’s preference order for nameservers: Termux `$PREFIX/etc/resolv.conf` if the `resolv-conf` package installed it, then `getprop net.dns1` and `net.dns2`, then a documented fallback. The fallback addresses are a product choice in the plan’s open decisions.

The runner’s own pull uses Android DNS. The guest’s resolver uses the file Graft wrote. Those are two different paths.

### Default binds

Namespaces and `mount` are unavailable. A bind is a path translation the backend performs, plus making the host file reachable. Default binds in the plan:

- `/dev/null`, `/dev/zero`, `/dev/urandom`, and `/dev/random` if present
- the Termux pts used for stdio
- `/proc`, and a minimal `/sys`

Do not assume a full Linux `/dev`. User `-v` binds are added to this list.

### Environment cleaning

The guest environment must not inherit Termux hooks that belong to the host process. The plan says to clear `LD_PRELOAD`, `LD_LIBRARY_PATH`, and Termux-specific hook libraries. `termux-exec` is a bionic preload; a musl or glibc guest breaks if that preload leaks in. Image `Env` plus `-e` form the guest environment after that cleaning.

## Example you can run on a Linux host

Read a real image config after the registry lesson, or practice the merge with a local JSON file:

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
    cmd = list(user_cmd) if user_cmd is not None else list(cfg.get("Cmd") or [])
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

A minimal `resolv.conf` the guest can read:

```bash
printf 'nameserver 1.1.1.1\nnameserver 8.8.8.8\n' > /tmp/graft-resolv.conf
printf '127.0.0.1 localhost\n' > /tmp/graft-hosts
cat /tmp/graft-resolv.conf /tmp/graft-hosts
```

On the phone, Graft writes those files into the guest rootfs, choosing nameservers with the preference order above. The addresses here are only the plan’s documented fallback example.

Inspect the scaffold types:

```bash
# from a Graft checkout
sed -n '1,40p' crates/runtime-api/src/lib.rs
```

## Exercises

### 1. Merge argv

Image: `Entrypoint = ["python3"]`, `Cmd = ["-m", "http.server"]`. The user passes the trailing command `-c 'print(1)'`. The user command is `["-c", "print(1)"]`. The rule is: the user command replaces `Cmd`, and `Entrypoint` stays in front. What is argv?

**Check.** `["python3", "-c", "print(1)"]`. The image `Cmd` (`-m http.server`) is discarded. If the user passes no trailing command, argv is `["python3", "-m", "http.server"]`.

### 2. Environment override

Image `Env` contains `HOME=/root` and `LANG=C`. The user passes `-e HOME=/home/guest`. What is the merged map?

**Check.** `HOME=/home/guest`, `LANG=C`. A later `-e` replaces the same key.

### 3. cwd is a guest path

`RuntimeSpec.cwd` is `/root`. `RuntimeSpec.rootfs` is `/data/data/.../rootfs`. Which path does the guest process observe as its working directory after a correct start?

**Check.** The guest observes `/root`. The host directory is an implementation detail of the backend. `chdir` inside the guest must not require the guest to know the host path.

### 4. Why DNS is written into the rootfs

Name the file Graft writes, and one reason the guest cannot reuse Android’s normal name lookup unchanged.

**Check.** `$ROOTFS/etc/resolv.conf` (and `/etc/hosts`). A musl or glibc guest reads `resolv.conf`. Android does not provide that file in the form those libcs expect. The runner process can use bionic; the guest process inside the rootfs cannot rely on the host’s missing file.

### 5. Read the scaffold

What does `ProotBackend::exec` return today, and does `RuntimeSpec` exist as a real struct?

**Check.** `exec` returns `Err("backend-proot is a scaffold stub")`. `RuntimeSpec` is defined in `runtime-api` with the fields listed above. `config.rs` is still a stub, so nothing merges image JSON into that struct yet.

## Phone note

**Needs an Android phone** to read `getprop net.dns1` and to place `resolv.conf` inside a rootfs under Termux private storage. The merge logic itself is host-testable and should be unit-tested in `oci-core`.
