# Handoff: {{title}}

**Status:** spec | implementing | done | blocked  
**Created:** {{date}}  
**Design agent:** spec complete  
**Developer agent:** pending

## GitHub tracking

| Field | Value |
|-------|-------|
| Feature id | `{{feature_id}}` |
| Parent issue | #{{parent_number}} — {{parent_url}} |
| Open tasks | `spec`, `oci`, … (update as closed) |

Task order: `audit` → `spec` → `oci` → `runtime` → `backend` → `cli` → `verify` → `docs`

## Intent

One sentence: what the runner, CLI, or operator should be able to do.

## Behavior spec

| Field | Value |
|-------|-------|
| Trigger | When does this activate? |
| Inputs | Images, flags, paths, device constraints |
| Outputs | Files, exit status, CLI text |
| Acceptance | Observable pass/fail criteria |

## Crate contract (if any)

Fields or APIs another crate must expose.

| Field | Type | Source | Notes |
|-------|------|--------|-------|
| e.g. `RuntimeSpec.rootfs` | path | CLI / image config | guest root |

## Touchpoints

- Crates or files likely to change (best guess; dev agent confirms)
- Host tests vs device tests
- Must not contradict [README.md](../../README.md) workspace boundaries (`oci-core` stays free of ptrace)

## Out of scope

What this handoff explicitly does **not** include.

---

## Implementation result

*(Developer agent fills this section.)*

### Changes

-

### Verification

- [ ] How tested
- [ ] What remains manual (including device checks)

### Deviations from spec

- None / list with rationale

### Follow-ups

-
