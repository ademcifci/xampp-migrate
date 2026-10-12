# Guided cutover wizard

The cutover wizard runs **one step at a time** from the desktop app. It persists progress in:

`{work-root}/cutover-wizard-session.json`

Assembly options: `{work-root}/cutover-wizard/assembly-profile.json` (use **Write default assembly profile** in the UI).

## Safety: production XAMPP is not modified by default

| Layer | Default |
|-------|---------|
| **Writes** (stop services, tree swap, rollback) | **Dry run** unless settings **Allow production cutover** + env `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` |
| **Reads** (cold `mysql/data` copy, `httpd -t`) | **Dry run** unless **Allow reading production paths** + optional env `XAMPP_MIGRATE_ALLOW_PRODUCTION_READS=1` |
| **Work root only** | Gates, plans, service backup, staged promotion preview, assembly htdocs overlay |

Cold snapshot copies **to** `work-root/mysql-data-recovery/` (satisfies gate marker `ibdata1`). It **reads** the live datadir; stop MariaDB first (port 3306 free).

## Steps (in order)

1. Initialize session  
2. Run cutover gates  
3. Write cutover plan JSON  
4. Backup Windows service configs  
5. **Cold DB snapshot** → `mysql-data-recovery`  
6. Stop isolated test MariaDB  
7. **Assembly preview** — staged tree → `cutover-wizard/promotion-preview/`; optional htdocs overlay from latest backup per profile  
8. Stop production services (dry run by default)  
9. Promote tree (dry run by default)  
10. Validate production `httpd -t` (dry run until reads enabled)  
11. Start production services (dry run by default)  
12. **Rollback production** — restores rollback path if a live promote was recorded  
13. Complete  

## Assembly profile

```json
{
  "overlay_htdocs_from_latest_backup": true
}
```

When true, assembly preview overlays `backups/<latest>/files/htdocs` onto the promotion preview after copying staged XAMPP.

## Rollback

Rollback runs only if `promote_live_completed` is true in the session (set after a **live** promote step). It moves the current production tree aside under `cutover-wizard/displaced-promoted-*` and renames `rollback_root` back to production.

## CLI

```powershell
xampp-migrate cutover wizard list-steps --work-root D:\xampp-migrate-work
xampp-migrate cutover wizard start --work-root D:\xampp-migrate-work --xampp-root D:\xampp
xampp-migrate cutover wizard write-profile --work-root D:\xampp-migrate-work
xampp-migrate cutover wizard run --work-root D:\xampp-migrate-work
xampp-migrate cutover wizard run --work-root D:\xampp-migrate-work --step run_gates
xampp-migrate cutover wizard status --work-root D:\xampp-migrate-work
```

Pass `--allow-production-reads` / `--allow-production-cutover` on `start` and `run` when you intend live steps (still requires env vars for actual reads/writes). Or use `scripts\wizard.ps1 -CutoverWizard`.
