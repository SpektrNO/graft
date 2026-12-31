# Feature Completed

Shipped features registry. Complements [feature-backlog.md](./feature-backlog.md) (open and partial work).

**Update when a feature finishes** (`docs/handoffs/current.md` Status `done`, all sub-tasks closed):

```bash
./scripts/record-feature-complete.sh <feature-id> [--issue N] [--note "..."]
```

**Legend:** Date `—` = shipped before the GitHub issue tracker (`create-feature-issues.sh`).

---

## Recent completions

| Date | ID | Feature | GitHub | Notes |
|------|-----|---------|--------|-------|
| 2026-12-25 | `oci-registry-pull` | Pull OCI / Docker Hub images for `linux/arm64`, including bearer challenge and digest check | #8 | Anonymous linux/arm64 pull in oci-core; library-only |
| 2026-12-26 | `oci-layer-extract` | Unpack gzip and zstd layers with contained paths, whiteouts, and sidecar metadata | #16 | Library extract in oci-core; sidecar v1 and images/sha256 layout locked in ADR 002 |
| 2026-12-27 | `oci-runtime-spec` | Merge image config with CLI flags; write guest `resolv.conf` and `hosts`; default binds | #24 | Library container preparation in oci-core; merge, DNS, and copy rules in ADR 003 |
| 2026-12-27 | `proot-backend` | Run a prepared rootfs with Termux `proot` (`-0`, `-r`, `-w`, binds) and a cleaned environment | #32 | Library proot backend in backend-proot; invocation, environment, and signal rules in ADR 004 |
| 2026-12-27 | `cli-run` | `graft run` entrypoint: pull if needed, prepare rootfs, exec via the selected backend | #40 | graft run in crates/cli; pull policy, lifetime, and exit status in ADR 005 |
| 2026-12-28 | `cli-detach` | Start a container in the background, write its PID and log under the store, and return; commands to list running containers, show their logs, and stop them; remove stale records after a crash or killed Termux session | #152 | Host tests pass; device_detach and phone checks remain manual |
| 2026-12-28 | `ptrace-device-probe` | `selftest --probe`: `PTRACE_TRACEME`, regsets, syscall cancel, `process_vm_readv`, child `/proc`, `SIGSYS` order after the entry stop and on a `-1` cancel | #48 | Host-verified; phone probe run remains manual |
| 2026-12-28 | `ptrace-path-slice` | Static absolute-path translation and per-TID scratch slots, no threads | #56 | Host-verified; qemu aarch64 path slice passed; phone device_path_slice remains manual |
| 2026-12-29 | `ptrace-sigsys` | Android seccomp `SIGSYS` repair so blocked calls return `-ENOSYS` or a virtual result, and swallow `SIGSYS` from a `-1` cancel | #64 | Host-verified; phone device_sigsys remains manual |
| 2026-12-29 | `ptrace-loader-exec` | Shebang, `PT_INTERP` rewrite to the guest loader with `--argv0`, `/proc/self/exe` | #72 | Host-verified; phone device_loader_exec remains manual |
| 2026-12-31 | `ptrace-vfs` | dirfd + procfs resolver, `chdir` / `getcwd`, `dup3` / `close_range`, hard-link emulation | #80 | Host-verified; phone device_vfs remains manual |
| 2026-12-31 | `ptrace-fake-root` | Virtual uid 0, sidecar stat patch, `chown` / `mknod` emulation | #88 | Host-verified; phone device_fake_root remains manual |
| 2026-12-31 | `ptrace-threads` | Threads, clone races, `execve` from a non-leader thread, signals | #96 | Multi-TID tracer, clone races, non-leader execve, and signals. Phone run of device_threads remains manual. |
| 2026-12-31 | `ptrace-unix-sockets` | Unix sockets, `SCM_RIGHTS`, `openat2` emulation if a guest needs it | #104 | Pathname AF_UNIX rewrite, accept4 repair, SCM_RIGHTS dirfd follow-up. Phone run of device_unix_sockets remains manual. |
| 2027-01-01 | `cli-backend-select` | `--backend proot\|native` selects the runtime implementation | #112 | Foreground native run via PtraceBackend::exec. Phone Alpine command remains manual. |
| _—_ | _pipeline completions append here (newest first)_ | | | |

## A. Phase 1 — OCI on proot

| ID | Feature | Completed | Spec | Notes |
|----|---------|-----------|------|-------|
| `oci-registry-pull` | Pull OCI / Docker Hub images for `linux/arm64`, including bearer challenge and digest check | 2026-12-25 | `docs/decisions/001-oci-registry-pull.md` | Anonymous linux/arm64 pull in oci-core; library-only |
| `oci-layer-extract` | Unpack gzip and zstd layers with contained paths, whiteouts, and sidecar metadata | 2026-12-26 | `docs/decisions/002-oci-layer-extract.md` | Library extract in oci-core; sidecar v1 and images/sha256 layout locked in ADR 002 |
| `oci-runtime-spec` | Merge image config with CLI flags; write guest `resolv.conf` and `hosts`; default binds | 2026-12-27 | `docs/decisions/003-oci-runtime-spec.md` | Library container preparation in oci-core; merge, DNS, and copy rules in ADR 003 |
| `proot-backend` | Run a prepared rootfs with Termux `proot` (`-0`, `-r`, `-w`, binds) and a cleaned environment | 2026-12-27 | `docs/decisions/004-proot-backend.md` | Library proot backend in backend-proot; invocation, environment, and signal rules in ADR 004 |
| `cli-run` | `graft run` entrypoint: pull if needed, prepare rootfs, exec via the selected backend | 2026-12-27 | `docs/decisions/005-cli-run.md` | graft run in crates/cli; pull policy, lifetime, and exit status in ADR 005 |

## B. Phase 2 — native ptrace

| ID | Feature | Completed | Spec | Notes |
|----|---------|-----------|------|-------|
| `ptrace-device-probe` | `selftest --probe`: `PTRACE_TRACEME`, regsets, syscall cancel, `process_vm_readv`, child `/proc`, `SIGSYS` order after the entry stop and on a `-1` cancel | 2026-12-28 | `docs/decisions/009-ptrace-device-probe.md` | Host-verified; phone probe run remains manual |
| `ptrace-path-slice` | Static absolute-path translation and per-TID scratch slots, no threads | 2026-12-28 | `README.md` | Host-verified; qemu aarch64 path slice passed; phone device_path_slice remains manual |
| `ptrace-sigsys` | Android seccomp `SIGSYS` repair so blocked calls return `-ENOSYS` or a virtual result, and swallow `SIGSYS` from a `-1` cancel | 2026-12-29 | `README.md` | Host-verified; phone device_sigsys remains manual |
| `ptrace-loader-exec` | Shebang, `PT_INTERP` rewrite to the guest loader with `--argv0`, `/proc/self/exe` | 2026-12-29 | `docs/decisions/012-ptrace-loader-exec.md` | Host-verified; phone device_loader_exec remains manual |
| `ptrace-vfs` | dirfd + procfs resolver, `chdir` / `getcwd`, `dup3` / `close_range`, hard-link emulation | 2026-12-31 | `README.md` | Host-verified; phone device_vfs remains manual |
| `ptrace-fake-root` | Virtual uid 0, sidecar stat patch, `chown` / `mknod` emulation | 2026-12-31 | `README.md` | Host-verified; phone device_fake_root remains manual |
| `ptrace-threads` | Threads, clone races, `execve` from a non-leader thread, signals | 2026-12-31 | `README.md` | Multi-TID tracer, clone races, non-leader execve, and signals. Phone run of device_threads remains manual. |
| `ptrace-unix-sockets` | Unix sockets, `SCM_RIGHTS`, `openat2` emulation if a guest needs it | 2026-12-31 | `README.md` | Pathname AF_UNIX rewrite, accept4 repair, SCM_RIGHTS dirfd follow-up. Phone run of device_unix_sockets remains manual. |
## C. CLI

| ID | Feature | Completed | Spec | Notes |
|----|---------|-----------|------|-------|
| `cli-detach` | Start a container in the background, write its PID and log under the store, and return; commands to list running containers, show their logs, and stop them; remove stale records after a crash or killed Termux session | 2026-12-28 | `README.md` | Host tests pass; device_detach and phone checks remain manual |
| `cli-backend-select` | `--backend proot\|native` selects the runtime implementation | 2027-01-01 | `README.md` | Foreground native run via PtraceBackend::exec. Phone Alpine command remains manual. |
## D. Ops and device validation

| ID | Feature | Completed | Spec | Notes |
|----|---------|-----------|------|-------|
