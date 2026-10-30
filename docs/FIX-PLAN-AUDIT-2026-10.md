# Fix plan — fresh code audit (2026-10-17)

Follow-ups from the independent code review. Implement in order A→E; run `.\scripts\check.ps1` after each logical chunk.

## A — `latest_backup_dir` strictness

- Add `resolve_latest_backup(work_root, policy)` in `backup.rs`.
- **PointerOnly**: only `latest-backup.json` when valid.
- **PreferPointer**: pointer, else exactly one manifest dir, else error if ambiguous.
- Use strict policy for promote, stage (implicit backup), cutover gates, autopilot verify.
- Tests: pointer wins; ambiguous dirs error; stale pointer ignored.

## B — Rollback path when configured path exists

- **Strict** `resolve_rollback_root`: non-empty configured path that exists → error (no silent `before-upgrade` fallback).
- Empty configured → `unique_sibling_original` as today.
- `suggest_rollback_root` / `suggest_rollback_path` for UI prefill only.
- Align autopilot + wizard error messages.

## C — Htdocs reconcile limit UX

- Structured `HtdocsReconcileLimitExceeded` in `file_inventory.rs`.
- Assembly preview writes summary + risk into report JSON.
- Promote errors reference limits, counts, assembly report path.
- GUI parses `HTDOCS_RECONCILE_LIMIT` prefix for a clearer panel.

## D — Tauri mutation / `run_job`

- `require_no_background_job` on sync mutators.
- Async + `run_job`: `cutover_wizard_start`, `acknowledge_weak_baseline`, `write_profile`, `run_wordpress_init_catalog`, `autopilot_start_test_site`.
- UI: disable actions while job running where needed.

## E — Remove dead `run_cutover_execute` IPC

- Remove from Tauri handler; keep library + CLI `execute_cutover`.
- Update `docs/GUI.md`.

## Regression checklist

- [x] Backup writes pointer; extra folders under `backups/` do not steal “latest”.
- [x] Promote/stage blocked when pointer missing and backups ambiguous.
- [x] Wizard/autopilot fail if configured rollback path exists.
- [x] Htdocs over limit: clear message before/at promote.
- [x] Cannot start wizard during an active job.
- [x] `cargo test` + UI build green (`cargo test --workspace`, `npm run build`).
