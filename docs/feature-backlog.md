# Feature Backlog

Segmentation index for feature-by-feature implementation. Use with:

```text
/spec-only <issue#|feature-id|title fragment>
/spec-and-implement <issue#|feature-id|title fragment> — full
/spec-and-implement <issue#|feature-id|title fragment> --lean
/lean-implement <issue#|feature-id|title fragment>
```

Agents load the parent issue + ordered sub-tasks via `./scripts/load-feature-issue.sh`. **Full** = Task workers; **lean** = thin handoff + implement in-supervisor (see CONTRIBUTING / skill).

**Legend:** ✅ Implemented · 🟡 Partial · ⬜ Spec only

Shipped features: [feature-completed.md](./feature-completed.md) (updated when a feature finishes the pipeline).

Rows below are the slices from the Graft design: Phase 1 pull and run on Termux `proot`, then Phase 2 native ptrace, then private networking and System V shared memory. Spec text for now is [README.md](../README.md) until a feature handoff exists.

Non-goals stay out of this backlog: no root, no `dockerd`, no image build, no Compose, no Docker CNI plugin API, aarch64 / `linux/arm64` only, not a security sandbox. Private networking is a userspace feature of the native tracer, not a CNI plugin.

---

## A. Phase 1 — OCI on proot

| ID | Feature | Status | Spec |
|----|---------|--------|------|
| `oci-registry-pull` | Pull OCI / Docker Hub images for `linux/arm64`, including bearer challenge and digest check | ✅ | `docs/decisions/001-oci-registry-pull.md` |
| `oci-layer-extract` | Unpack gzip and zstd layers with contained paths, whiteouts, and sidecar metadata | ✅ | `docs/decisions/002-oci-layer-extract.md` |
| `oci-runtime-spec` | Merge image config with CLI flags; write guest `resolv.conf` and `hosts`; default binds | ✅ | `docs/decisions/003-oci-runtime-spec.md` |
| `proot-backend` | Run a prepared rootfs with Termux `proot` (`-0`, `-r`, `-w`, binds) and a cleaned environment | ✅ | `docs/decisions/004-proot-backend.md` |
| `cli-run` | `graft run` entrypoint: pull if needed, prepare rootfs, exec via the selected backend | ✅ | `docs/decisions/005-cli-run.md` |
| `proot-scratch-env` | When an image has no guest `/usr/bin/env` or `/bin/env`, supply a `linux/arm64` `env` the guest can exec | ⬜ | `README.md` |

**Phase 1 exit:** pull `alpine:latest` for `linux/arm64`, run `sh`, `apk add`, resolve a name, complete a TLS fetch, and read back a file from a `-v` bind, on an unrooted device.

**`proot-scratch-env`:** Scratch images such as `sigoden/dufs:latest` lack a guest `/usr/bin/env` and `/bin/env`. The default `proot` backend always starts the guest as `<env> -i -- …`, so start requires a Linux `env` the guest can exec. Termux `$PREFIX/bin/env` is the wrong helper: it is an Android binary and cannot start inside a guest rootfs. The proven workaround, shown on a phone on 2027-01-02, is to bind Alpine BusyBox as `/usr/bin/env` together with Alpine’s musl loader. This feature supplies that helper automatically for images missing `env`.

## B. Phase 2 — native ptrace

| ID | Feature | Status | Spec |
|----|---------|--------|------|
| `ptrace-device-probe` | `selftest --probe`: `PTRACE_TRACEME`, regsets, syscall cancel, `process_vm_readv`, child `/proc`, `SIGSYS` order after the entry stop and on a `-1` cancel | ✅ | `docs/decisions/009-ptrace-device-probe.md` |
| `ptrace-path-slice` | Static absolute-path translation and per-TID scratch slots, no threads | ✅ | `README.md` |
| `ptrace-sigsys` | Android seccomp `SIGSYS` repair so blocked calls return `-ENOSYS` or a virtual result, and swallow `SIGSYS` from a `-1` cancel | ✅ | `README.md` |
| `ptrace-loader-exec` | Shebang, `PT_INTERP` rewrite to the guest loader with `--argv0`, `/proc/self/exe` | ✅ | `docs/decisions/012-ptrace-loader-exec.md` |
| `ptrace-vfs` | dirfd + procfs resolver, `chdir` / `getcwd`, `dup3` / `close_range`, hard-link emulation | ✅ | `README.md` |
| `ptrace-fake-root` | Virtual uid 0, sidecar stat patch, `chown` / `mknod` emulation | ✅ | `README.md` |
| `ptrace-threads` | Threads, clone races, `execve` from a non-leader thread, signals | ✅ | `README.md` |
| `ptrace-unix-sockets` | Unix sockets, `SCM_RIGHTS`, `openat2` emulation if a guest needs it | ✅ | `README.md` |

**`ptrace-path-slice` starts only after the Phase 1 exit (`cargo test -p graft --test device_run -- --ignored --nocapture`) has passed on a phone and one phone's `graft selftest --probe` output has been recorded.** Seccomp acceleration stays off until native exit tests pass.

## C. CLI

| ID | Feature | Status | Spec |
|----|---------|--------|------|
| `cli-backend-select` | `--backend proot\|native` selects the runtime implementation | ✅ | `README.md` |
| `cli-selftest` | Host and device selftest covering extract, path policy, and probe results | ⬜ | `README.md` |
| `cli-detach` | Start a container in the background, write its PID and log under the store, and return; commands to list running containers, show their logs, and stop them; remove stale records after a crash or killed Termux session | ✅ | `README.md` |

**`cli-detach` limits:** Android may stop background processes. Detached mode is not a daemon that survives Termux being killed unless the user arranges that separately.

## D. Ops and device validation

| ID | Feature | Status | Spec |
|----|---------|--------|------|
| `ops-android-build` | Cross-compile `aarch64-linux-android`, PIE, 16 KB max page size | ⬜ | `README.md` |
| `ops-device-matrix` | Record probe results for a 4 KB phone and a 16 KB page device | ⬜ | `README.md` |

## E. After Phase 2 — networking and shared memory

| ID | Feature | Status | Spec |
|----|---------|--------|------|
| `ptrace-private-net` | Private container network: guest addresses and names, published ports, and `bridge` / `private` / `none` modes | ⬜ | `README.md` |
| `ptrace-sysv-shm` | Emulate System V shared memory (`shmget`, `shmat`, `shmdt`, `shmctl`) for guests such as PostgreSQL | ⬜ | `README.md` |

**These rows start after Phase 2 exit and `cli-backend-select`.** Private networking needs the native tracer's socket rewrite. Shared memory needs `SIGSYS` repair, because Android traps `shmget` and its relatives. Until `ptrace-private-net` ships, containers share Android's network. They are not Phase 2 exit criteria.

---

## Suggested implementation waves

| Wave | Features | Rationale |
|------|----------|-----------|
| **P1** | `oci-registry-pull` → `oci-layer-extract` → `oci-runtime-spec` → `proot-backend` → `cli-run` | Phase 1 exit on Termux `proot` |
| **P1b** | `proot-scratch-env` | Scratch images without guest `env` |
| **P2a** | `ptrace-device-probe` → `ptrace-path-slice` → `ptrace-sigsys` | Device and seccomp failures before a large VFS |
| **P2b** | `ptrace-loader-exec` → `ptrace-vfs` → `ptrace-fake-root` → `ptrace-threads` → `ptrace-unix-sockets` | Native backend after the probe slice |
| **P3** | `ptrace-private-net` → `ptrace-sysv-shm` | After Phase 2 exit and `cli-backend-select`: multi-container networking, then SysV shm for databases |
| **CLI** | `cli-detach` after P1 | Background containers on the existing `cli-run` path |
| **Ops** | `ops-android-build` with P1; `ops-device-matrix` with `ptrace-device-probe` | Phone builds and recorded probe output |

**Next to implement:** `ptrace-threads`.

---

## How agents find detail for one feature

1. **ID** in this file → **Spec** column
2. **Workspace map** → [README.md](../README.md)
3. **Implementable ticket** → `/spec-only <id>` writes `docs/handoffs/current.md`
4. **Shipped** → `record-feature-complete.sh` appends [feature-completed.md](./feature-completed.md) and marks ✅ in this file

## Completion registry

[feature-completed.md](./feature-completed.md) lists shipped features. New completions are appended when the `docs` task finishes:

```bash
./scripts/record-feature-complete.sh <feature-id> [--issue N] [--note "..."]
```

Agents run this automatically when handoff Status is `done` (see spec-and-implement skill).

## GitHub issues

Full lifecycle (status labels, closing tasks, PR checklist): [github-workflow.md](./github-workflow.md).

Bulk-create **section epics**, then **feature issues** under each epic, then **sub-issue tasks** per feature.
The script auto-detects sections and feature rows from this file in strict mode (requires backticked `ID` + explicit `Status`; skips `✅` rows):

| Task slug | When | What |
|-----------|------|------|
| `audit` | 🟡 partial only | Gap analysis vs spec |
| `spec` | ⬜ new features | Design handoff (`/spec-only`) |
| `oci` | most features | `crates/oci-core/` + tests |
| `runtime` | most features | `crates/runtime-api/` |
| `backend` | most features | `crates/backend-proot/` or `crates/backend-ptrace/` |
| `cli` | most features | `crates/cli/` |
| `verify` | all | `cargo test` / `cargo build` + acceptance |
| `docs` | all | README, backlog status, **feature-completed.md** |

**Workflow status** (labels on each issue): `status/todo` → `status/in-progress` (agent starts task) → closed when done.

```bash
./scripts/github-issue-status.sh in-progress 42      # mark issue #42 in progress
./scripts/github-issue-status.sh in-progress 43 42   # task #43 + parent #42
```

**cli** features skip `oci` and `backend`. **ops** features skip `oci`, `runtime`, and `backend`.

```bash
gh auth login
./scripts/create-feature-issues.sh --dry-run
./scripts/create-feature-issues.sh              # create epics + features + tasks
./scripts/create-feature-issues.sh --parents-only  # epics + features only, no tasks
./scripts/create-feature-issues.sh --only oci-registry-pull
./scripts/create-feature-issues.sh --only oci-registry-pull --quiet
```

Sub-issues are linked via GitHub GraphQL `addSubIssue` (works on gh 2.45+).
