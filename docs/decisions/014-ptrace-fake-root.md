# 014 — Virtual uid 0, sidecar stat patch, and chown / mknod emulation

## Context

The VFS slice runs a static or dynamic aarch64 guest with dirfd opens, guest `getcwd`, and hard-link emulation. Credential getters still return the app user. A trapped `setuid` still returns `-EPERM`. `stat` still reports the real owner. `fchownat`, `fchown`, `mknodat`, `statfs`, and `fstatfs` still pass through, so a guest path can name a host file. Phase 2 milestone 6 is fake root, sidecar `stat` patch, and `chown` / `mknod` emulation. ADR 013 D1 left those leftover path syscalls here. Sidecar v1 bytes stay as ADR 002 locked them.

## Decision

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, D7 A, D8 A, D9 A, D10 A, D11 A, D12 A, and D13 A on 2026-12-31.

- **Call set (D1 A).** Handle identity getters and setters, `capget` / `capset`, sidecar `stat` patch on `newfstatat` / `fstat` / `statx`, translate and emulate `fchownat` / `fchown` / `mknodat`, and translate `statfs` / `fstatfs`. Leave `inotify_add_watch` and `fchmod` unless a named test fails. Leave `faccessat2` and `fchmodat2` on the ADR 011 `SIGSYS` path.
- **Allowed setters (D2 A).** Never let a setter change real credentials. Cancel an allowed setter, including `setresuid`, update virtual creds, and return 0. Use the same virtual update on the `SIGSYS` path.
- **Stat fields (D3 A).** Patch uid, gid, and mode from the sidecar. A kind-2 record also patches file type and `st_rdev`. Keep inode, size, and times from the kernel after the hard-link patch. Extract records tar permission bits without a file type. When the sidecar mode has no type bits, keep the kernel file type and apply only the sidecar permission bits. A sidecar mode that already includes a file type replaces `st_mode`.
- **Missing record (D4 A).** Default uid 0 and gid 0. Keep kernel mode and type.
- **Binds (D5 A).** Do not patch `stat` of a path that reverse-maps to a bind. Leave `BindMount` unchanged. `chown` and `mknod` of a bind keep the kernel result after translation.
- **Failed `mknod` (D6 A).** Write the sidecar record and create a placeholder regular file so the guest path exists. `stat` reports the recorded type. `unlink` removes both.
- **`statfs` (D7 A).** Translate the `statfs` path. `fstatfs` uses the fd. Keep kernel filesystem stats. Do not fake `f_type`.
- **Setter checks (D8 A).** Use kernel-like checks against virtual creds: a non-root virtual euid can set only ids it already holds. Virtual root can set any id.
- **`fake_root` false (D9 A).** Pass through identity and `stat`. Still translate leftover path syscalls. Do not write the sidecar.
- **`meta_db` (D10 A).** A present but unreadable sidecar fails `exec`. `meta_db: None` still presents virtual uid 0 and default `stat` `0:0`, and keeps sidecar updates in memory only.
- **Runtime sidecar (D11 A).** Record new nodes with the current virtual uid/gid and mode. Move or drop records on rename and unlink. Update mode on chmod.
- **Device depth (D12 A).** Freestanding static guest: `getuid` 0, sidecar `stat` owner, `chown` then `stat`, `mknod` of a character device then `stat`, and containment of `statfs` / `chown` of a missing `/system/bin/sh`.
- **Capabilities (D13 A).** While virtual euid is 0, `capget` reports a full set. After a virtual drop from 0, report an empty set. `capset` returns 0 and does not change real capabilities.
- **Unchanged.** Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, `openat2` `-ENOSYS`, `execveat` `-ENOSYS`, one TID, sidecar v1 bytes, and `runtime-api` stay as they were. `--backend native` stays rejected. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

## Alternatives considered

- Handling only the backlog title and leaving `statfs` untranslated. Rejected: an untranslated `statfs` can still name a host filesystem.
- Letting an allowed `setresuid` run on the kernel. Rejected: that can change the real credentials of the tracee.
- Patching only uid and gid. Rejected: extract recorded mode, and a later chmod must stay visible to the guest.
- Leaving kernel uid and gid when no sidecar record exists. Rejected: plan Section 5.4 defaults a missing record to `0:0`.
- Adding `BindMount.fake_root` in this slice. Rejected: `BindMount` has no marker today, and unpatched binds match the plan’s host-file exception.
- Recording a failed `mknod` only in the sidecar. Rejected: extract left kind-2 paths absent from disk, so `stat` needs a placeholder node.
- Faking `statfs` `f_type`. Rejected: path translation is the containment need; invent a filesystem type only if a named test fails.
- Always succeeding virtual setters with no permission check. Rejected: a guest that drops privilege should see kernel-like failures against virtual creds.
- Requiring a readable `meta_db` whenever `fake_root` is true. Rejected: device tests and later callers may present virtual uid 0 without a sidecar file.

## Consequences

- A guest under `PtraceBackend::exec` with `fake_root` set sees virtual uid 0, reads sidecar ownership from `stat`, and can `chown` or `mknod` when the app UID cannot apply those changes.
- `oci-core` has `SidecarIndex` for last-record-wins lookup and atomic runtime updates. It stays free of ptrace. Virtual credentials live in `backend-ptrace`.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_fake_root` is manual.
- Graft remains a compatibility shim. Fake root is presentation only. It is not real root.
