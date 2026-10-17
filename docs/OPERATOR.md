# Operator notes (xampp-migrate)

Short reference for running upgrades safely. For the full automatic flow see [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) and [GUI.md](GUI.md).

## One work-root, one orchestrator

Only one process should mutate a work-root at a time. While an **automatic upgrade** holds `autopilot-run.lock`, or a **cutover wizard** step holds `cutover-wizard-session.lock`, other backup/stage/wizard commands on that work-root are refused with a clear error. Stale locks (dead PID) are removed automatically.

## Authorizing production changes

| Path | What you need |
|------|----------------|
| **CLI** | `allow_production_cutover` / read flags in settings **and** `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` / `XAMPP_MIGRATE_ALLOW_PRODUCTION_READS=1` |
| **Advanced GUI** | Restart as administrator, type the production path to authorize (session-bound; not saved to disk) |
| **Automatic upgrade (page 9)** | Administrator + typed path per attempt only; not stored in app state |

## Database cutover vs SQL backups

- **SQL backups** under `work-root/backups/` are for verify, rehearsal, and test import.
- **Live cutover** copies the cold `mysql/data` tree to `mysql-data-recovery` and restores it at promote. MariaDB must be fully stopped; the tool checks services, port 3306, and running `mysqld.exe` (scoped to production, the work-folder test instance, or unknown paths fail closed).

## Health checks and rollback

Before cutover, a **baseline** probes `http://localhost[:port]/` and top-level `htdocs` folders (default vhost only; not every named vhost). After upgrade, the same URLs are compared. Regressions can trigger **automatic rollback** when enabled on page 9. You can disable rollback on site-check failures only while keeping rollback on swap/service failures.

See [HEALTH_CHECKS.md](HEALTH_CHECKS.md) for detail.

## Latest backup

After each successful backup, `work-root/latest-backup.json` points at the folder. Stage/verify prefer this over lexicographic sort under `backups/`.

## After code changes

Run `.\scripts\check.ps1 -IncludeUiSmoke`, then your manual **M6** VM rehearsal ([AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) § Next).
