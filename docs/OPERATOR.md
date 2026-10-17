# Operator notes (xampp-migrate)

Short reference for running upgrades safely. For the full automatic flow see [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) and [GUI.md](GUI.md).

## Supported installs

**Standard Windows XAMPP only** — Apache and MariaDB must be registered as Windows services whose binaries live under your production folder (service names may differ from `Apache2.4` / `mysql`). **Portable XAMPP is not supported**; there is no manual service workaround in this tool.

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

### Weak HTTP baseline

If no probe URL returned 2xx/3xx at baseline capture, promote requires an explicit **weak baseline** acknowledgment. Post-cutover health checks are stricter when you add URLs to `cutover-wizard/health-probes.json` — configure those probes (and optional `body_contains`) before promoting if the live site was already flaky.

### Redirects and probe URLs

Health checks do **not** follow HTTP redirects. If `http://127.0.0.1/` redirects to a hostname or another path, add the URL that actually answers (or a `Host` header via probe specs) in `health-probes.json`.

## Promote and large `htdocs` trees

Before promote, the wizard reconciles production `htdocs` against the promotion preview (depth **12**, up to **100 000** files by default). Deeper or larger trees fail with an error naming `XAMPP_MIGRATE_HTDOCS_RECONCILE_DEPTH` and `XAMPP_MIGRATE_HTDOCS_RECONCILE_MAX_FILES`. Raising those values weakens the check — prefer narrowing the assembly profile or splitting content only when you understand the tradeoff.

## Robocopy and backups

Backup, assembly preview, and promote treat robocopy **failed file** counts as hard failures (exit codes 0–7 alone are not enough). If backup or preview fails with “robocopy reported N failed file(s)”, check `robocopy.log` under the backup or `cutover-wizard/` folder: common causes are files locked by Apache/MySQL, antivirus, or missing elevation for ACL-preserving promote (`--preserve-acls`).

## Cold DB snapshot inventory

By default the cold datadir copy records **critical** MariaDB files plus total file count/size (not a full per-file hash of every table file). Set `XAMPP_MIGRATE_FULL_SNAPSHOT_INVENTORY=1` before snapshot if you want a full hash walk (slower on large datadirs).

## Pinning a new XAMPP version

`release pin <version> --approve` cross-checks SourceForge’s MD5 when the feed publishes one. If the feed has **no** MD5, approve is refused unless you pass **`--without-feed-md5`** (GUI: second confirmation after **Refresh online**). Trust is still anchored on the SHA256 computed from your download.

## Latest backup

After each successful backup, `work-root/latest-backup.json` points at the folder. Stage/verify prefer this over lexicographic sort under `backups/`.

## After code changes

Run `.\scripts\check.ps1 -IncludeUiSmoke`, then your manual **M6** VM rehearsal ([AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) § Next).
