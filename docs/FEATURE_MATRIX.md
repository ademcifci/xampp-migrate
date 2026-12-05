# Feature matrix

## Current capabilities

Current version: 3.5.2. Kept PHP versions (3.4), PHP settings, extension controls
and verified Xdebug installation (3.3) are part of the desktop shell. 3.5.0 added
Install as services and opt-in patch notices. Windows VM qualification remains
separate and open.

| Capability | Status |
|---|---|
| Full upgrade, PHP, MariaDB and phpMyAdmin updates; local HTTPS and domains | Implemented in GUI and CLI; Windows VM qualification remains open |
| Tomcat update, FileZilla migration guide, Mercury power controls and Mailpit test mail | Implemented; service, task and migration paths still need Windows VM qualification |
| Servers inventory and supported Start, Stop and Restart; ordered Start all / Stop all | Implemented in GUI and CLI; isolated detached Tomcat lifecycle passed locally, full Windows VM qualification pending |
| Unified log viewer | Built (3.2): CLI queries and desktop filters/counts/timeline/paging/copy/follow, bounded automatic discovery and exact-file session approval implemented. Full filtered clipboard copy and UTF-8 text/JSON export include filters and coverage; export uses a native Save dialog and protects source logs. Supported registered MariaDB/Apache/Tomcat configuration selection is implemented; pre-build runtime/trust qualification is complete ([evidence](LOG_VIEWER_3_2_QUALIFICATION.md)); Windows VM qualification remains pending. See [progress and limits](LOG_VIEWER_3_2_PLAN.md). |
| PHP settings, extension on/off controls and Xdebug | Built and verified as 3.3.0 in GUI and CLI; Windows VM qualification pending |
| Side-by-side PHP versions | Built and verified locally as 3.4.0: GUI/CLI install, switch, rollback, Keep installed, removal, backup/carry settings and explicit end-of-life installs. Real isolated switching, rollback and removal passed with two PHP patch versions; cross-line, installer and full-upgrade/restore VM combinations remain pending. |
| Install as services: Home button and `services status\|install\|remove`; registers `Apache2.4` and `mysql`, records them in `service-setup.json`, and removes only those | Built (3.5.0); Windows VM qualification pending |
| Opt-in patch notices (Settings, App; setting `check_patch_releases`): the Current stack card names a newer PHP or MariaDB patch on the installed line, text only | Built (3.4.4; moved to the App card in 3.5.0), off by default |
| Windows CI | Runs on pushes to main/master, pull requests and manual dispatch ([workflow](../.github/workflows/ci.yml)) |

See [the current handoff](../NEXT_SESSION.md) for build status. The tables below preserve earlier feature and qualification history.

## Historical component-update feature branch (2026-10-31)

| Capability | Status |
|---|---|
| Two-level component chooser; existing PHP updater | Implemented |
| phpMyAdmin checks, trusted releases, comparison baselines and file/config preparation | Implemented |
| phpMyAdmin storage checks and explicitly approved missing-table CREATE operations | Implemented; no ALTER, database/user creation or grant changes |
| Preserved-config runtime check, cookie/token login and file-bound readiness | Implemented; skipped login requires explicit acknowledgement |
| phpMyAdmin installation, automatic rollback, crash recovery and finalization | Implemented; typed-root/write authorization and retained rollback copy |
| phpMyAdmin GUI including startup recovery | Implemented and covered by mocked-IPC UI smoke tests |
| Complete phpMyAdmin backend-stack qualification | Disposable copied Apache/PHP/MariaDB, official 5.2.1/5.2.3, synthetic data and warm opcache |
| Windows VM/installer acceptance | Still deferred; local qualification is separate |
| MariaDB updater (check, prepare, switch, tablespace repair, rollback, finalize; GUI + CLI) | Implemented; exercise on a copy before production |

See the [phpMyAdmin guide](PHPMYADMIN_UPDATE_GUIDE.md) and
[completion/handoff record](archive/COMPONENT_UPDATES_PROGRESS.md). This section records the earlier milestone; current work is reflected above.

## Historical capabilities (1.0.x; reviewed 2026-11-13)

| Capability | Status |
|------------|--------|
| Standard Windows XAMPP (Apache + MariaDB as Windows services for the install folder) | Supported |
| Portable XAMPP | Unpacked (.zip/.7z) XAMPP on a fixed NTFS drive is supported only by registering it with Install as services (3.5.0); true portable use (USB stick) is **not supported** |
| CLI: discover, audit, plan, backup, verify, stage, prepare, config-package | Done |
| CLI: `release list` / `release pin` (live SourceForge discovery, SHA256 trust pinning beyond 8.2.12; `--without-feed-md5` when feed omits MD5) | Done |
| CLI: test stack (isolate, validate, db-*, apache-smoke) | Done |
| CLI: WordPress scan, readiness, configure-db, prepare-http (preview/approve) | Done |
| CLI: rehearse, cutover plan/gates/backup-services/execute (blocked) | Done |
| CLI: `cutover wizard` (list-steps, start, run [`--step`/`--force-step`], status, write-profile), `--preserve-acls`, `stage --force` | Done |
| CLI: `cutover wizard` corrupt-db-candidates/stage-corrupt-db-actions/service-registrations/confirm-service-registrations | Done |
| Tauri GUI (tabs + cutover wizard + safety flags), version picker (list/refresh/pin), `--preserve-acls` checkbox, operator tuning in Settings (htdocs reconcile limits, full cold DB inventory, remote health URLs; env overrides at launch; a consolidated **Settings** mode card, 1.0.0) | Done |
| Guided cutover wizard (session, dry-run, assembly profile, rollback step) | Done |
| Pre-gate `HandleCorruptDatabases` (repair/exclude databases that fail backup verification, `BackupScope::FullExceptConfirmedCorrupt`) and `ReviewServiceRegistrations` steps; GUI "view/run a step out of sequence" override (1.0.0) | Done |
| Wizard session locking (`cutover-wizard-session.lock`, stale-PID recovery) | Done |
| Apache/MySQL service name resolution by image path (not hardcoded `Apache2.4`/`mysql`); service-backup gate matches resolved names | Done |
| Promotion preview gets production-correct configs (isolate edits reversed), checked again before Promote and in Validate production | Done |
| Production vhosts carried over; `config-differences.json` report + required Review config differences step | Done |
| Differences report recomputed from the preview when opened and before the automatic upgrade; stock vendor/installer content not counted as lost; grouped in the GUI (1.0.3) | Done (not yet verified on the VM) |
| Test-stack isolation rewrites the stock `"/xampp/..."` roots so `DocumentRoot` can't resolve to production (1.0.3) | Done (not yet verified on the VM) |
| Assembly preview preload anchor matched against the production root the preview config was rewritten to (1.0.3) | Done (not yet verified on the VM) |
| Wizard pre-flight gates (blocking `NO_GO`), health baseline + post-cutover health check steps | Done |
| `health-probes.json` optional `body_contains` per URL | Done |
| Site check counts a page that now shows a PHP fatal or parse error behind HTTP 200 as a regression (PHP's own format and Xdebug's; HEALTH_CHECKS.md) | Done (2.0.9; Xdebug format 2.0.10) |
| Admin-rights checks for live service steps; GUI Restart as administrator | Done |
| Progress + Cancel for backup, stage, pin, wizard steps (safe cancel points; partial outputs cleaned up) | Done |
| Robocopy `files_failed` enforced on backup, assembly preview, promote (`require_robocopy_integrity`) | Done (v0.7.3) |
| GitHub Actions CI (`windows-latest`, `scripts/check.ps1`) | Done; push to main/master, pull requests and manual dispatch (see current table above) |
| Automatic upgrade: preparation-phase orchestrator (`src/autopilot/`) | Done |
| Code signing of release binaries (CLI, desktop app, installers) | Not planned: releases ship unsigned, with SHA-256 hashes (decided 2026-10-16, confirmed 2026-11-06 with the signing hook removed; AUTOMATED_MODE_PLAN.md Q8). Unsigned builds trigger antivirus false positives (ESET "ML/Augur"); see README, "Antivirus false positives" |
| Automatic upgrade: installer-style GUI, pages 1–8 (mode chooser, folders, version, database, options, pre-flight checks, preparing, test results) + Resume page | Done |
| Automatic upgrade: cutover (pages 9–10): typed confirmation + administrator, rehearsal, live run with services restarted on an early failure, point-of-no-return handling | Done, but not yet run live (M6) |
| Automatic upgrade: auto-rollback after a failed swap (incl. health regressions), Put my old XAMPP back / Recover after a crash, Finished page with Finalize (optional delete of the old install) | Done, but not yet run live (M6) |
| Pre-flight checks: folders (incl. rollback on the same drive), ports, Windows services, admin rights, audit, disk space (staged-tree size from pin/staged/archive when known), PHP and MariaDB security-support warnings, PHP/MariaDB/phpMyAdmin downgrade checks | Done (`autopilot::run_preflight`) |
| Finished page names an out-of-support PHP or MariaDB in the new XAMPP and the component mode that fixes it | Done (2.0.10) |
| Every backup folder holds a generated `HOW-TO-RESTORE.txt`; GUI **Open backup folder**; the old-install delete confirmation names the backup | Done (2.0.10); restore drill is a launch-gate item |
| Work-root exclusivity (`autopilot-run.lock` vs wizard lock cross-check) | Done (`work_root_guard`) |
| Scoped `mysqld` gate + post-stop quiescence before cold snapshot | Done (`services::cutover_mysqld_block_reason`, `wait_for_production_mariadb_quiescence`) |
| `latest-backup.json` pointer; automatic cutover stops test stack first; optional rollback on HTTP regression only | Done |
| Production writes | Opt-in: settings + `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`, or in the GUI authorize (administrator + typed production path; applies to wizard, component updates, and local domains for that install until revoked or the app closes) |
| Production reads (cold snapshot, httpd -t) | Opt-in: settings + `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1`, or the same in-app authorization |
| One-shot automated cutover execute | Intentionally blocked |
| Rich per-site assembly / vhost merge rules | Partial (`overlay_htdocs_from_latest_backup` only) |
| PowerShell `scripts/wizard.ps1` | Minimal audit/plan/gates wrapper |
| Automated tests: unit (library + GUI commands) + integration (`tests/*.rs`: fake ZIP staging, real-robocopy backup/verify, wizard dry-run) + Playwright UI smoke | Done locally via `scripts/check.ps1` |
| Remote CI (GitHub Actions on Windows) | Push to main/master, pull requests and `workflow_dispatch` (see `.github/workflows/ci.yml`) |

## Safety model (summary)

- Default wizard/CLI run: **no production writes**; production-affecting steps return **dry run** + planned commands.
- Work-root artifacts: backups, staged tree, promotion preview, `mysql-data-recovery`, reports, session JSON, `known-releases.json`, `cutover-wizard-session.lock`.
- See [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md) and [GUI.md](GUI.md).

## Release trust model

- Builtin, hand-verified seed (8.2.12) + user pins in `known-releases.json`; `stage` only ever trusts what's in that table.
- `release pin <version> --approve`: downloads, computes SHA256 locally (the real trust anchor), cross-checks SourceForge's published MD5 when available.
- `release list` (offline, pinned only) / `release list --online` (live SourceForge feed, flags unpinned versions).

## WordPress rollout

- Catalog: `wordpress-rollout-catalog.json` (`wordpress init-catalog`)
- Test MariaDB on **3307** with imported SQL from backup
- **configure-db** / **prepare-http**: staged tree; `--approve` to apply
- Site discovery is recursive with cycle protection (`discover::find_wp_config_paths`), shared by `audit`/`plan`'s count and the full `wordpress scan` — the two no longer disagree about nested installs

## Rehearse & gates

- Read-only checklists; **gates** exit code 2 on `NO_GO`
- Cold datadir marker: `work-root/mysql-data-recovery/ibdata1` (wizard step or manual)
