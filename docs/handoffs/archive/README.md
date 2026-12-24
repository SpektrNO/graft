# Handoff archive

Completed or superseded handoffs moved out of [`current.md`](../current.md) so the active slot stays free for the next feature.

**Naming:** `YYYY-MM-DD-<feature-id>.md` (date from handoff **Created** field).

**When to archive (supervisor Phase 0-pre):** Before `/spec-only` or `/spec-and-implement` for a **new** feature:

1. Prior handoff **Status** is `done`
2. That feature is **✅** in [`feature-backlog.md`](../feature-backlog.md)
3. All **task** sub-issues are closed (`load-feature-issue.sh`; parent may still be open until PR merge)
4. Then: `mv current.md archive/YYYY-MM-DD-<feature-id>.md` and leave a fresh slot for the next handoff

Do not archive over an incomplete prior feature — finish or get explicit user confirmation first.
