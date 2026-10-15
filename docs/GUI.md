# XAMPP Migrate — Tauri desktop app

## Prerequisites

- Windows 10/11
- [Rust](https://rustup.rs/)
- [Node.js](https://nodejs.org/) 20+ (you have npm)
- [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (usually preinstalled on Windows 11)

## Development

```powershell
cd D:\dev\XAMPP-Upgrade\xampp-migrate
npm install
npm run tauri:dev
```

This starts Vite on port **1420** and opens the **XAMPP Migrate** window.

The UI is a **guided step-by-step flow** on launch (paths → discover → backup → stage → test → optional WordPress → cutover readiness → cutover wizard). Use **Continue** / **Back** to move through steps; progress is remembered in browser storage. On the final step, **Continue** is hidden (use the steps list to go back). Advanced backup/staging options live under **Backup & staging options** on step 1.

## Production installer

```powershell
npm run tauri:build
```

Artifacts:

- `src-tauri/target/release/xampp-migrate-gui.exe`
- Bundled MSI/NSIS under `src-tauri/target/release/bundle/` (when bundling succeeds)

## Architecture

| Layer | Path |
|-------|------|
| UI (Vite + TypeScript) | `ui/` |
| Tauri shell + IPC | `src-tauri/` |
| Migration engine | `src/` (`xampp-migrate` library) + CLI `xampp-migrate.exe` |

Settings persist to `{work-root}/xampp-migrate-ui-settings.json` (MariaDB password is **not** saved). Backup DB filters, skip-file-copy, stage ZIP path, skip-backup-check, and service names are saved with **Save settings** (also applied before each action).

IPC commands (Rust → UI):

| Area | Commands |
|------|----------|
| Settings | `get_settings`, `set_settings`, `pick_folder`, `pick_zip_file`, `list_xampp_services` |
| Discover | `detect_install`, `run_audit_cmd`, `run_plan_cmd`, `list_phases`, `run_port_check` |
| Backup & stage | `run_backup_cmd`, `run_latest_backup_path`, `run_verify_cmd`, `run_stage_cmd`, `run_prepare_cmd`, `run_config_package`, `run_service_backup` |
| Releases | `list_known_releases` (pinned, offline), `list_available_releases_online` (live SourceForge list), `pin_release_cmd` (download + verify + trust a version) |
| Test stack | `run_isolate_cmd`, `run_validate_cmd`, `run_db_init_cmd`, `run_db_start_cmd`, `run_db_stop_cmd`, `run_db_import_cmd`, `run_apache_smoke_cmd` |
| WordPress | `run_wordpress_scan`, `run_wordpress_init_catalog`, `run_wordpress_readiness`, `run_wordpress_configure_db`, `run_wordpress_prepare_http` |
| Cutover | `run_rehearsal_cmd`, `run_cutover_gates`, `run_cutover_plan`, `run_cutover_execute` (always blocked; surfaces policy message) |
| Cutover wizard | `cutover_wizard_start`, `cutover_wizard_get_session`, `cutover_wizard_list_steps`, `cutover_wizard_run_current`, `cutover_wizard_rollback_production`, `cutover_wizard_write_profile`, `cutover_wizard_authorize`, `cutover_wizard_revoke_authorization`, `cutover_wizard_authorization_status` — see [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md). CLI: `cutover wizard …` |
| Elevation | `get_elevation_status`, `relaunch_elevated` (UAC prompt; the current window closes once the elevated one launches) |

Backup, stage, DB import, Apache smoke, release pin, and cutover wizard steps run on background threads so the window stays responsive. Backup, stage, pin, and wizard steps also report progress (`job-progress` events) under the status line, with elapsed time and a **Cancel** button (`cancel_job`). Cancel stops at the next safe point: between database dumps, mid-copy (robocopy and mysqldump are killed), or mid-download/extract. A cancelled backup removes its own partial folder, a cancelled stage removes its partial extraction, and downloads go to a `.part` file that's renamed only once complete. Work past Promote's point of no return, and the whole Rollback step, ignore cancel. WordPress configure/prepare default to **preview** unless you check **Apply changes**. Automated production cutover execute remains CLI-blocked.

**Staged version** is a dropdown, not free text: it loads from the locally pinned list (`known-releases.json` under work-root) on startup, **Refresh online** repopulates it from the live SourceForge feed and labels anything not yet pinned, and **Pin selected** downloads that version, verifies its hash, and (after a confirmation dialog) trusts it for `stage` — same flow as the CLI's `release pin <version> --approve`.

Build the desktop app only via `npm run tauri:build` (its `beforeBuildCommand` reruns `npm run build`, which regenerates `dist/` from `ui/src` before bundling). `installer/build-release.ps1` only builds and copies the CLI binary — it does not rebuild or touch `dist/`, so it is not a substitute for `npm run tauri:build` when you need the GUI.

## CLI still available

```powershell
cargo build --release -p xampp-migrate
.\target\release\xampp-migrate.exe --help
```
