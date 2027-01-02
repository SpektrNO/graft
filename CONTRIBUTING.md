# Contributing to Graft

Thanks for helping build Graft. This guide describes **how we work on the project** — setup, feature flow, verification, and pull requests. For the product overview and build commands, see [README.md](README.md).

## Prerequisites

- Rust 1.87 or newer (`cargo`, `rustc`). Locked `ruzstd` 0.8.3 needs that version.
- [GitHub CLI](https://cli.github.com/) (`gh`) for issue workflow (optional but recommended)

Clone the repo, then follow [README.md — First run](README.md#first-run) on Termux or [README.md — Build and test](README.md#build-and-test) on a Linux host. On Termux, `./scripts/setup-termux.sh` installs missing packages and `./scripts/setup-termux.sh --check` only reports them.

Set `GH_TOKEN` in `.env` (see `.env.example`) or run `gh auth login` before using the issue scripts. For Project board **Status** sync, also run `gh auth refresh -h github.com -s read:project,project` and configure `GITHUB_PROJECT_*` via `./scripts/github-project-discover.sh` (see [docs/github-workflow.md](docs/github-workflow.md)).

---

## Repository layout

```
crates/
  oci-core/          Registry, store, layer extract, image config, vfs_policy (no ptrace)
  runtime-api/       RuntimeSpec and RuntimeBackend
  backend-proot/     Termux proot backend
  backend-ptrace/    Native aarch64 ptrace rewriter (unsafe confined to src/sys/)
  cli/               graft binary
docs/
  feature-backlog.md     Planned features
  feature-completed.md   Shipped features log
  github-workflow.md     Issue hierarchy, scripts, PR checklist
  handoffs/              Active spec + implementation notes
scripts/                 Termux setup, issue sync, and feature completion
```

**Rule of thumb:** image pull, extract, and path policy live in `oci-core` and are tested there. Backends execute a `RuntimeSpec`. The CLI parses arguments and selects a backend. Do not put ptrace in `oci-core`.

---

## How features are built

Work is **segmented by feature id** (e.g. `oci-registry-pull`, `ptrace-device-probe`). Each row in [docs/feature-backlog.md](docs/feature-backlog.md) links to its spec.

### Typical flow

1. **Pick or create tracking** — find the feature in the backlog or load its GitHub parent issue.
2. **Spec** — design intent lands in `docs/handoffs/current.md`.
3. **Implement in layers** — `oci` → `runtime` → `backend` → `cli`, one task at a time.
4. **Verify** — `cargo test --workspace`, `cargo build --workspace`, manual acceptance from the handoff.
5. **Document** — update README or `docs/` when behavior or commands change; mark the feature ✅ in the backlog.
6. **Open a PR** — close **task** sub-issues as they finish; leave the **parent feature** open with `Closes #<feature>` in the PR so it auto-closes on merge.

Active handoff: [docs/handoffs/current.md](docs/handoffs/current.md). Before starting the **next** feature, the supervisor verifies the prior handoff is `done`, backlog ✅, and task sub-issues closed, then archives to `docs/handoffs/archive/YYYY-MM-DD-<feature-id>.md`.

### GitHub issues

Issues mirror the backlog:

```
Section epic
└── Feature issue     [feature-id] Title
    └── Task issues   [feature-id/slug] audit | spec | oci | runtime | backend | cli | verify | docs
```

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs` (skip layers that do not apply).

**Full script reference, label conventions, and PR close checklist:** [docs/github-workflow.md](docs/github-workflow.md).

Quick commands:

```bash
./scripts/load-feature-issue.sh <feature-id>          # show parent + open tasks
./scripts/github-issue-status.sh in-progress <task#> <parent#>  # labels + Project Status
./scripts/github-project-discover.sh SpektrNO         # print GITHUB_PROJECT_* for .env
./scripts/record-feature-complete.sh <feature-id>     # docs only — backlog + completed log
```

`github-issue-status.sh` also updates the GitHub Project **Status** field when `GITHUB_PROJECT_*` is set (see [docs/github-workflow.md](docs/github-workflow.md)). `record-feature-complete.sh` does **not** close GitHub issues. Close **task** sub-issues as work finishes; keep the **parent feature** open until PR merge (`Closes #<feature>` in the PR body).

---

## Implementation guidelines

### OCI core (`crates/oci-core`)

- Registry, content store, layer extract, image config, and guest path policy.
- Keep this crate free of ptrace so host unit tests can run on Linux.
- Contained extract: resolve paths inside the destination root; do not rely on string prefix checks alone.

### Runtime API (`crates/runtime-api`)

- `RuntimeSpec` and `RuntimeBackend` are the contract between the CLI and a backend.
- Backends implement the trait; they do not parse CLI flags.

### Backends (`crates/backend-proot`, `crates/backend-ptrace`)

- Phase 1 runs guests with Termux `proot`.
- Phase 2 replaces `proot` with the native ptrace backend. Unsafe ptrace wrappers stay in `backend-ptrace/src/sys/`.
- Do not document the native backend as a sandbox.

### CLI (`crates/cli`)

- Argument parsing, backend selection, and process exit status.
- `anyhow` belongs here; libraries use `thiserror`.

### Scope discipline

- One feature, one focused PR when possible.
- Match existing naming, types, and file layout.
- Scaffold crates stay stubs until a feature implements them. Do not grow a backend ahead of its backlog slice.

---

## Testing and verification

Before opening a PR:

```bash
cargo test --workspace
cargo build --workspace
```

Check the handoff **Verification** section for feature-specific manual steps. Device work (ptrace, Termux `proot`, 16 KB pages) is verified on the phone; host tests cover `oci-core` and path policy.

---

## Pull requests

1. Branch from `main` (e.g. `feature/oci-registry-pull`).
2. Keep commits focused; write messages that explain **why**, not just what changed.
3. In the PR description: summary, test plan, and any host or device notes.
4. Close open **task** sub-issues as they finish; do **not** close the parent feature — put `Closes #<feature>` in the PR body so merge auto-closes it. See [docs/github-workflow.md — Feature done + PR open](docs/github-workflow.md#feature-done--pr-open).
5. Run `./scripts/record-feature-complete.sh <feature-id>` after the handoff status is `done`.

Merging a PR with `Closes #<feature>` (and a linked feature branch) auto-closes the parent feature issue.

---

## Working with Cursor agents (optional)

Two **manually selected** pipelines share branch/issue/PR hygiene:

| Command | Mode | Effect |
|---------|------|--------|
| `/spec-and-implement <feature-id>` | **full** | Branch → Task specifier → (confirm unless `— full`) → Task implementer → PR |
| `/spec-and-implement <feature-id> --lean` | **lean** | Branch → thin handoff + implement **in this chat** → PR |
| `/lean-implement <feature-id>` | **lean** | Same as `--lean` (no pause) |
| `/spec-only <feature-id>` | **full** | Branch → Task `design-specifier` → handoff |
| `/implement-handoff` | **full** | Branch → Task `developer-implementer` → PR |
| `/implement-handoff --lean` | **lean** | Branch → implement in-chat → PR |

| Role | Definition |
|------|------------|
| Supervisor | `.cursor/rules/spec-implement-orchestrator.mdc` + `.cursor/skills/spec-and-implement/SKILL.md` |
| Spec worker (full) | Task `design-specifier` |
| Implement worker (full) | Task `developer-implementer` |
| Lean | Supervisor does thin handoff + code; no Task workers |

**Full** = quality / isolation (new runner behavior, unclear acceptance). **Lean** = token-efficient (small fixes, docs, one-crate changes). Do not auto-pick from feature id — the slash / `--lean` flag chooses.

Shared: Phase 0-pre archive, `feature/<id>`, close **task** issues only, commit/push per task (or lean layers), PR with `Closes #<feature>`. Never close the parent feature in the pipeline.

**GitHub from agents:** use `required_permissions: ["full_network"]` (retry `["all"]`) for `gh` / issue scripts. Sandbox `Forbidden` ≠ missing issues.

---

## Documentation

| When | Update |
|------|--------|
| New or changed runner behavior | [README.md](README.md) and `docs/` when the choice is lasting |
| Feature shipped | [docs/feature-completed.md](docs/feature-completed.md) + ✅ in [feature-backlog.md](docs/feature-backlog.md) |
| Issue / PR workflow | [docs/github-workflow.md](docs/github-workflow.md) |

---

## Questions

- **Issue scripts and PR checklist** — [docs/github-workflow.md](docs/github-workflow.md)
- **What to build next** — [docs/feature-backlog.md](docs/feature-backlog.md)

Open a GitHub issue on [SpektrNO/graft](https://github.com/SpektrNO/graft) for bugs or feature discussion tied to a backlog id when possible.
