# Feature matrix

## v0.7 (current)

| Capability | Status |
|------------|--------|
| CLI: discover, audit, plan, backup, verify, stage, prepare, config-package | Done |
| CLI: test stack (isolate, validate, db-*, apache-smoke) | Done |
| CLI: WordPress scan, readiness, configure-db, prepare-http (preview/approve) | Done |
| CLI: rehearse, cutover plan/gates/backup-services/execute (blocked) | Done |
| CLI: `cutover wizard` (list-steps, start, run, status, write-profile) | Done |
| Tauri GUI (tabs + cutover wizard + safety flags) | Done |
| Guided cutover wizard (session, dry-run, assembly profile, rollback step) | Done |
| Production writes | Opt-in: setting + `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` |
| Production reads (cold snapshot, httpd -t) | Opt-in: setting + `XAMPP_MIGRATE_ALLOW_PRODUCTION_READS=1` |
| One-shot automated cutover execute | Intentionally blocked |
| Rich per-site assembly / vhost merge rules | Partial (`overlay_htdocs_from_latest_backup` only) |
| PowerShell `scripts/wizard.ps1` | Minimal audit/plan/gates wrapper |

## Safety model (summary)

- Default wizard/CLI run: **no production writes**; production-affecting steps return **dry run** + planned commands.
- Work-root artifacts: backups, staged tree, promotion preview, `mysql-data-recovery`, reports, session JSON.
- See [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md) and [GUI.md](GUI.md).

## WordPress rollout

- Catalog: `wordpress-rollout-catalog.json` (`wordpress init-catalog`)
- Test MariaDB on **3307** with imported SQL from backup
- **configure-db** / **prepare-http**: staged tree; `--approve` to apply

## Rehearse & gates

- Read-only checklists; **gates** exit code 2 on `NO_GO`
- Cold datadir marker: `work-root/mysql-data-recovery/ibdata1` (wizard step or manual)
