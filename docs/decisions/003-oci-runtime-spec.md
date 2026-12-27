# 003 — Runtime spec merge, guest DNS, and per-container copies

## Context

`oci-runtime-spec` turns an extracted image into the data a backend needs to start one container. The plan fixed the merge inputs, the DNS source order, and the default binds, but left the fallback resolver open and allowed hard-link cloning of the image tree. ADR 002 also suggested pointing `RuntimeSpec.rootfs` at the shared image tree, which cannot work once preparation writes DNS files into the rootfs.

## Decision

- Preparation is a library API in `oci-core`: `oci_core::prepare_container(store, &extract_result, &run_options, &host_context)`. It reloads `config.digest` from the stored manifest blob, so it works after a restart and never contacts the registry. This slice added no CLI flags. `cli-run` later added `-e`, `-w`, `-v`, and the trailing command, which fill `RunOptions`; see [ADR 005](005-cli-run.md).
- **argv.** Image `Entrypoint` followed by the user command when one is given, otherwise image `Entrypoint` followed by image `Cmd`. An empty user command counts as none. Arguments are kept verbatim and `argv[0]` is not resolved through `PATH`.
- **env.** Image `Env`, then user `KEY=VALUE` overrides in order. A repeated key keeps its first position and takes the latest value. Missing `PATH` and `HOME` get defaults. The host environment is never inherited; values the image or user set explicitly, including `LD_LIBRARY_PATH`, are kept.
- **cwd.** The override wins over image `WorkingDir`, else `/`. It is a lexically normalized absolute guest path. A missing cwd directory is created in the container copy unless it lies under a bind.
- **Per-container copy.** Each call publishes `<store>/containers/<id>/{rootfs,meta}`, staged under `<store>/tmp/` and renamed into place. `<id>` is `<pid>-<unix-nanos>-<counter>`. Every file and the sidecar are independent byte copies. Hard links inside the image are preserved only between files of the same copy. `remove_container` deletes one such directory.
- **Sidecar.** The copy keeps the v1 format from ADR 002. `etc/resolv.conf` and `etc/hosts` are recorded as uid 0, gid 0, mode `0o644`, and directories created by preparation as mode `0o755`, at their resolved in-root paths.
- **DNS.** The first source with a valid address wins: `$PREFIX/etc/resolv.conf` (keeping its `search`, `domain`, and `options` lines), then `getprop net.dns1` and `net.dns2`, then the fallback. At most three distinct addresses are written. The host `/etc/resolv.conf` is never read.
- **Fallback resolver.** `1.1.1.1` and `8.8.8.8`. `RunOptions.fallback_dns` overrides it, otherwise `GRAFT_DNS_FALLBACK` (comma-separated IP addresses). The override replaces only the fallback. An invalid or empty override is a config error even when an earlier source would have been used.
- **Guest files.** `etc` is resolved with the extract-time `vfs_policy` containment. Existing `resolv.conf` and `hosts` nodes are unlinked and recreated with `create_new`, so an image symlink is never written through.
- **Binds.** `/dev/null`, `/dev/zero`, `/dev/urandom`, `/dev/random`, each distinct stdio `/dev/pts/<n>`, `/proc`, and `/sys`, when present. There is no full `/dev` bind. User binds follow and replace a default with the same guest path. Mount points are not created in the rootfs.
- **`fake_root` and `meta_db`.** `fake_root` defaults to `true`. `meta_db` is always the container’s `meta`.
- **Crate boundary.** `oci-core` returns a neutral `PreparedContainer`. `to_runtime_spec` in `crates/cli/src/spec.rs` maps it onto the unchanged `runtime_api::RuntimeSpec`. Neither library depends on the other.
- **Host context.** Production reads host facts with `HostContext::from_process()`. Tests build a `HostContext` directly.

## Alternatives considered

- Hard-link cloning after a probe, as plan 4.2 allows. Rejected: a hard link shares the inode, so an in-place guest write, truncate, or `chmod` would change the shared image and every later container.
- Running on the shared image tree. Rejected: preparation itself writes DNS files into the rootfs.
- A config file for the fallback resolver. Rejected: Graft has no config file, and `GRAFT_DNS_FALLBACK` matches the existing `GRAFT_STORE` pattern.
- Returning `runtime_api::RuntimeSpec` from `oci-core`. Rejected: it would couple the two libraries.
- Inheriting the host environment and filtering known hooks. Rejected: starting from the image environment keeps Termux preloads out without a deny list.

## Consequences

Each container costs one extra copy of the image on disk and the time to copy it. `graft run` prepares one container per run and always removes it afterward ([ADR 005](005-cli-run.md)).

`proot-backend` consumes the resulting `RuntimeSpec` and must pass exactly `env` to the guest without adding the host environment back. `graft run` passes the host `TERM` as an override ([ADR 005](005-cli-run.md)).

An image whose `etc` is an absolute symlink fails preparation with a containment error, consistent with ADR 002. A cwd reached through an absolute or escaping symlink is passed through for the backend to resolve.

Graft remains a compatibility shim. Preparation keeps its own writes inside the container copy. It does not isolate a running guest.
