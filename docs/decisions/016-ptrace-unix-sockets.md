# 016 — Unix sockets, SCM_RIGHTS, and openat2

## Context

The threads slice follows every guest TID, including fork, non-leader `execve`, and ordinary signals. Pathname `AF_UNIX` `bind`, `connect`, `sendto`, and `sendmsg` still pass through, so a guest socket node can appear on the host filesystem. Returned socket pathnames still show host paths. Trapped `accept` still returns `-ENOSYS`. `openat2` is still cancelled with `-ENOSYS`. Phase 2 milestone 8 is Unix sockets, `SCM_RIGHTS`, and `openat2` emulation if a guest needs it. ADR 011 left trapped `accept` here. Plan Decision 4 made `/proc/<tid>/fd` the source of truth because `SCM_RIGHTS` installs an fd with no `open` in the receiver.

## Decision

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, D6 A, and D7 A on 2026-12-31.

- **Call set (D1 A).** Rewrite the Decision 6 names, and also `accept4`. Leave `sendmmsg` and `recvmmsg` on the kernel path unless a named guest test fails.
- **`accept` (D2 A).** At the `accept` entry stop, rewrite the call to `accept4` with flags 0 by writing `NT_ARM_SYSTEM_CALL`, then detranslate the peer address on exit.
- **`openat2` (D3 A).** Keep cancelling `openat2` with `-ENOSYS`.
- **`sun_path` overflow (D4 A).** Bind or connect through a short alias path that fits `sun_path`, remember the guest path, and detranslate the alias back to that guest path.
- **Reverse-map miss (D5 A).** Replace a returned pathname that does not reverse-map with an unnamed `AF_UNIX` address.
- **Peer credentials (D6 A).** Leave `SO_PEERCRED` and `SCM_CREDENTIALS` as kernel values. Patch them only if a named guest test fails.
- **Device depth (D7 A).** Freestanding static guest: pathname `bind` plus `connect` under guest `/tmp`, guest `getsockname`, rewritten `accept`, `SCM_RIGHTS` then relative `openat`, one abstract-socket exchange, `openat2` `-ENOSYS`, and containment of a missing `/system/bin/sh` plus a bind of a missing guest socket path.
- **Unchanged.** Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, fake root, threads, `execveat` `-ENOSYS`, sidecar v1 bytes, and `runtime-api` stay as they were. Abstract `AF_UNIX` addresses and non-`AF_UNIX` families pass through. `--backend native` stays rejected. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

## Alternatives considered

- Rewriting only `bind`, `connect`, `getsockname`, and `accept`. Rejected: an untranslated `sendmsg` or `recvmsg` can still name or show a host path.
- Adding `sendmmsg` and `recvmmsg` now. Rejected: plan Decision 6 does not list those two, and a later named leak can add them.
- Keeping ADR 011 `-ENOSYS` for trapped `accept`. Rejected: glibc calls `accept`, and returning `-ENOSYS` would break a glibc server of any socket family.
- Repairing `accept` only after `SIGSYS`. Rejected: rewriting at entry avoids the trap and uses the Decision 3 syscall-number write.
- Emulating `openat2` in this slice. Rejected: the backlog says emulate only if a guest needs it, and no named guest here needs `RESOLVE_IN_ROOT`.
- Returning `-ENAMETOOLONG` when the host path exceeds `sun_path`. Rejected: Termux store paths plus a guest socket name often exceed 108 bytes, so ordinary `/tmp` sockets would fail on a phone.
- Truncating a long host path. Rejected: two long paths could collide, and detranslation would be ambiguous.
- Leaving a reverse-map miss as a host path. Rejected: ADR 013 D5 A already refuses to show a host path on a dirfd miss.
- Rewriting `SO_PEERCRED` to virtual ids. Rejected: plan Decision 6 does not name those calls. Patch them only if a named guest test fails.

## Consequences

- A guest under `PtraceBackend::exec` can bind and connect pathname Unix sockets inside the guest tree, see guest paths from `getsockname` and related calls, and pass a directory fd with `SCM_RIGHTS`.
- `accept` no longer returns `-ENOSYS` on the recorded phone. The tracer rewrites it to `accept4`.
- `openat2` stays `-ENOSYS`, so libc can fall back to `openat`.
- Long translated socket paths use a short alias. The guest still sees the guest path.
- `oci-core` stays free of ptrace. `runtime-api` stays unchanged.
- `--backend native` remains unavailable from the CLI.
- The phone run of `device_unix_sockets` is manual.
- Implementation lives in `unixsock.rs` and the tracer. Host tests cover classify, reverse-map, aliases, and the `accept` rewrite. The ignored `device_unix_sockets` test is the phone check.
- Graft remains a compatibility shim.
