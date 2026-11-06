# Guided cutover wizard

Requires a **standard Windows XAMPP** install with Apache and MariaDB registered as Windows services. **Portable XAMPP is not supported.**

The cutover wizard runs **one step at a time** from the desktop app. It persists progress in:

`{work-root}/cutover-wizard-session.json`

Assembly options: `{work-root}/cutover-wizard/assembly-profile.json` (use **Write default assembly profile** in the UI).

## Safety: production XAMPP is not modified by default

| Layer | Default |
|-------|---------|
| **Writes** (stop services, tree swap, rollback) | **Dry run** unless settings **Allow production cutover** + env `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`, or (GUI only) **Authorize production changes** |
| **Reads** (cold `mysql/data` copy, `httpd -t`) | **Dry run** unless **Allow reading production paths** + optional env `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1`, or (GUI only) **Authorize production changes** |
| **Work root only** | Gates, plans, service backup, staged promotion preview, assembly htdocs overlay |

**Authorize production changes (GUI):** the in-app alternative to the env var. It requires the app to be running as administrator (the wizard tab offers **Restart as administrator**) and the production XAMPP path typed exactly (case, slash style, and a trailing slash don't matter). It grants writes and reads for the **current session only**: it's bound to that session's production root, rollback root, and creation time, it's never saved, and it's cleared when the app closes or the session is reset. The CLI doesn't have this path; it keeps the env var.

**Administrator rights:** live Stop/Start production services, and Promote with preserved ACLs, refuse up front when the process isn't elevated. Promote checks this before renaming production.

Cold snapshot copies **to** `work-root/mysql-data-recovery/` (satisfies gate marker `ibdata1`). It **reads** the live datadir; stop MariaDB first (port 3306 free).

## Steps (in order)

1. Initialize session  
2. Run cutover gates — **pre-flight** scope: everything except the cold DB snapshot (which can only be taken once production is stopped, and which Promote requires). `NO_GO` fails the step and the wizard stays on it. The CLI `cutover gates` and the GUI readiness tab still run the full set.  
3. Write cutover plan JSON  
4. Backup Windows service configs  
5. Stop isolated test MariaDB  
6. **Assembly preview** — staged tree → `cutover-wizard/promotion-preview/`, then writes production configs into the preview (from the pristine pre-isolate copies when available, with every `test isolate` edit reversed: ports back to 80/3306, paths rooted at production, SSL/vhosts Includes re-enabled); optional htdocs overlay from latest backup per profile. Fails if any config still carries test-stack settings or work-folder paths. Promote re-runs the same check before touching production.  
7. **Review config differences** — confirms you've read `cutover-wizard/config-differences.json`, which Assembly preview writes. Production's `httpd-vhosts.conf` is carried over into the preview as-is. Everything else gets the new version's defaults, so the report lists settings only your current install has (not carried over), changed values, new defaults (for `php.ini`, `my.ini`, and the Apache confs), and files under `apache/conf` (certificates, extra confs) that would be left behind. Promote requires this step to have run after the latest Assembly preview.  
8. **Capture health baseline** — while production is still live: HTTP status of `http://localhost/` and each site folder in htdocs (redirects recorded, not followed), plus a MariaDB handshake on 3306 (no credentials). Saved to `cutover-wizard/health-baseline.json`. Read-only.  
9. Stop production services (dry run by default)  
10. **Cold DB snapshot** → `mysql-data-recovery` (runs after production services stop, since MariaDB must be stopped first)  
11. Promote tree (dry run by default). Refuses unless Assembly preview completed in this session, and refuses if the latest Cold DB snapshot attempt failed (a failed or cancelled copy can leave a partial snapshot that still contains `ibdata1`). Resyncs htdocs from the now-quiesced production tree, swaps production for the preview, then restores `mysql/data` from the cold snapshot. Copies use robocopy `/COPY:DAT` (data/attributes/timestamps only, not ACLs) by default — any custom NTFS permissions on folders under the old production tree (e.g. write access a PHP app needs on an uploads/cache directory) are **not** preserved unless `cutover wizard start --preserve-acls` was used to start the session, which switches the htdocs-resync and preview-to-production copies to `/COPY:DATSO` (also preserves ACLs/ownership). That requires running elevated; without it, robocopy reports per-file failures for the ACL/owner writes, which the wizard's existing partial-copy check (`require_robocopy_integrity`) then correctly blocks on rather than silently promoting with an incomplete copy. CLI: `cutover wizard start --preserve-acls`. GUI: the "Preserve NTFS ACLs/ownership on promote" checkbox on the Cutover wizard tab, set before clicking Start / reset session.  
12. Validate production: `httpd -t`, plus a check that the live configs point at the production root and ports, not the test stack or work folder (dry run until reads enabled)  
13. Start production services (dry run by default)  
14. **Post-cutover health check** — rechecks the baseline's URLs and MariaDB, retrying while services warm up. Anything that answered 2xx/3xx before and doesn't now (or MariaDB going from responding to not) fails the step; consider **Rollback production**. Skipped when Start production services didn't run live in this session.  
15. Complete — accepts the upgrade. After it, **Rollback production** refuses (as it does once an automatic upgrade is finalized): putting the old tree back would restore `mysql\data` from cutover day and silently undo every change made since.  

**Rollback production** is not part of the automatic forward sequence — it must be invoked explicitly (CLI `--step rollback_production`, or the dedicated confirm-gated button in the GUI), never auto-run as "the next step" after a successful cutover. See [Rollback](#rollback) below.

## Assembly profile

```json
{
  "overlay_htdocs_from_latest_backup": true
}
```

When true, assembly preview overlays `backups/<latest>/files/htdocs` onto the promotion preview after copying staged XAMPP.

## Rollback

Rollback runs only if `promote_live_completed` is true in the session (set after a **live** promote step). It moves the current production tree aside under `cutover-wizard/displaced-promoted-*` and renames `rollback_root` back to production. If the file swap succeeds but Apache/MySQL cannot be confirmed running afterward, the step **fails** (files are already restored — start services manually, then verify the site).

Rollback refuses once the upgrade has been accepted (wizard **Complete**, or **Finalize** on the automatic upgrade's last page). Before its renames it stops only for a `mysqld.exe` running from the install or the rollback folder; an unrelated MariaDB elsewhere, or the work folder's test copy, doesn't block it.

## CLI

```powershell
xampp-toolbox cutover wizard list-steps --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard start --work-root D:\xampp-toolbox-work --xampp-root D:\xampp
xampp-toolbox cutover wizard write-profile --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard run --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard run --work-root D:\xampp-toolbox-work --step run_gates
xampp-toolbox cutover wizard status --work-root D:\xampp-toolbox-work
```

Pass `--allow-production-reads` / `--allow-production-cutover` on `start` and `run` when you intend live steps (still requires env vars for actual reads/writes). Or use `scripts\wizard.ps1 -CutoverWizard`.

`start` requires `--xampp-root`: a session is never bound to an auto-detected install. `run --allow-production-cutover` also requires the session's folder typed again with `--confirm-root D:\xampp`, and refuses a `--xampp-root` that names a different install than the session's.
