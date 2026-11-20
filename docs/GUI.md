# XAMPP Toolbox — Tauri desktop app

## Prerequisites

- Windows 10/11
- Standard Windows XAMPP with Apache/MariaDB registered as Windows services (**not** portable XAMPP). The XAMPP installer doesn't register them; tick the **Service** box next to Apache and MySQL in the XAMPP Control Panel, run as administrator.
- [Rust](https://rustup.rs/)
- [Node.js](https://nodejs.org/) 20+ (you have npm)
- [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (usually preinstalled on Windows 11)

## Development

```powershell
cd D:\dev\XAMPP-Upgrade\xampp-migrate
npm install
npm run tauri:dev
```

This starts Vite on port **1420** and opens the **XAMPP Toolbox** window.

On launch the app asks which mode to use. If an automatic upgrade is already under way in the work folder, it skips the question and opens that run (the Resume page, or the test results if preparation finished or paused). Likewise a PHP switch that's unfinished or waiting to be finalized opens Update PHP only on its Finished page.

**Automatic upgrade** (`ui/src/autopilot.ts`) is installer-style: Welcome → Folders → New version → Database → Options → Pre-flight checks → Preparing → Test results → Ready to upgrade → Upgrading → Finished. Back works up to the pre-flight checks; from Preparing on it's forward-only. Preparation runs unattended with progress and Cancel, and never changes production. A failed or cancelled run can be resumed from the task that stopped. By default preparation pauses once the test copy is running, with its web server up on `http://127.0.0.1:8080/`, so you can try your sites on the new version; **I've finished testing, continue** stops it and carries on.

**Ready to upgrade** is the only page that authorizes changing production. It needs administrator rights (it offers **Restart as administrator**, and the elevated app reopens on this page), a "reviewed the settings that won't carry over" checkbox (the list behind it is recomputed when the results page opens and shows collapsible groups: settings missing from the new files, your own files not copied, files the new install replaces, files that couldn't be compared, then a review-only list), and the XAMPP folder typed exactly. The confirmation is used for that one attempt and never saved. **Rehearse first** runs the same steps with every production step as a dry run. On **Upgrading**, Cancel works until the production swap starts. A failure before the swap restarts Apache and MariaDB and changes nothing. A failure after it (including the after-upgrade site check finding a regression) puts the old install back automatically, unless that option on Ready to upgrade was unticked; then, or if the rollback fails, **Put my old XAMPP back** does it, after confirming again. After a crash mid-upgrade, **Recover** rolls back if production had been swapped and otherwise just restarts the services. **Finished** offers **Finalize**, optionally deleting the old install. **Use the cutover wizard instead** on the test results page hands off to Advanced mode, which carries on from the same session. See [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md).

**Update PHP only** (`ui/src/php-update.ts`) replaces just the `php` folder: Check PHP → Choose a PHP version → Prepare the new PHP → Ready to switch → Switching PHP → Finished. The check is read-only. The version page lists windows.php.net's current build of each line (end-of-life lines, the installed release and older ones can't be chosen) and defaults to the newest build on the current line; another line shows a warning and asks again. An unpinned build is downloaded and checked against both published SHA-256 hashes after confirming. Prepare runs in the work folder and on port 8080 with Cancel, then lists blockers, warnings, `php.ini` settings commented out, DLLs Apache will preload and files carried over. **Ready to switch** has the same authorization as the automatic upgrade (administrator rights for a real install, a reviewed checkbox, the XAMPP folder typed exactly) and the auto-rollback option, on by default. Cancel works until Apache is stopped. **Finished** shows the website's PHP before and after, **Put my old PHP back**, and **Finalize** with an opt-in delete of the old folder; after a rollback, Finalize deletes the PHP that failed, and after an interrupted switch only rollback is offered. A build already prepared for this install is offered on the check page. See [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md).

**Local HTTPS** (`ui/src/https.ts`) gives `https://localhost` and local site names a certificate browsers trust: Local HTTPS → Ready to set up HTTPS → HTTPS set up. The first page lists Apache's HTTPS sites and their certificates, the names on offer (local ones ticked; names that could be a real site's aren't), who should trust it (your account, or every account as administrator), and a preview of which HTTPS sites would change and which are left alone. The confirmation is the same as the PHP switch's (administrator rights for a real install, the XAMPP folder typed exactly). If Windows' trust dialog is answered No, **Ask Windows again** retries. When the tool has set one up, the first page shows it with **Remove it**, and applying again renews it. See [LOCAL_HTTPS_PLAN.md](LOCAL_HTTPS_PLAN.md).

**Local domains** (`ui/src/sites.ts`) serves a folder at a name of its own (`http://mysite.test/`): Local domains → Ready to add the site → Site added. The first page lists the sites set up (with Open and Remove) and the add form: a folder (from `htdocs`, typed, or Browse), a domain (suggested as `<folder>.test` until you type your own), and **Also over HTTPS** (uses Local HTTPS's certificate, re-issued to include the name). It checks as you type: what stops it (a name Apache already has, a missing folder) and warnings (a name that could be a real site's, `.local`, WordPress keeping its old address, a `RewriteBase`). The confirmation needs administrator rights (the hosts file) and the XAMPP folder typed exactly. See [LOCAL_DOMAINS_PLAN.md](LOCAL_DOMAINS_PLAN.md).

**Advanced** is the **guided step-by-step flow** (paths → discover → backup → stage → test → optional WordPress → cutover readiness → cutover wizard). Use **Continue** / **Back** to move through steps; progress is remembered in browser storage. On the final step, **Continue** is hidden (use the steps list to go back). Advanced backup/staging options live under **Backup & staging options** on step 1.

**Settings** (from 1.0.0) is a mode card on the picker: every field of the shared `AppSettings` struct on one screen, instead of split between Advanced's "Paths & settings" step and its cutover-wizard step. It's an additional view, not a replacement — editing a field here or in its Advanced-flow counterpart keeps both in sync live (`mirrorField` in `ui/src/main.ts`), and **Save settings** on either screen saves the same thing. It also has an **Apply environment overrides on restart** section for `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS`, the two `HTDOCS_RECONCILE_*` limits, and the database password — each relaunches the app with that value applied (never by resetting the app's own already-running environment). `ALLOW_PRODUCTION_WRITES`/`_READS` are deliberately not offered there: see [Production access](../README.md#production-access-cli-vs-gui).

**Run a step out of sequence** (from 1.0.0) is another mode card, for a narrower purpose: Advanced mode's Cutover wizard step is fully self-contained for a normal start-to-finish cutover (unchanged — session setup, authorization, steps list, Run current step, Rollback, all in one place). This separate screen exists only for forcing one named step to run on a session that's ahead of (or behind) it — notably an Automatic upgrade session, whose own preparation phase calls the pre-flight gate directly without first running `HandleCorruptDatabases`/`ReviewServiceRegistrations`. It works against whatever cutover-wizard session already exists at the work root (same `cutover-wizard-session.json`) and never creates or resets one. See [CUTOVER_WIZARD.md § Why a step might need to run out of order](CUTOVER_WIZARD.md#why-a-step-might-need-to-run-out-of-order).

## Production installer

Don't run `npm run tauri:build` on its own for anything you intend to ship — a
build made that way, or copied from a different `CARGO_TARGET_DIR`/worktree
than the published artifacts, has produced an installer that didn't
match the tested binary and got flagged as a virus on a clean machine. Always
build a release via, from the repo root:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-gui-release.ps1
```

See [README.md § Release build procedure](../README.md#release-build-procedure-required)
for the full required steps and verification checks; `build-gui-release.ps1`
runs the full test gate, calls `npm run tauri:build` itself from a single
`target\`, and now also refuses to run from an agent worktree and verifies
the copied artifacts match what was just built before writing
`release-hashes.json`.

Artifacts:

- `target/release/xampp-toolbox-gui.exe` (the Cargo workspace output folder)
- Bundled MSI under `target/release/bundle/msi/` (the NSIS setup exe is no longer built; see the README's antivirus section)

These aren't code-signed, and antivirus products may flag them: ESET's machine-learning detection already quarantines one of this project's test binaries as an "ML/Augur" trojan. See [Antivirus false positives](../README.md#antivirus-false-positives) in the README before sharing a build.

## Architecture

| Layer | Path |
|-------|------|
| UI (Vite + TypeScript) | `ui/` |
| Tauri shell + IPC | `src-tauri/` |
| Migration engine | `src/` (`xampp-toolbox` library) + CLI `xampp-toolbox.exe` |

Settings persist to `{work-root}/xampp-toolbox-ui-settings.json` (MariaDB password is **not** saved). Backup DB filters, skip-file-copy, stage ZIP path, skip-backup-check, service names, promote/htdocs reconcile limits, full cold DB snapshot inventory, and allow-remote health URLs are saved with **Save settings** (also applied before each action). Matching `XAMPP_TOOLBOX_*` environment variables override saved values when set at launch. All of the same fields are also reachable from the **Settings** mode card (see above).

IPC commands (Rust → UI):

| Area | Commands |
|------|----------|
| Settings | `get_settings`, `set_settings`, `get_operator_settings_status`, `pick_folder`, `pick_zip_file`, `list_xampp_services` |
| Discover | `detect_install`, `run_audit_cmd`, `run_plan_cmd`, `list_phases`, `run_port_check` |
| Backup & stage | `run_backup_cmd`, `run_latest_backup_path`, `run_verify_cmd`, `run_stage_cmd`, `run_prepare_cmd`, `run_config_package`, `run_service_backup` |
| Releases | `list_known_releases` (pinned, offline), `list_available_releases_online` (live SourceForge list), `pin_release_cmd` (download + verify + trust a version) |
| Test stack | `run_isolate_cmd`, `run_validate_cmd`, `run_db_init_cmd`, `run_db_start_cmd`, `run_db_stop_cmd`, `run_db_import_cmd`, `run_apache_smoke_cmd` |
| WordPress | `run_wordpress_scan`, `run_wordpress_init_catalog`, `run_wordpress_readiness`, `run_wordpress_configure_db`, `run_wordpress_prepare_http` |
| Cutover | `run_rehearsal_cmd`, `run_cutover_gates`, `run_cutover_plan`, `cutover_automation_policy_cmd` (why one-shot cutover is not offered) |
| Cutover wizard | `cutover_wizard_start`, `cutover_wizard_get_session`, `cutover_wizard_list_steps`, `cutover_wizard_run_current`, `cutover_wizard_run_step_forced` (runs a named step regardless of `current_step` — the "View/run a step out of sequence" tool), `cutover_wizard_rollback_production`, `cutover_wizard_write_profile`, `cutover_wizard_authorize`, `cutover_wizard_revoke_authorization`, `cutover_wizard_authorization_status`, `cutover_wizard_repair_candidates`, `cutover_wizard_stage_corrupt_db_actions`, `cutover_wizard_list_service_registrations`, `cutover_wizard_confirm_service_registrations` — see [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md). CLI: `cutover wizard …` |
| PHP-only update | `php_check` (read-only check; writes `reports/php-check.json`), `php_security_note` (one-line warning for the mode chooser), `php_update_status` (open switch journal, test instance or not, builds ready to switch), `php_list_versions` (online current builds plus pinned ones), `php_pin_release` (job), `php_prepare` (job, cancellable; writes `reports/php-prepare.json`), `php_switch` (job; typed XAMPP folder, auto-rollback flag; cancellable until Apache is stopped), `php_rollback` (job; typed folder), `php_finalize` (job; optional delete) (`src-tauri/src/php_update_commands.rs`). See [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md). |
| Local HTTPS | `https_status` (HTTPS sites, certificates, names, what's set up; reads only), `https_plan` (which sites the names would change), `https_apply` (job; names, trust scope, typed folder), `https_trust` (job; scope), `https_remove` (job; typed folder) (`src-tauri/src/https_commands.rs`). See [LOCAL_HTTPS_PLAN.md](LOCAL_HTTPS_PLAN.md). |
| Local domains | `sites_status` (sites set up, `htdocs` folders, ports; reads only), `sites_check` (what adding would mean; reads only), `sites_add` (job; domain, folder, HTTPS, trust scope, typed folder), `sites_remove` (job; domain, typed folder) (`src-tauri/src/sites_commands.rs`). See [LOCAL_DOMAINS_PLAN.md](LOCAL_DOMAINS_PLAN.md). |
| Elevation | `get_elevation_status`, `relaunch_elevated` (UAC prompt; the current window closes once the elevated one launches), `relaunch_with_env_settings` (relaunches with `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS`/`HTDOCS_RECONCILE_*` overrides applied, optionally elevated), `relaunch_with_db_password` (relaunches with the database password set in the child process's environment only, never on its command line; never elevated) |
| Automatic upgrade | `autopilot_suggest_inputs`, `autopilot_validate_inputs`, `autopilot_list_databases`, `autopilot_list_wordpress_sites`, `autopilot_preflight`, `autopilot_list_tasks`, `autopilot_get_run`, `autopilot_start_prepare`, `autopilot_resume`, `autopilot_continue_after_tests`, `autopilot_config_differences`, `autopilot_list_cutover_tasks`, `autopilot_rehearse_cutover`, `autopilot_upgrade`, `autopilot_recover`, `autopilot_finalize` (`src-tauri/src/autopilot_commands.rs`). Starting a run saves its folders and version as the app settings, so Advanced mode and the next launch work on the same install. |

Backup, stage, DB import, Apache smoke, release pin, and cutover wizard steps run on background threads so the window stays responsive. Backup, stage, pin, and wizard steps also report progress (`job-progress` events) under the status line, with elapsed time and a **Cancel** button (`cancel_job`). Cancel stops at the next safe point: between database dumps, mid-copy (robocopy and mysqldump are killed), or mid-download/extract. A cancelled backup removes its own partial folder, a cancelled stage removes its partial extraction, and downloads go to a `.part` file that's renamed only once complete. Work past Promote's point of no return, and the whole Rollback step, ignore cancel. WordPress configure/prepare default to **preview** unless you check **Apply changes**. Automated production cutover execute remains CLI-blocked.

**Staged version** is a dropdown, not free text: it loads from the locally pinned list (`known-releases.json` under work-root) on startup, **Refresh online** repopulates it from the live SourceForge feed and labels anything not yet pinned, and **Pin selected** downloads that version, verifies its hash, and (after a confirmation dialog) trusts it for `stage` — same flow as the CLI's `release pin <version> --approve`.

Build the desktop app only via `npm run tauri:build` (its `beforeBuildCommand` reruns `npm run build`, which regenerates `dist/` from `ui/src` before bundling). `installer/build-release.ps1` only builds and copies the CLI binary — it does not rebuild or touch `dist/`, so it is not a substitute for `npm run tauri:build` when you need the GUI.

## Visible progress and results

From 0.10.7, Automatic upgrade, PHP update, Local HTTPS, Local domains and
Advanced use a progress panel fixed inside the viewport, matching phpMyAdmin.
Activity stays visible while scrolling to actions. Existing cancellation rules
still apply: HTTPS/domains do not gain Cancel, and protected switch phases keep
it unavailable. Advanced shows activity immediately, offers Cancel once worker
progress begins, and focuses the completed result if the current step has not
changed. Other guided modes retain their existing result focus.

phpMyAdmin storage findings can expand **Database error codes by table**.
These are numeric codes from the SELECT checks, associated with release table
names. A failed storage check still prevents validation.

## Repair storage access

From 0.10.9, a successful repair hands off to the remaining storage-schema review
when release SQL differs. The GUI displays both verified release definitions and
focuses the review. Permission repair does not automatically acknowledge schema
compatibility. A validation preflight requests any missing acknowledgement before
starting runtime checks or clearing the login password.
`phpmyadmin_schema_review` is a read-only job; it performs no database queries.

The phpMyAdmin GUI also provides **Repair storage access** (0.10.8): root
authentication, exact-folder confirmation and scoped-grant approval perform the
permission fix and storage recheck inside the app. Separate offline approval
enables a verified full data backup, targeted Aria privilege-table recovery and
database restart. Interrupted recovery reopens at launch. See the
[storage recovery guide](PHPMYADMIN_UPDATE_GUIDE.md#repair-storage-access-in-the-app-0108).

IPC commands: `phpmyadmin_storage_repair_plan` (credential-free preview),
`phpmyadmin_repair_storage` (approved job), and
`phpmyadmin_storage_repair_status` (compact recovery state).

## CLI still available

```powershell
cargo build --release -p xampp-toolbox
.\target\release\xampp-toolbox.exe --help
```
