# 017 — CLI backend selection

## Context

`graft run` always starts a prepared `RuntimeSpec` with Termux `proot`. `--backend proot` is accepted, and `--backend native` is rejected as not available yet ([ADR 005](005-cli-run.md)). The native tracer lives in `backend-ptrace`. `PtraceBackend::exec` already runs a static or dynamic aarch64 guest, or a shebang whose interpreter resolves to one of those, through Unix sockets ([ADR 016](016-ptrace-unix-sockets.md)). There is no `backend-native` crate. `graft tui` and detached containers call `proot`-specific captured and detached methods. Plan Section 5 says `--backend native` runs the same spec without `proot`. The default stays `proot`.

## Decision

The user accepted D1 A, D2 A, D3 A, D4 A, D5 A, and D6 A on 2026-12-31.

- **Command set (D1 A).** Foreground `graft run` honors `--backend native` and calls `PtraceBackend::exec`. `graft run -d` and `graft tui` stay on `proot` until native captured and detached entry points exist.
- **Unsupported native commands (D2 A).** `--backend native` on `graft run -d` or `graft tui` exits 125 with `the native backend does not support this command yet`. Graft does not start `proot` after the user asked for native. `ps`, `logs`, `stop`, and `rm` ignore the backend flag. `--backend native selftest --probe` is accepted and still runs the probe.
- **Host check (D3 A).** Add `PtraceBackend::check_host`. On a host that is not aarch64 Linux or Android, fail with `backend-ptrace needs an aarch64 Linux or Android host`. On aarch64, run `probe::run` and fail if the probe cannot start or `ProbeReport::passed` is false. Do this before the store is opened.
- **Runtime API (D4 A).** Leave `BindMount`, `RuntimeSpec`, and `RuntimeBackend` unchanged. The CLI holds the selected name and calls the concrete backend.
- **Phone depth (D5 A).** On a phone, `graft --backend native run alpine:latest sh -c 'id -u; cat /etc/os-release'` prints uid `0` and an os-release line. A `-v` bind round-trip works. Default `graft run` still uses `proot`. Phase 2 exit `apk add curl` and the glibc guest stay later gates.
- **Names (D6 A).** Accept only `proot` and `native`.
- **Unchanged.** Default backend stays `proot`. Pull policy, container removal, fake root always on, and exit 125 stay as ADR 005 locked them. Path-slice rewrite, `SIGSYS` repair, loader exec, VFS, fake root, threads, and Unix sockets stay. `openat2` stays cancelled with `-ENOSYS`. `ptrace-private-net` and `ptrace-sysv-shm` stay after Phase 2.

## Alternatives considered

- Wiring `tui` and detach in this feature. Rejected: `PtraceBackend` implements only `exec`. Captured and detached native runs need new entry points, stop handling, and spawn notification.
- Silently using `proot` when native is selected for `tui` or detach. Rejected: that hides the user's backend choice.
- Checking architecture only, or checking after the pull. Rejected: a missing tracer should fail before a download, matching `ProotBackend::check_host`.
- Adding `check_host` or captured methods to `RuntimeBackend`. Rejected: ADR 007 and ADR 008 already kept those methods off the trait.
- Making this feature's phone gate include `apk add curl` and a glibc guest. Rejected: the backlog row is CLI selection. Those remain Phase 2 exit gates.
- Accepting `ptrace` as an alias of `native`. Rejected: the backlog names `proot|native`.

## Consequences

- `graft --backend native run` starts the prepared spec through the ptrace tracer.
- Omitting `--backend`, or passing `--backend proot`, still uses Termux `proot`.
- Native `tui` and detach stay unavailable, with a clear error.
- A native run on a non-aarch64 host, or on a device whose required probe checks fail, exits 125 before the store is opened.
- `runtime-api` stays unchanged. `oci-core` stays free of ptrace.
- The phone command in D5 A is manual.
- Graft remains a compatibility shim.
