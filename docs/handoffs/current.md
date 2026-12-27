# Handoff: Merge image config into a runtime spec with guest DNS files and default binds

**Status:** done  
**Created:** 2026-12-27  
**Design agent:** spec complete  
**Developer agent:** complete

The parent issue currently points Spec at `README.md`. The implementable contract is this handoff, plus the design sources named below. `crates/oci-core/src/config.rs` and `container.rs` now merge image config and prepare containers. `runtime-api` defines `BindMount`, `RuntimeSpec`, and `RuntimeBackend`, and no backend runs a spec yet.

All decisions for this feature are in **Locked decisions**. The user accepted the fallback DNS resolver and the container copy strategy on 2026-12-27, so no open decisions remain.

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `oci-runtime-spec` |
| Parent issue | #24 — https://github.com/SpektrNO/graft/issues/24 |
| Open tasks | Implementation complete. `spec` (#25), `oci` (#26), `runtime` (#27), `backend` (#28), `cli` (#29), `verify` (#30), and `docs` (#31) remain open because this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`). Close #25–#31 when a writer token is available. Parent #24 stays open until the PR merges. |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

`spec` is #25. The spec work is complete, but #25 remains open: this environment’s GitHub token cannot write to issues (`Resource not accessible by integration`), so neither the `status/in-progress` label nor the close could be applied. Close #25 when a writer token is available. Never close parent #24.

`create-feature-issues.sh` always emits `runtime`, `backend`, and `cli` tasks. This feature’s real code belongs in `oci-core`, with one small mapping function in `cli`. See **Layer ownership** below.

## Intent

After this feature, Graft can turn an extracted image and a set of run overrides into a prepared per-container rootfs and a complete `RuntimeSpec`: merged argv, environment, and cwd; generated guest `resolv.conf` and `hosts`; and default plus user binds. Running that spec stays with `proot-backend` and `cli-run`.

## Goal

Give Graft the third Phase 1 slice: the data a backend needs to start one container, built from the stored image config without changing the shared image tree.

## Scope

In scope for this feature:

- Read the image config blob already stored by pull. Reload `config.digest` from the stored manifest blob so preparation works after a process restart. Do not contact the registry.
- Merge image `Entrypoint`, `Cmd`, `Env`, and `WorkingDir` with library-level overrides that correspond to `-e`, `-w`, `-v`, and a trailing command.
- Create one writable per-container copy of the image rootfs and of its sidecar under the store.
- Write guest `/etc/resolv.conf` and `/etc/hosts` into that copy only.
- Build the default bind list and append user binds.
- Set `fake_root` and `meta_db` on the resulting spec.
- Map the `oci-core` result onto `runtime_api::RuntimeSpec` in the `graft` crate.
- Host-testable `oci-core`: no ptrace. Library errors use `thiserror`.

Design sources:

- [docs/feature-backlog.md](../feature-backlog.md) row `oci-runtime-spec`
- [docs/oci-android-runner-plan.md](../oci-android-runner-plan.md) — Sections 2, 3, 4.2 (last paragraph), 4.3, 4.4, Phase 1 exit, Open decisions #3
- [docs/learn/image-config-and-runtime-spec.md](../learn/image-config-and-runtime-spec.md)
- [docs/learn/cargo-workspace-and-crate-boundaries.md](../learn/cargo-workspace-and-crate-boundaries.md)
- [docs/learn/graft-cli-and-runtime-backend.md](../learn/graft-cli-and-runtime-backend.md)
- [docs/learn/proot-backend.md](../learn/proot-backend.md)
- [docs/learn/fake-root-and-sidecar-metadata.md](../learn/fake-root-and-sidecar-metadata.md)
- [docs/decisions/001-oci-registry-pull.md](../decisions/001-oci-registry-pull.md) and [docs/decisions/002-oci-layer-extract.md](../decisions/002-oci-layer-extract.md)
- [docs/handoffs/archive/2026-12-26-oci-layer-extract.md](archive/2026-12-26-oci-layer-extract.md)
- [README.md](../../README.md), [CONTRIBUTING.md](../../CONTRIBUTING.md)

## Non-goals

- Pulling or extracting images. The caller passes an existing `ExtractResult`.
- Invoking `proot` or the native tracer (`proot-backend`, Phase 2).
- New `graft` flags or a working `graft run` (`cli-run`).
- Runtime bind matching, dirfd resolution, and guest `ELOOP` policy (`ptrace-path-slice`, `ptrace-vfs`).
- Fake-root credential presentation, sidecar `stat` patching, and a per-bind `fake_root` marker (`ptrace-fake-root`).
- Image `User`, `Volumes`, `ExposedPorts`, `Labels`, `StopSignal`, and health checks. They are ignored.
- An `--entrypoint` override, `--env-file`, `-u`, `--hostname`, and read-only bind options.
- Synthetic `/proc` or `/sys` files such as a fake `/proc/stat`.
- Container listing, restart, or persistence across runs.
- Describing Graft as a security sandbox. Preparation keeps writes inside the container copy; it does not isolate a guest.
- Marking the backlog ✅ during spec.

## Locked decisions

Items 1–11 follow from the design sources. The user accepted items 12 and 13 on 2026-12-27. Implement them as written.

1. **argv precedence.** `entrypoint_argv` is image `Entrypoint` followed by the user’s trailing command when one is given, otherwise image `Entrypoint` followed by image `Cmd`. A user command replaces `Cmd` entirely and keeps `Entrypoint` in front.
2. **env precedence.** The guest environment is image `Env`, then each `-e KEY=VALUE` in order. A later value for the same key replaces the earlier one. The host process environment is never inherited, which is how `LD_PRELOAD`, `LD_LIBRARY_PATH`, and Termux hook libraries stay out of the guest.
3. **cwd precedence.** `-w` wins over image `WorkingDir`. When neither is set, cwd is `/`. cwd is always a guest path.
4. **DNS source order.** Use `$PREFIX/etc/resolv.conf`, then `getprop net.dns1` and `net.dns2`, then the fallback in item 12. Also write a minimal `/etc/hosts`.
5. **Default bind set.** `/dev/null`, `/dev/zero`, `/dev/urandom`, `/dev/random` if present, the Termux pts used for stdio, `/proc`, and a minimal `/sys`. No full `/dev` bind. User `-v` binds are added to this list.
6. **Per-container writable copy.** Each container gets its own copy of the image tree under the private store (plan 4.2). `oci-core` creates that copy and writes the DNS files into it. `RuntimeSpec.rootfs` and `RuntimeSpec.meta_db` point at the container copy. The shared `images/sha256/<manifest-hex>/{rootfs,meta}` stays unchanged. This supersedes the ADR 002 Consequences sentence that suggested pointing `RuntimeSpec.rootfs` at the shared image rootfs.
7. **Sidecar copy.** The container’s `meta` is an independent byte copy of the image sidecar in the same v1 format. It is never a hard link, because Phase 2 updates the sidecar at runtime.
8. **Who builds `RuntimeSpec`.** `oci-core` does the merge and preparation and returns a neutral result. The `graft` crate maps that result field for field onto `runtime_api::RuntimeSpec`. `oci-core` does not depend on `runtime-api`, and `runtime-api` does not depend on `oci-core`.
9. **CLI surface.** Library-only. Overrides are Rust inputs. `graft` gains no flags in this feature; `cli-run` parses `-e`, `-w`, `-v`, and the trailing command.
10. **`fake_root` default.** `true`, matching plan 4.4’s `proot -0` and the `apk add` exit criterion. The library input can turn it off.
11. **`RuntimeSpec` shape.** `BindMount`, `RuntimeSpec`, and `RuntimeBackend` keep their current fields and signatures.
12. **Fallback DNS resolver.** The default fallback is `1.1.1.1` and `8.8.8.8`, in that order. `RunOptions.fallback_dns` overrides it; otherwise the `GRAFT_DNS_FALLBACK` environment variable (comma-separated IP addresses) overrides it. The override replaces only the fallback, so the Termux and Android sources still come first. An environment variable matches the existing `GRAFT_STORE` pattern, since Graft has no config file. This answers plan Open decisions #3.
13. **Container copy strategy.** Every file is an independent byte copy. Never hard-link a container file to the shared image. Guest writes therefore cannot reach the shared image, at the cost of one extra copy of the image on disk per container. Hard links that exist inside the image are preserved only between files of the same container copy.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | A caller asks `oci-core` to prepare one container from an already-extracted image. Host tests call the library with fixture manifests, config blobs, and extracted trees in a temp store. The `graft` CLI behavior stays as it is. |
| Inputs | `Store`; `ExtractResult { rootfs, meta_db, manifest_digest }`; run overrides (command, env, workdir, binds, `fake_root`, fallback DNS); host context (Termux `resolv.conf` path, Android DNS properties, device root, stdio ttys). |
| Outputs | On success: `<store>/containers/<id>/rootfs` with generated `etc/resolv.conf` and `etc/hosts`, `<store>/containers/<id>/meta`, and a `PreparedContainer` holding every `RuntimeSpec` field. On failure: a typed error and no published container directory. |
| Acceptance | See **Acceptance criteria**. Host tests with fixtures are required and sufficient for `verify`. |

### Preparation sequence

1. **Load config.** Read the stored manifest blob for `ExtractResult.manifest_digest`, take `config.digest`, and read that config blob.
2. **Merge and validate.** Compute argv, env, cwd, binds, `fake_root`, and the nameserver list before touching the filesystem, so bad input creates nothing.
3. **Stage a copy.** Create a work directory under `<store>/tmp/` and copy the image rootfs to `<work>/rootfs` and the image sidecar to `<work>/meta`.
4. **Write guest files.** Write `etc/resolv.conf` and `etc/hosts` into the staged rootfs and update those records in the staged sidecar. Create the cwd directory if needed.
5. **Publish.** Rename the work directory to `<store>/containers/<id>/`.
6. **Return** `PreparedContainer`. On any error after staging starts, remove the work directory.

### Image config parsing

The config blob is the OCI or Docker image config JSON. Read `config.Entrypoint`, `config.Cmd`, `config.Env`, and `config.WorkingDir` with those exact PascalCase names.

- A missing or `null` `config` object, and missing or `null` fields, mean empty.
- A field of the wrong JSON type (for example `Cmd` as a string) is a config error.
- Ignore every other field.
- Do not re-check the platform; pull already required `linux/arm64`.
- Do not re-hash stored blobs.

### argv

| Input | Result |
|-------|--------|
| No user command (`None`) | `Entrypoint ++ Cmd` |
| User command `Some([...])` | `Entrypoint ++ user command` |
| User command `Some([])` | Treated as no user command |
| Result is empty, or `argv[0]` is empty | Config error: no command specified |
| Any argument contains a NUL byte | Config error |

Keep arguments exactly as given. Do not split on whitespace, do not expand variables, and do not resolve `argv[0]` through `PATH`; the backend does that lookup.

Example: `Entrypoint = ["python3"]`, `Cmd = ["-m", "http.server"]`, user command `["-c", "print(1)"]` gives `["python3", "-c", "print(1)"]`.

### env

Build an ordered list of `(key, value)` pairs.

1. Start from image `Env` in image order.
2. Apply user overrides in the order given.
3. Split each entry on the first `=`. The value may be empty or contain more `=`.
4. A repeated key keeps its first position and takes the latest value. A new key is appended.
5. After merging, if `PATH` is absent, append `PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`. If `HOME` is absent, append `HOME=/root`. These two defaults only fill gaps.

Validation:

- Image entries without `=` or with an empty key are skipped.
- User overrides without `=` or with an empty key are a config error. The bare `-e KEY` form that copies a host variable is not supported.
- A NUL byte in any key or value is a config error.

Cleaning: the merge never reads the host environment. Values that the image or the user set explicitly, including `LD_LIBRARY_PATH` or `LD_PRELOAD`, are kept, because images such as language runtimes rely on their own `LD_LIBRARY_PATH`. The backend must pass exactly this list to the guest and must not add the host environment back. If `cli-run` wants the host `TERM` in the guest, it passes that one value as an override.

### cwd

- Choose `-w` if given, else a non-empty `WorkingDir`, else `/`.
- The chosen value must start with `/`. A relative or empty `-w` is a config error.
- Normalize lexically: drop empty and `.` components, apply `..`, and reject a `..` that would climb above `/`. Reject NUL. The result is `/` or `/a/b` with no trailing slash.
- If the cwd is not `/` and is not at or below any bind’s guest path, make sure the directory exists in the container copy. Check with `vfs_policy::resolve_dir` and `create_missing = false`. When it reports the directory absent, create the missing components with `create_missing = true`. When it fails because an existing component is a regular file or other non-directory, fail with a config error. When it fails because of an absolute or escaping parent symlink, skip creation and keep the cwd string for the backend. If an existing parent in the copy is not owner-writable, add owner write and execute temporarily and restore its mode afterward.

### Per-container copy

Layout:

```text
<store>/
  blobs/sha256/<hex>
  tmp/
  images/sha256/<manifest-hex>/{rootfs,meta}   # shared, read-only input
  containers/<id>/{rootfs,meta}                # one per prepared container
```

- `<id>` is unique per call: `<pid>-<unix-nanos>-<counter>`. Two preparations of the same image get two directories.
- Containers live under the same store root as images, so they stay on private storage. `/sdcard` is not a container location.
- Require `ExtractResult.rootfs` to be a real directory and `ExtractResult.meta_db` to be a readable v1 sidecar. Otherwise fail before staging.
- Return absolute paths for `rootfs`, `meta_db`, and the container directory.

Copy rules:

| Source node | Container copy |
|-------------|----------------|
| Directory | New directory. Keep it owner-writable while filling it, then apply the source permission bits. |
| Regular file | New file with the same bytes and permission bits. Never a hard link to the source. |
| Hard links inside the image | Preserve them inside the copy: a second name for an already-copied inode is hard-linked to the copy’s file. If that link fails, copy the bytes. |
| Symlink | New symlink with the same target bytes. Do not follow it. |
| FIFO | Recreate with `mkfifo` if the host allows; otherwise skip. |
| Socket, device | Skip. |

- Walk with `symlink_metadata`. Never modify, chmod, or chown anything in the source tree.
- Try to carry over the source uid and gid on copied nodes and ignore failure, as extract does.
- If a source file or directory cannot be read by the current user, fail preparation with a container error naming that guest path.
- Cleanup of a failed or removed container must restore owner read, write, and execute on directories before deleting them, and must not follow symlinks.

**Why hard-link cloning is excluded.** Plan 4.2 allows hard-link cloning after a probe. A hard link shares the inode, so any in-place guest write, truncate, or `chmod` in the container would also change the shared image and every later container made from it. Replacing only `resolv.conf` and `hosts` protects those two files and nothing else. An independent copy costs disk space and copy time and keeps the image pristine.

**ADR 002 tension.** ADR 002’s Consequences says `cli-run` can point `RuntimeSpec.rootfs` at `images/sha256/<manifest-hex>/rootfs` and `meta_db` at `.../meta`. That sentence described the extract outputs before a container copy existed. Plan 4.2 requires a writable copy per container, and this feature writes DNS files into the rootfs. The shared tree is therefore the source of the copy. The `docs` task records this in ADR 003 and amends that one sentence in ADR 002 to point there.

**Ownership.** `oci-core` creates the copy, writes the guest files, and provides `remove_container`. `cli-run` decides when to prepare and when to remove (for example `--rm`). Backends only consume the paths.

### Sidecar copy

- Copy the image sidecar into `<container>/meta` as a separate file. Keep the v1 encoding from ADR 002.
- After writing the guest files, update the container sidecar: remove existing records for `etc/resolv.conf` and `etc/hosts` and append inode records with uid 0, gid 0, mode `0o644`. Record any directory this feature creates (`etc` or cwd components) as uid 0, gid 0, mode `0o755`.
- Use the resolved in-root guest path for those records, so a relative `etc` symlink is recorded at the real directory.
- Write the updated sidecar atomically (temp file, then rename). Reuse the existing encoder inside `oci-core`.

### Guest `resolv.conf` and `hosts`

Nameserver selection uses the first source that yields at least one valid address. Sources are not mixed.

1. **Termux file.** If `PREFIX` is set and non-empty, read `$PREFIX/etc/resolv.conf`. Take `nameserver <ip>` lines. Keep `search`, `domain`, and `options` lines from that file. Drop comments and other lines. A missing or unreadable file, or one with no valid nameserver, falls through.
2. **Android properties.** Read `net.dns1` and `net.dns2` with `getprop`. Prefer `/system/bin/getprop` when it exists, otherwise `getprop` on `PATH`. A missing binary, non-zero exit, or empty output counts as no value.
3. **Fallback.** Use `RunOptions.fallback_dns` if set, else `GRAFT_DNS_FALLBACK` if set, else `1.1.1.1` and `8.8.8.8`. An override that contains an invalid address, or yields no addresses, is a config error.

Address rules:

- Accept IPv4 and IPv6 literals that parse as `std::net::IpAddr`. Skip anything else from sources 1 and 2.
- Drop duplicates and keep at most three addresses, in source order.
- Never read the host `/etc/resolv.conf`.

File contents:

```text
nameserver <ip>
nameserver <ip>
```

followed by any kept `search`, `domain`, or `options` lines. `etc/hosts` is exactly:

```text
127.0.0.1 localhost
::1 localhost ip6-localhost ip6-loopback
```

Writing:

- Resolve `etc` inside the container copy with the existing `vfs_policy` containment. Create `etc` with mode `0o755` if it is absent. If `etc` exists and is neither a directory nor a relative in-root symlink to one, fail with a containment error. Check with `create_missing = false` first, because `create_missing = true` would replace a non-directory `etc`.
- If the container’s `etc` lacks owner write or execute permission, add those bits temporarily and restore the original mode afterward.
- Remove any existing `resolv.conf` or `hosts` node with `remove_node`, which unlinks a symlink without following it. Then create a new regular file with `create_new` and mode `0o644`. Never open the old node for writing.
- The image’s own `resolv.conf` and `hosts` are replaced in the container copy.

### Binds

Default binds, in this order, each mapping the host path to the same guest path:

| Guest | Host | Included when |
|-------|------|---------------|
| `/dev/null` | `/dev/null` | present |
| `/dev/zero` | `/dev/zero` | present |
| `/dev/urandom` | `/dev/urandom` | present |
| `/dev/random` | `/dev/random` | present |
| `/dev/pts/<n>` | `/dev/pts/<n>` | stdin, stdout, or stderr is that pts |
| `/proc` | `/proc` | present |
| `/sys` | `/sys` | present |

- A default whose host path does not exist is skipped. Presence is checked with `fs::metadata`.
- The stdio pts comes from `readlink /proc/self/fd/{0,1,2}`. Include each distinct target that matches `/dev/pts/<digits>`, in fd order, using that path as both host and guest. Pipes, files, and other ttys add nothing. `device_root` does not apply to these entries.
- `/sys` is bound as the host `/sys`, which is what proot-distro does. No synthetic entries are generated. If device testing shows a guest needs fake `/proc` or `/sys` files, that belongs to `proot-backend`.

User binds:

- Each user bind is a host path and a guest path. `parse_bind("host:guest")` splits on the first `:`. A missing `:`, an empty side, or an extra `:options` suffix is a config error.
- The host path must exist. Make a relative host path absolute against the caller’s current directory. Do not create missing host paths.
- The guest path must be absolute and is normalized like cwd. Guest `/` is rejected.
- Append user binds after the defaults, in the order given. A user bind whose guest path equals an existing bind’s guest path replaces that bind in place.
- Do not create bind mount points inside the rootfs. The backend applies binds.

### `fake_root` and `meta_db`

- `fake_root` is `true` unless the caller sets it to `false`.
- `meta_db` is always the container’s `meta` path, mapped to `Some(path)` on `RuntimeSpec`, even when `fake_root` is `false`.

### Host context for tests

Production reads the host through `HostContext::from_process()`. Tests construct a `HostContext` directly so they do not depend on the machine’s `/dev`, `PREFIX`, `getprop`, or terminal.

- `termux_resolv_conf`: optional path. Production uses `$PREFIX/etc/resolv.conf` when `PREFIX` is set.
- `android_dns`: list of raw property values. Production fills it from `getprop`.
- `device_root`: directory under which the fixed default paths are looked up. Production uses `/`. The guest path is always the canonical `/dev/...`, `/proc`, or `/sys`; the host path is `device_root` joined with that relative path.
- `stdio_ttys`: list of tty paths. Production fills it from fds 0–2.
- `fallback_dns_env`: optional raw value of `GRAFT_DNS_FALLBACK`. Production reads the environment variable.

## Errors

Extend `oci_core::Error` with `Config { reason }` and `Container { reason }`. Keep existing variants. Messages name the offending value or path.

| Condition | Expected result |
|-----------|-----------------|
| Manifest or config blob missing | Existing `Store` error from `open_blob` |
| Manifest has no `config.digest` or is invalid JSON | `Config` |
| Config JSON invalid or a field has the wrong type | `Config` |
| No command, empty `argv[0]`, NUL in argv | `Config` |
| Malformed user env override | `Config` |
| Relative cwd, cwd escaping `/`, cwd that is an existing non-directory | `Config` |
| Malformed bind, missing bind host, relative or `/` bind guest | `Config` |
| Invalid fallback DNS override | `Config` |
| Image rootfs missing or not a directory | `Container` |
| Image sidecar unreadable or invalid | Existing sidecar error |
| Unreadable source node or copy failure | `Container` or `Io` |
| `etc` cannot be resolved inside the copy | `Containment` |
| `remove_container` given a path that is not a direct child of `<store>/containers/` | `Container` |

No failure leaves a directory under `<store>/containers/` or a work directory under `<store>/tmp/`.

## Crate contract

Exact Rust names may vary. The fields and entry points below must exist so `cli-run` can prepare a container without reading config JSON itself.

### `oci_core::config`

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `load_image_config(store, manifest_digest)` | `Result<ImageConfig>` | stored manifest and config blobs | Works after restart. |
| `ImageConfig` | `entrypoint: Vec<String>`, `cmd: Vec<String>`, `env: Vec<String>`, `working_dir: String` | config JSON | Empty when absent. |
| `RunOptions` | `command: Option<Vec<String>>`, `env: Vec<String>`, `workdir: Option<String>`, `binds: Vec<Bind>`, `fake_root: bool`, `fallback_dns: Option<Vec<String>>` | caller (`cli-run`) | `Default` gives no overrides and `fake_root = true`. |
| `Bind` | `host: PathBuf`, `guest: String` | defaults and caller | Same shape as `runtime_api::BindMount`. |
| `parse_bind(&str)` | `Result<Bind>` | `host:guest` string | Syntax only; existence is checked during preparation. |
| `merge_config(&ImageConfig, &RunOptions)` | `Result<MergedConfig>` | pure function | Returns `argv`, `env: Vec<(String, String)>`, `cwd`. No filesystem access. |
| `prepare_container(store, &ExtractResult, &RunOptions, &HostContext)` | `Result<PreparedContainer>` | caller | Runs the full preparation sequence. |
| `PreparedContainer` | `id`, `dir`, `manifest_digest`, `rootfs`, `entrypoint_argv`, `env`, `cwd`, `binds`, `fake_root`, `meta_db` | preparation | One-to-one with `RuntimeSpec`, plus `id`, `dir`, and `manifest_digest`. |
| `remove_container(store, &PreparedContainer)` | `Result<()>` | caller | Deletes only that container directory. |
| `HostContext` | see above | process or tests | `HostContext::from_process()` for production. |

The copy and DNS code may live in a sibling module such as `container.rs`. Re-export the public entry points from `oci_core`.

### `oci_core::store`

Add `containers_dir()` and `container_dir(id)`. Do not change blob or image layout.

### `oci_core::extract` and `vfs_policy`

Reuse `read_sidecar`, the sidecar encoder (crate-private), `resolve_parent`, `resolve_dir`, and `remove_node`. Extract behavior does not change. No runtime bind resolver is added.

### `graft` (cli)

| Field / API | Type | Source | Notes |
|-------------|------|--------|-------|
| `to_runtime_spec(PreparedContainer)` | `runtime_api::RuntimeSpec` | `PreparedContainer` | Internal function in `crates/cli/src/spec.rs`. Copies each field; `meta_db` becomes `Some`. |

`main` does not call it yet. Allow it to be unused outside tests until `cli-run` wires it up.

### Other crates

| Crate | This feature |
|-------|----------------|
| `runtime-api` | No change. |
| `backend-proot` | No change. Stub `exec` stays. |
| `backend-ptrace` | No change. |

## Acceptance criteria

Host tests (`cargo test -p oci-core` and `cargo test --workspace`) must cover at least the following. Fixtures store a manifest blob with `config.digest` and `layers[]`, a config blob, and an extracted tree.

1. **Default argv:** `Entrypoint = ["python3"]`, `Cmd = ["-m", "http.server"]`, no user command gives `["python3", "-m", "http.server"]`.
2. **User command:** the same image with `["-c", "print(1)"]` gives `["python3", "-c", "print(1)"]`.
3. **Cmd only:** no `Entrypoint`, `Cmd = ["/bin/sh"]`, user command `["ls", "-l"]` gives `["ls", "-l"]`.
4. **No command:** an image with neither `Entrypoint` nor `Cmd` and no user command fails with `Config`, and `<store>/containers/` gains nothing.
5. **Null and missing fields:** a config with `"Entrypoint": null` and no `Env` parses as empty values. `"Cmd": "sh"` fails with `Config`.
6. **Env override:** image `HOME=/root`, `LANG=C` and override `HOME=/home/guest` gives `HOME=/home/guest` and `LANG=C`, with `HOME` still first. Two overrides of the same key leave the last one. `A=b=c` yields value `b=c`.
7. **Env validation:** override `NOEQUALS` fails. An image entry `NOEQUALS` is skipped. Missing `PATH` and `HOME` receive the defaults.
8. **No host environment leak:** with `LD_PRELOAD` set in the test process, the merged env has no `LD_PRELOAD`. An image `LD_LIBRARY_PATH=/opt/lib` is preserved.
9. **cwd:** `WorkingDir = "/root"` gives `/root`; override `/tmp/` gives `/tmp`; empty `WorkingDir` gives `/`; override `relative` fails; `/a/../b` gives `/b`; `/..` fails.
10. **cwd creation:** override `/work/new` creates that directory in the container copy and not in the image. A cwd under a user bind is not created in the copy.
11. **Reload after restart:** `load_image_config` reads the config from the stored manifest alone. A missing config blob fails.
12. **Termux DNS:** a fixture Termux `resolv.conf` with `nameserver 192.0.2.1` and `search example.test`, plus Android values, writes only `192.0.2.1` and the `search` line.
13. **Android DNS:** with no Termux file and Android values `192.0.2.2`, `""`, the file contains only `nameserver 192.0.2.2`.
14. **Fallback DNS:** with neither source, the file contains `nameserver 1.1.1.1` then `nameserver 8.8.8.8`. `GRAFT_DNS_FALLBACK` replaces them, and `RunOptions.fallback_dns` wins over `GRAFT_DNS_FALLBACK`. An invalid override fails.
15. **hosts:** `etc/hosts` in the copy has the two specified lines.
16. **Symlinked resolv.conf:** an image whose `etc/resolv.conf` is an absolute symlink to a file outside the store produces a regular `etc/resolv.conf` in the copy, and the outside file is unchanged.
17. **Escaping etc:** an image whose `etc` is an absolute symlink outside the store fails with `Containment`, writes nothing outside, and leaves no container or temp directory.
18. **Missing or read-only etc:** an image without `etc` gets one in the copy. An image with `etc` mode `0o555` gets both files and keeps mode `0o555` on the copy’s `etc`.
19. **Image unchanged:** after preparation, the image rootfs and image sidecar are byte-for-byte as before. The returned `rootfs` and `meta_db` are under `<store>/containers/<id>/`.
20. **Independent copy:** writing in place to a copied file and to the container sidecar does not change the image. Two containers from one image have different directories and do not affect each other.
21. **Copy fidelity:** file modes, symlink targets, and internal hard links are preserved in the copy.
22. **Sidecar records:** the container sidecar decodes as v1, keeps unrelated image records, and has `etc/resolv.conf` and `etc/hosts` as uid 0, gid 0, mode `0o644`.
23. **Default binds:** a fake device root containing every default path yields the default list in the specified order. Removing `dev/random` drops only that bind. There is no `/dev` bind.
24. **Stdio pts:** `stdio_ttys` of `/dev/pts/3`, `/dev/pts/3`, and `pipe:[1]` adds one `/dev/pts/3` bind.
25. **User binds:** a user bind is appended after the defaults. A user bind to `/proc` replaces the default `/proc`. A missing host path, a relative guest path, guest `/`, and `host:guest:ro` fail.
26. **fake_root and meta_db:** the default result has `fake_root = true` and `meta_db` equal to the container `meta`. Setting `fake_root = false` is carried through.
27. **Removal:** `remove_container` deletes the container, including read-only directories, and leaves the image intact. A path outside `<store>/containers/` is refused.
28. **RuntimeSpec mapping:** a unit test in `graft` checks that `to_runtime_spec` copies every field and sets `meta_db` to `Some`.
29. **Boundaries:** `cargo tree -p oci-core` shows no `runtime-api` or backend dependency. `runtime-api` has no `oci-core` dependency.
30. **Workspace:** `cargo build --workspace` and `cargo test --workspace` succeed. Existing pull and extract tests stay green. `graft --help` and the current `graft run` stub behave as before.

Phase 1 exit on a device is not this feature’s exit. Reading a real `$PREFIX/etc/resolv.conf` and `getprop net.dns1` on a phone remains Phase 1 device work.

## How this fits Phase 1

Wave P1 order: `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run`.

This feature consumes `ExtractResult` and the stored config blob. `proot-backend` consumes the resulting `RuntimeSpec`: `rootfs` → `-r`, `cwd` → `-w`, each bind → `-b`, `fake_root` → `-0`, and `env` as the guest environment. `cli-run` parses flags into `RunOptions`, calls pull, extract, and `prepare_container`, maps the result with `to_runtime_spec`, runs the backend, and removes the container when asked.

The plan’s Phase 1 unit test for config and env merge belongs here.

## Layer ownership

| Task | Issue | This feature |
|------|-------|----------------|
| `oci` | #26 | **Implement.** Config loading, merge, container copy, DNS files, binds, and removal in `crates/oci-core`, with host tests. No new external dependencies are expected. |
| `runtime` | #27 | **No-op.** `RuntimeSpec` and `BindMount` already have every field this feature fills. A per-bind `fake_root` marker belongs to `ptrace-fake-root`. Close as skipped. |
| `backend` | #28 | **No-op.** This feature only produces the spec. Executing it is `proot-backend`. Close as skipped. |
| `cli` | #29 | **Implement the mapping only.** Add `to_runtime_spec` and its unit test in `crates/cli`. Add no flags and leave `main` behavior unchanged. |
| `verify` | #30 | **Run** workspace build and test and the acceptance list, especially merge precedence, DNS order, image immutability, and symlink-safe writes. |
| `docs` | #31 | **Update** README with the prepare entry point, container layout, and test command. Add `docs/decisions/003-oci-runtime-spec.md` recording the locked choices, and amend the ADR 002 Consequences sentence to reference it. Refresh the status lines in the image-config learn note. Do not describe Graft as a sandbox. |

## Teaching (spec-level)

Instructional material for this feature already lives in `docs/learn/image-config-and-runtime-spec.md`. Implementation should preserve these ideas so a later reader can match code to the notes. Do not add a new lesson file during spec.

**Merge (argv, env, cwd).** The image author supplies defaults and the user overrides them. `Entrypoint` is the fixed program and `Cmd` is its default arguments, so a user command replaces only `Cmd`.

**Guest DNS.** The runner resolves names through Android. The guest’s libc reads `/etc/resolv.conf`, so Graft writes that file into the guest root.

**Copy per container.** The unpacked image is shared. Each container runs on its own copy, and a hard link would share the same inode as the image.

**Crate boundary.** `oci-core` computes the values and the CLI assembles the `RuntimeSpec` that a backend runs.

## Touchpoints

- Likely edits: `crates/oci-core/src/config.rs`, possibly a new `crates/oci-core/src/container.rs`, `crates/oci-core/src/lib.rs`, `crates/oci-core/src/error.rs`, `crates/oci-core/src/store.rs` (layout helpers), `crates/oci-core/src/extract.rs` (crate-private sidecar writer access), `crates/oci-core/tests/config.rs`, `crates/cli/src/spec.rs`, and a `mod spec;` line in `crates/cli/src/main.rs`.
- Host tests vs device tests: merge, copy, DNS selection, and binds run on the Linux host with fixtures and an injected `HostContext`. Real Termux `resolv.conf`, `getprop`, and pts behavior are checked on a phone during Phase 1.
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace).

Current state (do not pretend stubs work):

- `crates/oci-core/src/config.rs` — comment only
- `crates/runtime-api/src/lib.rs` — types only
- `crates/backend-proot` and `crates/backend-ptrace` — stub `exec`
- `crates/cli/src/main.rs` — scaffold that parses `--backend` and prints the `run` arguments with exit status 0
- Pull, store, extract, and extract-time `vfs_policy` **are** implemented

## Out of scope

- `graft run` flags and execution
- `proot` invocation and native ptrace
- Runtime path resolution and fake-root emulation
- `--entrypoint`, image `User`, volumes, and read-only binds
- Cross-compile / 16 KB linker flags (`ops-android-build`)
- Marking `oci-runtime-spec` implemented or ✅ in the backlog during spec

## Open decisions

None. The fallback DNS resolver and the container copy strategy are locked as items 12 and 13 in **Locked decisions**.

---

## Implementation result

### Changes

- `oci_core::config` loads the image config through the stored manifest’s `config.digest` and merges argv, env, and cwd with `RunOptions`. `parse_bind` checks `host:guest` syntax.
- `oci_core::container` implements `prepare_container`, `remove_container`, and `HostContext`. Each call stages an independent copy under `<store>/tmp/`, writes `etc/resolv.conf` and `etc/hosts`, creates a missing cwd, updates the sidecar, and renames the result to `<store>/containers/<id>/`.
- `Store` gained `containers_dir()` and `container_dir(id)`. `Error` gained `Config` and `Container`. The sidecar writer is crate-visible, and `vfs_policy` has a crate-private helper that finds the missing components of an absent directory with the same symlink rules.
- `crates/cli/src/spec.rs` maps `PreparedContainer` onto `RuntimeSpec`. `main` behavior is unchanged. `runtime-api` and both backends were not changed.
- README, ADR 003, the ADR 002 Consequences sentence, and `docs/learn/image-config-and-runtime-spec.md` describe the feature.

### Verification

- [x] How tested: `cargo fmt --all -- --check`; `cargo test -p oci-core` (67 passed, 30 of them in `tests/config.rs`); `cargo build --workspace`; `cargo test --workspace` (68 passed); `cargo tree -p oci-core` and `cargo tree -p runtime-api` show no dependency between them; `cargo run -p graft -- --help` and `cargo run -p graft -- run alpine:latest sh` behave as before; `cargo clippy --workspace --all-targets` reports only pre-existing warnings. Acceptance criteria 1–27 and 29 are host tests in `tests/config.rs`, 28 is the `graft` unit test, and 30 is the workspace build, test, and CLI run.
- [x] What remains manual: reading a real `$PREFIX/etc/resolv.conf`, `getprop net.dns1`/`net.dns2`, and the stdio pts on a phone during the Phase 1 device exit.

### Deviations from spec

- None in behavior. Clarifications: the selected fallback DNS override is validated even when Termux or Android supplies nameservers; stdio pts binds skip the presence check because `device_root` does not apply to them; directory modes are applied after the whole tree is copied so internal hard links can be recreated.
- `cargo fmt` also corrected a pre-existing missing space in `crates/cli/src/main.rs`.

### Follow-ups

- `proot-backend` runs the resulting `RuntimeSpec` and must pass exactly `env` to the guest.
- `cli-run` parses flags into `RunOptions`, calls `prepare_container` and `to_runtime_spec`, and removes containers.
- Close task issues #25–#31 with a writer token.

---

## Handoff summary

- Implement config merge and container preparation in `oci-core`: user command replaces `Cmd` after `Entrypoint`, `-e` overrides image `Env` with no host inheritance, and `-w` overrides `WorkingDir` with `/` as the default.
- Each container gets its own `<store>/containers/<id>/{rootfs,meta}`. Write `resolv.conf` and `hosts` there with symlink-safe replacement, and leave the shared image tree untouched.
- `oci-core` returns `PreparedContainer`; `graft` maps it onto the unchanged `RuntimeSpec` with `fake_root` defaulting to `true`. No new CLI flags.
- `oci` #26 and `cli` #29 implement; `runtime` #27 and `backend` #28 are no-ops; `verify` #30 runs the host acceptance tests; `docs` #31 adds ADR 003 and corrects ADR 002’s rootfs sentence.
- Use `1.1.1.1` and `8.8.8.8` as the overridable fallback DNS, and copy every container file independently. No open decisions remain.
