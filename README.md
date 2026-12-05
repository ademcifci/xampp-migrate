# xampp-toolbox

Windows desktop app and CLI for upgrading and maintaining a XAMPP install. Its modes include:

- **Full upgrade** (automatic, or step by step in Advanced mode / the cutover wizard): back up, stage a new official XAMPP build, test it on separate ports, swap it in, and roll back if anything fails.
- **PHP only**: replace the `php` folder with a newer official build from windows.php.net.
- **MariaDB only**: replace the `mysql` folder with a newer long-term release, upgrading a copy of the data so the original stays available for rollback.
- **phpMyAdmin only**: install a newer official release, keeping your configuration and checking its configuration storage.
- **Servers**: inspect the servers in the selected XAMPP folder and start or stop supported ones.
- **Update other components**: update Tomcat, follow the FileZilla migration guide, and use Mailpit for local test mail in place of Mercury.
- **Local HTTPS and local domains**: a locally trusted certificate for `https://localhost`, and folders served at names such as `mysite.test`.

FileZilla Server migration is guided; Mercury can be checked and turned off or back on. Tomcat supports journalled updates and rollback. Mailpit catches test mail locally, and can start with Windows.

Production changes use journals and retained copies to support recovery. Releases are pinned and hash-verified before use, and nothing is hard-coded to a drive or folder.

The desktop app also has a **Settings** screen: every field of the shared settings struct on one page, in addition to (not instead of) where each already appears in Advanced mode. See [docs/GUI.md](docs/GUI.md).

Release qualification on a disposable VM, including a restore drill, is still open; see the checklist in [docs/PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md). Every finding from the audits so far is fixed or recorded in [docs/ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md); the latest audit is listed in [docs/README.md](docs/README.md).

Current version: **3.5.3**. Highlights since 3.2:

- **Logs**: configured log-source discovery, bounded snapshots, filters, counts, timeline, paging, copy, export and follow in the desktop app, plus `logs list` and `logs show` in the CLI. Sources are the configured destinations; a running process's own settings are not verified. See [docs/GUI.md](docs/GUI.md#logs) and [3.2 progress and limits](docs/LOG_VIEWER_3_2_PLAN.md).
- **Components**: separate PHP, MariaDB, phpMyAdmin, Tomcat, Mailpit (test mail), FileZilla (FTP) and Mercury (legacy mail) screens. PHP settings, Xdebug and kept PHP versions are under PHP; on Servers, **Manage PHP** on the Apache row opens that page.
- **Install as services** (3.5.0): on Home, or `services install`, for an XAMPP whose Apache and MariaDB aren't Windows services (see [Requirements](#requirements)).
- **Patch notices** (3.4.4, off by default): Settings, App, **Check online for new PHP and MariaDB patch releases**. Once per start, the Current stack card names a newer patch on your installed line. Text only; nothing is downloaded.
- **Folders**: **XAMPP folder**, **Work folder** and **Rollback folder** everywhere. The rollback folder must be a full path (a relative one is refused before any change); left empty, a folder next to the XAMPP folder is suggested.
- **Layout**: a sidebar with Home, **Upgrade XAMPP**, Servers, Logs, Components, Local HTTPS, Local domains and Settings; below 700 px wide it becomes a top bar with a **Menu** button.

Windows VM qualification of the current build is still open; see [the launch gate](docs/PRODUCTION-LAUNCH-GATE.md).

## Requirements

- **Windows only** — the CLI and desktop app do not build on Linux/macOS.
- Windows 10/11
- The XAMPP folder, its MariaDB data folder and the work folder must have plain-ASCII paths for now (no accented or non-Latin characters). The app refuses other paths before changing anything. The default work folder is `%LOCALAPPDATA%\xampp-toolbox-work`; when your Windows user name makes that path non-ASCII, the app uses `%ProgramData%\xampp-toolbox-work\<your account's SID>` instead, created so only you, SYSTEM and Administrators can open it.
- [Rust](https://rustup.rs/) 1.90 or later (to build; Tauri's minimum, and the `rust-version` in `Cargo.toml`)
- A **standard Windows XAMPP** install (`apache`, `mysql`, `php`, `htdocs`) with **Apache and MariaDB registered as Windows services** for that folder (stock or renamed service names are fine). The XAMPP installer doesn't register them: either let XAMPP Toolbox do it (Home, **Install as services**, or `services install`, as administrator, with Apache and MariaDB stopped), or open the XAMPP Control Panel as administrator and tick the **Service** box next to Apache and MySQL. The PHP-only update needs only the Apache service. An unpacked (.zip/.7z) XAMPP on a fixed NTFS drive is supported only through **Install as services**; XAMPP run from a USB stick (true portable use) is not supported.
- For the **full upgrade**: XAMPP's standard ports (Apache 80 and 443, MariaDB 3306). Pre-flight refuses other ports before anything is prepared. The PHP, MariaDB and phpMyAdmin updates keep whatever ports you use; if your Apache uses 8080 or your MariaDB uses 3307, their test servers move to the next free port.
- For database listing/backup: MariaDB/MySQL running and credentials via the `XAMPP_TOOLBOX_DB_PASSWORD` env var (no `--db-password` CLI flag, so the password never sits in plaintext in this process's own command line)
- Network access for `stage` download (or supply `--archive-path`)

## Build

### CLI

```powershell
cd D:\dev\XAMPP-Upgrade\xampp-migrate
cargo build --release -p xampp-toolbox
.\installer\build-release.ps1   # optional: copy to release\
```

Binary: `target\release\xampp-toolbox.exe`

### Desktop app (Tauri)

```powershell
npm install
npm run tauri:dev                 # development
.\scripts\build-gui-release.ps1   # full test gate, then GUI + installers → release\
```

`release-hashes.json` at the repo root lists the SHA-256 of each file in `release\` for that version (updated by `build-gui-release.ps1`; commit it with release builds).

### Release build procedure (required)

Building the GUI, CLI and installer via different commands, or with different `CARGO_TARGET_DIR` values, has produced a published installer (the NSIS setup exe, which is no longer built) that doesn't match the tested/portable binary — Windows then flags it as a virus on first run on a clean machine, even though the source hasn't changed. Always build an installable release this way:

1. Work from the repo root (`xampp-migrate`).
2. Set `$env:CARGO_TARGET_DIR` to `<repo>\target` before building. Never copy installers from `cursor-sandbox-cache` or any other `CARGO_TARGET_DIR`.
3. Run **only**: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-gui-release.ps1`
4. Do **not** pass `-SkipTests` for a build you intend to ship.
5. Do **not** run `npm run tauri:build` on its own and then copy the MSI from a different `target\` than the portable exe — `build-gui-release.ps1` builds all four artifacts (desktop exe, MSI, CLI exe, Inno setup exe) from one `target\` in one pass; nothing else should.
6. If `check.ps1` fails on Playwright, run `npx playwright install chromium`, then rerun the script.
7. The script refuses to build a version that `release-hashes.json` already records for a different commit: bump the version first. The `-RebuildSameVersion` switch rebuilds the same version on purpose (for example the same commit, to rule out a stale build); never pass it for a build that changes source. `scripts\release-status.ps1` is a read-only check of whether `release\` is CURRENT or STALE against HEAD.

8. Open a pull request for the release source and merge into `main` after CI passes. Verify the build commit in `release-hashes.json` is included in `main` and covered by a successful CI run before publishing.
9. Tag the exact build commit, not the later commit that records its artifacts: `git tag v<version> <release-hashes.json commit>`, then `git push origin v<version>`. Never move an existing release tag.

Before shipping, verify:

- `release-hashes.json` at the repo root was updated by this run.
- It records `tests_ran: true`, the release source is on `main` with green CI, and `v<version>` points to the recorded build commit.
- `SHA256(release\xampp-toolbox-gui-<ver>.exe)` equals `SHA256(target\release\xampp-toolbox-gui.exe)` — e.g. `Get-FileHash -Algorithm SHA256 release\xampp-toolbox-gui-<ver>.exe` vs `Get-FileHash -Algorithm SHA256 target\release\xampp-toolbox-gui.exe`.

If a freshly built installer still gets flagged as a virus after following this procedure, don't assume it's just the baseline unsigned-binary noise described below — first rule out a stale build with `cargo clean --release` (same `CARGO_TARGET_DIR`) and rerun `scripts\build-gui-release.ps1` end to end.

See [docs/GUI.md](docs/GUI.md).

For operation failures, the app footer shows the persistent diagnostic log and
an **Open logs folder** button (0.10.1+). See [diagnostics](docs/DIAGNOSTICS.md)
for locations, retention, redaction and what to collect for troubleshooting.

### Antivirus false positives

The binaries this project builds aren't code-signed, and they do things that heuristic scanners treat as suspicious: they download files, run `robocopy`, `sc.exe`, and `mysqldump`, stop and start Windows services, and can restart themselves as administrator. On the development machine, ESET's machine-learning detection reported the CLI's test binary (`target\debug\deps\xampp_toolbox-*.exe`) as an **ML/Augur trojan** and quarantined it as soon as cargo built it. The same happened with the source as it was before that day's changes, so it isn't tied to a particular change. Only ESET has been seen doing this so far, but other antivirus products may do the same.

**What it looks like:**

- `cargo test`: `could not execute process ... (never executed)`, with `The system cannot find the file specified. (os error 2)` or `Access is denied. (os error 5)`.
- `cargo build` or `cargo clippy`: `failed to link or copy ... build-script-build.exe ... Access is denied. (os error 5)`.

**What to do:**

1. Check your antivirus's quarantine or detection history first, and confirm that what it caught is a file under this repo's `target\` folder.
2. Exclude **only** `target\`, not the whole repo or your dev folder. In ESET: Advanced setup (F5) → Exclusions → Performance exclusions, add `D:\dev\XAMPP-Upgrade\xampp-migrate\target\*` (the menu sits under Detection engine or Protections, depending on the version). In Microsoft Defender, from an administrator PowerShell: `Add-MpPreference -ExclusionPath "D:\dev\XAMPP-Upgrade\xampp-migrate\target"`.
3. Report the false positive to the vendor (for ESET, from the quarantined item, or by email to samples@eset.com).

You don't need to restore the quarantined file; the next build recreates it.

**Release builds** (`xampp-toolbox.exe`, the desktop app, and its MSI and Inno Setup installers) are not code-signed, and won't be: that was decided on 2026-11-06, and no signing certificate will be bought. Expect the same antivirus detection on other people's machines, and a Windows SmartScreen "unknown publisher" prompt when the installer runs. Say so wherever a release is published, publish each file's SHA-256 hash with it so downloads can be checked (`Get-FileHash -Algorithm SHA256 <file>` or `release-hashes.json`), and never ask anyone to turn their antivirus off to run one.

`scripts\build-gui-release.ps1` runs `scripts\check.ps1 -IncludeUiSmoke` before building. The MSI installs for all users (Program Files), so the app it relaunches as administrator can't be replaced by a standard user.

**Installers:** releases include the MSI and an Inno Setup EXE that runs that same MSI. The EXE uses Windows Installer for files, upgrades, shortcuts and uninstall; it adds no separate uninstall entry. Inno Setup 7.1.1 (64-bit) is the recommended compiler on the build machine. See [Inno Setup packaging](installer/README.md). The MSI is the primary installer; the EXE is a supported convenience wrapper around it (kept by the owner's decision, 2026-11-20). The previous NSIS installer remains disabled after a Defender detection on a clean VM; the Inno EXE is a different format and still needs VM installation and antivirus qualification.

## Install

### From a release

1. From the [releases page](https://github.com/ademcifci/xampp-migrate/releases), download **`XAMPP Toolbox_<version>_x64_en-US.msi`**. This is the recommended installer. `XAMPP-Toolbox-<version>-x64-setup.exe` installs the same MSI, so download it only if you'd rather run an `.exe`.
2. **Check the download before you run it.** In PowerShell, in the folder you saved it to:

   ```powershell
   Get-FileHash -Algorithm SHA256 '.\XAMPP Toolbox_<version>_x64_en-US.msi'
   ```

   Compare the result with the SHA-256 in the release notes. The same values are in `release-hashes.json` at that release's commit. If they don't match, delete the file and don't run it.
3. The installers aren't code-signed. Windows SmartScreen will say it **doesn't recognise the publisher**. Once the hash matches, choose **More info**, then **Run anyway**. An antivirus product may also flag it. Report that to the vendor as a false positive rather than turning your antivirus off (see [Antivirus false positives](#antivirus-false-positives)).
4. The MSI installs for all users under Program Files and asks for administrator approval.

To upgrade, let any running job finish, close XAMPP Toolbox, then run the newer MSI. Before uninstalling, read [Before you uninstall the app](docs/OPERATOR.md#before-you-uninstall-the-app).

### From source (CLI only)

```powershell
cargo install --path . --force
```

See [Build](#build) for the desktop app and the [release build procedure](#release-build-procedure-required) for installers.

## Recommended workflow

```powershell
$work = 'D:\xampp-toolbox-work'

xampp-toolbox audit --work-root $work
xampp-toolbox plan --work-root $work

$env:XAMPP_TOOLBOX_DB_PASSWORD = 'your-root-password'
xampp-toolbox backup --work-root $work
xampp-toolbox verify --work-root $work          # reads and hashes every backed-up file (slow on a large install)
xampp-toolbox verify --work-root $work --quick  # paths, sizes and timestamps against the last full verification

# backup exits 2 if any DB export failed (pass --allow-partial on backup
# itself to exit 0 instead); stage separately needs --allow-partial-backup
# to proceed past a backup already marked partial/failed
xampp-toolbox stage --work-root $work --allow-partial-backup

xampp-toolbox prepare --work-root $work
xampp-toolbox config-package --work-root $work   # target root defaults to --xampp-root / auto-detect

# Isolated test stack (staged tree only)
xampp-toolbox test isolate --work-root $work
xampp-toolbox test validate --work-root $work
xampp-toolbox test db-init --work-root $work
xampp-toolbox test db-start --work-root $work
xampp-toolbox test db-import --work-root $work
xampp-toolbox test apache-smoke --work-root $work
xampp-toolbox test db-stop --work-root $work

xampp-toolbox wordpress init-catalog --work-root $work
xampp-toolbox wordpress readiness --work-root $work
xampp-toolbox wordpress configure-db --work-root $work --site wp-clone-test
xampp-toolbox wordpress configure-db --work-root $work --site wp-clone-test --approve
xampp-toolbox wordpress prepare-http --work-root $work --site wp-clone-test --approve
xampp-toolbox rehearse --work-root $work --xampp-root C:\xampp

xampp-toolbox cutover plan --work-root $work --xampp-root C:\xampp
xampp-toolbox cutover gates --work-root $work --xampp-root C:\xampp
xampp-toolbox cutover backup-services --work-root $work
# execute always stops: manual cutover only
xampp-toolbox cutover execute --work-root $work --xampp-root C:\xampp --approve

# A database that fails backup verification with real table-level corruption
# (mysqldump error 1932) blocks "Backup verify" outright. Repair or exclude it
# (see docs/CUTOVER_WIZARD.md#corrupt-databases-and-service-registrations):
xampp-toolbox cutover wizard corrupt-db-candidates --work-root $work
xampp-toolbox cutover wizard stage-corrupt-db-actions --work-root $work --repair dbone --exclude dbtwo
xampp-toolbox cutover wizard run --work-root $work --step handle_corrupt_databases --force-step
```

Helper script: `.\scripts\wizard.ps1` — runs `audit`, `plan`, and `cutover gates` (and, with `-CutoverWizard`, starts a wizard session) and prints the next commands to run; it does not drive backup/stage/the wizard loop itself, so you still run those steps by hand.

Use a local ZIP instead of download:

```powershell
xampp-toolbox stage --work-root $work --archive-path 'D:\Downloads\xampp-windows-x64-8.2.12-0-VS16.zip' --allow-partial-backup
```

## Commands

| Command | Purpose |
|---------|---------|
| `phases` | List migration phases |
| `detect` | JSON install snapshot |
| `audit` | Read-only audit report |
| `plan` | Write `migration-plan.json` |
| `backup [--include-mailpit-messages]` | SQL dumps + Robocopy files; writes `HOW-TO-RESTORE.txt` (restore steps for that backup) into the backup folder. Mailpit's messages (`mailpit\data\mailpit.db*`) are left out unless `--include-mailpit-messages` is given, which refuses while Mailpit runs |
| `verify [--quick]` | Full verification hashes every backed-up file. `--quick` compares paths, sizes and modification times with the last full verification (changed files are re-hashed) and reports it as a quick check, not fresh proof. Routine resumes and eligibility checks use the quick form; the GUI Verify button is the full form. Same-size corruption that keeps its timestamp is found only by a full verification. |
| `release list` / `release list --online` | Pinned (trusted) versions / live SourceForge list |
| `php check` / `release` / `download` / `prepare` / `switch` / `rollback` / `finalize` / `status` | PHP-only update: check, pin and verify a windows.php.net build, prepare and try it under a test Apache, swap it in with automatic rollback ([PHP plan](docs/PHP_ONLY_MODE_PLAN.md)) |
| `php test-instance create/start/stop` | Copy an install's programs into a test instance for trying switches safely (`--db-port` adds a MariaDB built from XAMPP's empty template). Creation refuses a source whose Apache config reaches outside the copy (document roots, aliases, logs, modules, PHP path settings); the copy's `php.ini` empties `auto_prepend_file`/`auto_append_file`, so an operator bootstrap is not exercised there |
| `services status` / `services install [--approve --confirm-root <install>]` / `services remove [--approve --confirm-root <install>]` | Register Apache as `Apache2.4` and MariaDB as `mysql` (automatic start, like the Control Panel's Service boxes), or remove only the services Toolbox created; without `--approve` it prints what it would do. Needs administrator rights and `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` |
| `other check [--component filezilla\|mercury\|tomcat] [--json]` / `other turn-off <component> --approve --confirm-root <install>` / `other turn-on <component> --approve --confirm-root <install>` | FileZilla Server, Mercury and Tomcat: read-only check (version, support status, services and their start type, programs started from the Control Panel, its Autostart flag); turn-off stops the component, sets its Windows service to Disabled and clears its Control Panel Autostart flag (nothing is deleted), turn-on puts it all back from the recorded journal. Both need administrator rights and `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`; turn-off refuses while a component started from the Control Panel is running ([plan](docs/EXTRA_COMPONENTS_UPDATE_PLAN.md)) |
| `tomcat check [--json]` / `tomcat release list [--online]` / `tomcat release pin <version> [--approve]` | Check Java, service, ports and supported Tomcat targets; list and pin releases against Apache's published SHA-512 |
| `tomcat prepare <version> [--deploy-own-apps]` | Prepare and test an isolated copy. Own apps run only when selected and may connect to their databases; external context descriptors are not run in the test |
| `tomcat switch <version> --approve --confirm-root <install> [--accept-javax-conversion] [--no-auto-rollback]` | Switch a prepared Tomcat with administrator rights; a service is repointed in place, while a Control Panel install is test-started and left stopped |
| `tomcat rollback --approve --confirm-root <install>` / `tomcat recover --approve --confirm-root <install>` / `tomcat status` / `tomcat finalize [--delete-old --approve --confirm-root <install>]` | Restore, recover or accept the update and optionally remove the previous copy |
| `filezilla check [--json]` | Read-only: FileZilla 0.9 (version, services, Control Panel state, ports, users and groups from its settings file; password hashes are never read into the report), any FileZilla Server 1.x service, and what answers on the FTP port |
| `filezilla save-settings` | Copies 0.9's `FileZilla Server.xml` into a private folder under `<work>\filezilla-migration\`; reads the install, never overwrites a copy |
| `filezilla guide` | Prints the numbered steps for moving to FileZilla Server 1.x, naming this install's ports, users and folders; XAMPP Toolbox never downloads, installs or configures 1.x ([plan](docs/EXTRA_COMPONENTS_UPDATE_PLAN.md)) |
| `filezilla verify` | After the move: is 1.x answering on the FTP port with 0.9 turned off; exit 0 if so, 2 if not |
| `mailpit check [--json]` | Read-only: whether Mailpit is set up and running, who holds ports 25 and 8025, the Start with Windows task, Mercury, and where PHP sends mail |
| `mailpit release list [--online]` / `mailpit release pin <version> [--approve]` | List the pinned Mailpit releases (or what GitHub lists now); download a release (1.34.0 or newer), check it against the SHA-256 GitHub publishes and, with `--approve`, pin it |
| `mailpit setup <version> --approve --confirm-root <install> [--start-with-windows] [--php-test] [--no-auto-rollback]` | Mailpit in place of Mercury for test mail: Mercury is turned off (nothing is deleted), Mailpit is installed from a pinned release and started on 127.0.0.1:25 (mail) and :8025 (web page, loopback only), and a test message is sent. A failed step puts everything back. Needs administrator rights only when a Mercury service or the task is involved |
| `mailpit start` / `mailpit stop` | Start Mailpit (through its task when it has one, otherwise detached) or stop it (only the program at this install's `mailpit\mailpit.exe`) |
| `mailpit task on` / `mailpit task off` (each `--approve --confirm-root <install>`) | Turn Start with Windows on (a Local Service task at startup; needs administrator rights) or off |
| `mailpit update <version> --approve --confirm-root <install> [--no-auto-rollback]` | Update to a newer pinned release: the old one is kept in `mailpit-previous-<version>`, messages and logs are moved across, it is started again if it was running, and a failure puts the old one back |
| `mailpit finalize [--delete-old] --approve --confirm-root <install>` | Keep, or with `--delete-old` delete, the earlier Mailpit an update kept |
| `mailpit switch-back --approve --confirm-root <install>` / `mailpit remove --approve --confirm-root <install>` | Stop Mailpit, remove its task and turn Mercury back on (Mailpit and its messages are kept); or delete Mailpit's files and the two `.bat` files it wrote |
| `mailpit recover --approve --confirm-root <install>` | Finish an interrupted set up or update (rolled back), switch back or remove (carried through) |
| `servers [--json]` / `servers start <module>` / `servers stop <module>` / `servers restart <module>` | Inspect and control supported servers in the selected XAMPP folder; service and task actions need administrator rights (see [operator notes](docs/OPERATOR.md#servers)) |
| `logs list` / `logs show <source>` | Read-only log viewer: list the configured log sources and their paths (no log contents), or show a bounded, redacted snapshot filtered by severity, time and text; see [DIAGNOSTICS.md](docs/DIAGNOSTICS.md#cli) |
| `mariadb check` / `release` / `download` / `prepare` / `switch` / `rollback [--dump-first]` / `finalize` / `status` | MariaDB-only update: rehearse on a `mariabackup` copy, then swap with a cold data copy; rollback loses writes made since the switch ([OPERATOR.md](docs/OPERATOR.md)) |
| `mariadb repair-tablespaces` | Repair InnoDB files that share a tablespace ID (they stop preparing); copies every file to the work folder first |
| `https status` / `apply` / `trust` / `remove` | Local HTTPS: certificate, HTTPS virtual hosts and Windows trust ([plan](docs/LOCAL_HTTPS_PLAN.md)) |
| `sites list` / `check` / `add` / `remove` | Local domains: virtual hosts and a hosts-file entry for a folder ([plan](docs/LOCAL_DOMAINS_PLAN.md)) |
| `phpmyadmin check` | Read-only configuration, alias and website-PHP compatibility inspection; redacted JSON |
| `phpmyadmin release list [--online]` | Recorded or live upstream release metadata; does not pin/download/install |
| `phpmyadmin release pin <version> [--approve]` | Verify both published hashes and the ZIP; `--approve` saves the trusted pin |
| `phpmyadmin download <version>` | Verify and safely extract a pinned release into the work folder; leaves XAMPP alone |
| `phpmyadmin baseline <version> [--offline]` | Verify an archived comparison release separately from update pins |
| `phpmyadmin prepare <version> [--offline] [--fix <name>]` | Prepare/review files; optional cookie-secret, cookie-auth and retired-settings fixes; run validate next |
| `phpmyadmin web-check <version> [--port 8189]` | Isolated credential-free release page/assets check |
| `phpmyadmin storage-check <version>` | Read-only configuration-storage table/control-user checks |
| `phpmyadmin storage-status` | Read the repair journal without connecting; finds the recorded install even without `--xampp-root` |
| `phpmyadmin storage-repair <version> --approve --confirm-root <install> [--allow-offline-repair]` | Grant storage access or resume a pending repair; offline stop/backup/Aria repair requires the separate flag |
| `phpmyadmin storage-recover --approve --confirm-root <install>` | Recover a pending storage repair with verified files and restart MariaDB; preserve the recorded backup |
| `phpmyadmin create-missing-tables <version> --approve --confirm-root <install>` | Create only explicitly approved missing tables from the pinned release; never ALTER or GRANT |
| `phpmyadmin validate <version> [--port 8189]` | Validate preserved configuration, storage and login; bind readiness to exact files/runtime |
| `phpmyadmin switch <version> --approve --confirm-root <install>` | Verified journaled folder swap with health checks and automatic rollback |
| `phpmyadmin rollback/recover --approve --confirm-root <install>` | Restore the previous copy, reconciling interrupted renames |
| `phpmyadmin finalize [--delete-old --approve --confirm-root <install>]` | Archive the journal; keep the retained copy unless deletion is explicitly approved |
| `phpmyadmin status` | Show recovery state and still-valid prepared versions |
| `phpmyadmin test-instance-create <destination> --port <http> --db-port <db>` | Credential-free copied-program test instance; never copies vendor database data |
| `recovery-copy start [--from <dir>] [--port 3310]` / `export [--database <name>]` / `stop` / `remove` | After a full-upgrade rollback: copy the moved-aside install's MariaDB into the work folder, start it on loopback, export databases ([OPERATOR.md](docs/OPERATOR.md#getting-data-back-after-a-rollback)) |
| `release pin <version>` | Download, verify, and (with `--approve`) trust a new version for `stage`; use `--without-feed-md5` only when the feed omits MD5 |
| `stage` | Verify ZIP SHA256, extract to `staged/xampp-<version>/` |
| `prepare` | Compare live vs staged (read-only) |
| `config-package` | Path-rewritten `php.ini`, `my.ini`, phpMyAdmin config |
| `test isolate` | Staged Apache 8080 + MariaDB 3307 config |
| `test validate` | Config checks + `httpd -t` |
| `test db-init` / `db-start` / `db-stop` | Isolated MariaDB under `isolated-mariadb/` |
| `test db-import` | Load backup SQL into test DB on 3307 |
| `test apache-smoke` | Short-lived HTTP check on 8080 |
| `wordpress scan` | Inventory `wp-config.php` sites + rollout status |
| `wordpress readiness` / `configure-db` / `prepare-http` | Staged rollout (preview unless `--approve`) |
| `rehearse` | Read-only cutover checklist |
| `cutover plan` / `gates` / `backup-services` | Cutover prep |
| `cutover wizard list-steps` | Wizard step list + default mode |
| `cutover wizard start` | New `cutover-wizard-session.json` |
| `cutover wizard run` | Run current (or `--step`, with `--force-step` to run it regardless of the session's current step) wizard step |
| `cutover wizard status` / `write-profile` | Session JSON / assembly profile template |
| `cutover wizard acknowledge-weak-baseline` | Accept a weak HTTP health baseline before promote |
| `cutover wizard corrupt-db-candidates` | List databases the latest backup failed to verify with the mysqldump 1932 corruption signature |
| `cutover wizard stage-corrupt-db-actions --repair/--exclude/--leave-failing <db> [--allow-unverified-server]` | Choose repair/exclude/leave-failing per database, ahead of `run --step handle_corrupt_databases --force-step`. Repair first checks the server on the production port is this install's; `--allow-unverified-server` overrides only an inconclusive check, never a mismatch |
| `cutover wizard service-registrations` | List Windows service registrations referencing the production path |
| `cutover wizard confirm-service-registrations --confirmed <name>` | Confirm expected registrations, ahead of `run --step review_service_registrations --force-step` |

Desktop app: [docs/GUI.md](docs/GUI.md). Guided cutover: [docs/CUTOVER_WIZARD.md](docs/CUTOVER_WIZARD.md).

## Workspace layout

```
work-root/
  migration-plan.json
  cutover-wizard-session.json
  cutover-wizard/assembly-profile.json
  cutover-wizard/promotion-preview/
  mysql-data-recovery/            # cold datadir copy (wizard step)
  backups/<timestamp>/...
  staged/xampp-<version>/xampp/    # after stage
  known-releases.json             # pinned XAMPP versions (release pin)
  reports/
    Audit-*/
    Stage-*/
    Prepare-*/
    ConfigPackage-*/
```

## Testing

Run the full gate locally before pushing:

```powershell
.\scripts\check.ps1                  # cargo test/clippy (workspace) + UI typecheck/build
.\scripts\check.ps1 -IncludeUiSmoke  # + Playwright UI smoke test (one-time: npx playwright install chromium)
.\scripts\check.ps1 -ProtocolPhp '<path-to-PHP-8-or-newer.exe>' # + storage repair protocol with fake DB calls, no mysqli/INI
```

**GitHub Actions** (`.github/workflows/ci.yml`) runs `check.ps1 -IncludeUiSmoke` on `windows-latest` when the change touches app or repo code (everything outside `website/` and the Pages workflow). Changes limited to `website/` run a lightweight **website** job (including a live check that release download URLs work). The **ci** job always finishes and gates merges; outdated runs on the same PR are cancelled via **concurrency**. Use **workflow_dispatch** on CI to force the full Windows gate. A separate **dependencies** job audits npm and Rust when app paths change.

If a test binary "can't be found" or a build fails with "Access is denied" on an `.exe` under `target\`, see [Antivirus false positives](#antivirus-false-positives).

| Layer | Where |
|-------|-------|
| Unit tests | `src/**/*.rs` (`#[cfg(test)]` modules) and `src-tauri/src/commands.rs` |
| Integration tests | `tests/*.rs` — fake ZIP fixtures, temp work-roots, real robocopy/sc.exe against fake install trees; no network, no real XAMPP or Windows services required |
| UI smoke test | `ui-tests/smoke.mjs` (`npm run test:ui`) — drives the real compiled frontend in headless Chromium against a mocked Tauri IPC bridge |

The wizard's integration tests deliberately never go live (production writes/reads both disabled) — this project's own dev machine runs real XAMPP services, and a test that accidentally issued a real `sc.exe stop` could take down a developer's running Apache/MySQL. Dry-run mode is guaranteed safe while still exercising the same `run_step` dispatch, session locking, and recording a live run goes through.

**Ignored / vendor qualification tests** (optional; not part of the default gate):

| Test | Command | Requires |
|------|---------|----------|
| Disposable export/import + resume (`tests/real_stack.rs`) | `.\scripts\check.ps1 -RealStackVendorRoot 'D:\xampp'` | Free ports **3307** and **8080**; copies vendor binaries only — never touches production services |
| InnoDB tablespace repair (`tests/tablespace_repair.rs`) | `cargo test --test tablespace_repair -- --ignored --nocapture` | Vendor tree + free **127.0.0.1:3318** (see test module comment) |
| phpMyAdmin download/prepare qualification (`src/phpmyadmin_update/*_tests.rs`) | `cargo test phpmyadmin -- --ignored` | Network; disposable folders only |
| MariaDB/phpMyAdmin vendor copies (`XAMPP_TOOLBOX_TEST_VENDOR_ROOT`) | `cargo test -- --ignored` with env set | Official binaries under the given XAMPP root |

The desktop app footer (**Work folder locked?**) and CLI `cutover wizard lock-status` / `break-lock` clear stale `autopilot-run.lock` or `cutover-wizard-session.lock` files when no other instance is running.

## Roadmap

The upgrade, component, Servers and local configuration modes are implemented in the CLI and desktop app. Release builds pass a local gate before they ship. A separate isolated Tomcat start, restart and stop also passed. The PHP-only patch update has also run on a Windows VM; broader VM qualification remains open.

Before production qualification:

- an end-to-end pass on a Windows VM with real services, for every mode: line changes, forced failures, a crash mid-switch, rollback and finalize
- release notes that say the builds are unsigned, with each file's SHA-256 (see [Antivirus false positives](#antivirus-false-positives))
- nothing for **Check for updates**: it ships hidden (`UPDATE_CHECK_ENABLED = false` in `ui/src/diagnostics.ts`), and there won't be an updater until much later (decided 2026-11-21). Turning it on is a code change, so it comes in a new version that is qualified on the VM like any other, never by flipping the switch in a build that was already tested

Details: [feature matrix](docs/FEATURE_MATRIX.md), [component progress](docs/archive/COMPONENT_UPDATES_PROGRESS.md), [automatic upgrade plan](docs/AUTOMATED_MODE_PLAN.md), [phpMyAdmin guide](docs/PHPMYADMIN_UPDATE_GUIDE.md), and the readiness audits (the latest is listed in [docs/README.md](docs/README.md)).

## Safety

- **Stage** only downloads/extracts beside your install; it does not register services or replace production paths.
- **Config package** writes under `reports/`; it does not install files into production.
- **Cutover wizard** defaults to dry-run on production; enable reads/writes only with explicit opt-in (see CUTOVER_WIZARD.md).
- **One-shot `cutover execute`** remains blocked; use the wizard or automatic upgrade mode.
- **Rollback folder** defaults to a sibling folder next to your XAMPP install (e.g. `C:\xampp-original`), not a fixed drive letter. Override with `--rollback-root` or the GUI field (saved when you save settings). It must be a full path: a relative one is refused before any change.
- **Excluding a corrupt database from a backup never excludes it from the upgrade.** (The automatic upgrade offers the same repair-or-leave-out choice where its preparation stops; the rule is the same there.) The wizard's "Handle corrupt databases" step can mark a database's backup export as a confirmed, deliberate exclusion so the backup still counts as full for the gate/Promote — but the live upgrade still touches that database's files. If the upgrade damages it further, there is no backup to recover it from.

### Production access (CLI vs GUI)

| Action | CLI | Desktop app |
|--------|-----|-------------|
| Read production files (cold snapshot, `httpd -t`) | `--allow-production-reads` **or** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1` | Authorize session **or** readonly checkbox **or** env var |
| Write production through the **cutover wizard** (stop services, promote) | `--allow-production-cutover` **and** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` | Authorize session (admin + typed path) **or** checkbox **and** env var |
| Write production through **everything else** (PHP, MariaDB and phpMyAdmin switch, rollback and finalize; repairs; Local HTTPS; Local domains; recovery of an interrupted change) | `--approve` **and** `--confirm-root <the XAMPP folder, typed again>` **and** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`; administrator rights are checked too | The XAMPP folder typed again at that step (administrator) **or** an in-app authorization for that install |

Reads and writes use different rules on purpose: writes always need an extra explicit env var on the CLI unless you authorize in the app. The commands marked in the Commands table with `--approve --confirm-root` are the second kind of write; a test instance (a copy made by `php test-instance create`) needs none of this.

### Operator tuning (desktop app)

In **Paths & settings** (saved per work folder in `xampp-toolbox-ui-settings.json`) or the **Settings** screen, you can adjust promote safety limits and related checks without user-level environment variables:

| Setting | Default | CLI / env override |
|---------|---------|-------------------|
| Htdocs reconcile (max files / depth) | 100 000 / 12 | `XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES`, `XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH` |
| Full MariaDB datadir inventory at cold snapshot | off | `XAMPP_TOOLBOX_FULL_SNAPSHOT_INVENTORY=1` |
| Quick htdocs check during the upgrade (sizes and dates only) | off | `XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK=1` |
| Keep my current XAMPP dashboard (`htdocs\dashboard`) | off (the new version's is installed) | `XAMPP_TOOLBOX_KEEP_OLD_DASHBOARD=1` |
| Allow non-loopback health probe URLs | off | `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS=1` |

Matching env vars set at **launch** override saved GUI values. From 1.0.0, the Settings screen's **Apply environment overrides on restart** section can set the htdocs limits and the remote health URLs flag (plus the database password) for you and relaunch — it doesn't change its own running environment, it relaunches with the value applied, same as setting the env var yourself before launch. `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES`/`_READS` are deliberately not offered there — see [Production access](#production-access-cli-vs-gui) above. Details: [OPERATOR.md](docs/OPERATOR.md) and [GUI.md](docs/GUI.md).

### Security notes (local admin tool)

- Database password: use `XAMPP_TOOLBOX_DB_PASSWORD` or the GUI session field (not persisted in settings JSON). The CLI has no `--db-password` flag so the value does not appear in this process's command line.
- When a password is set, MySQL clients get it from a short-lived `--defaults-extra-file` under `%TEMP%`, passed as the first option. `--no-defaults` is not passed in that case (it would stop the client reading the password file), so the client also reads the usual option files, such as `my.ini`. Host, port, protocol and user are always passed explicitly and override those files. Without a password, `--no-defaults` is passed.
- Isolated test DB credentials are stored under the work root with Windows DPAPI (`isolated-mariadb/admin.dpapi`).
- **Trust boundary: the work folder is trusted like the XAMPP folder.** Prepared PHP and MariaDB builds, their file hashes and the release pins all live in the work folder. The app, running as administrator, installs those builds into services that run as LocalSystem. Anyone who can write to the work folder can therefore change what gets installed. That's no wider than XAMPP's own exposure: by default the XAMPP folder grants Authenticated Users *Modify* (so any local user can already replace `httpd.exe` or `mysqld.exe`), and the Apache and MariaDB services run as LocalSystem. On a shared machine, restrict both folders to administrators. Use a work folder only you can write to, never a shared or network location.
- Do not treat SQL verification as a restore test. Use `mysql-data-recovery` (wizard cold snapshot) for DR planning.
- **Release trust model**: `stage` only ever trusts a version listed in `known-releases.json` under your work-root. The 8.2.12 entry is built in — its SHA256 was originally recorded by hand (apachefriends.org only publishes MD5/SHA1) and independently verified against a fresh download (2026-10-13, exact match). Any other version must go through `release pin <version> --approve`, which downloads it, computes the SHA256 itself, cross-checks it against the MD5 SourceForge's file feed publishes when available, and only then writes the pin (if the feed omits MD5, `--approve` requires `--without-feed-md5` after you have verified the build yourself). `stage` fails safe (refuses to extract) on any future hash mismatch regardless of how a version was pinned. Limitation: the MD5 and the ZIP both come from SourceForge, so the cross-check catches a corrupted or truncated download, not a release replaced at the source — pinning trusts what SourceForge served at that moment, and later downloads are held to that SHA256. There is no independent hash to check a new XAMPP `.zip` against: Apache Friends publishes MD5 and SHA1 only for the installer `.exe`, not for the `.zip`, and nobody publishes a SHA-256 or signature for it (see [ACCEPTED-RISKS AR-1](docs/ACCEPTED-RISKS.md)). If you have a SHA-256 for the `.zip` from a source you trust, pass it with `--expected-sha256` (or the GUI's **Expected SHA-256 for a new release** field) and the pin is refused if the download differs. (PHP pins are stronger: windows.php.net's `releases.json` and `sha256sum.txt` must agree.)

### Example: safe wizard dry run (CLI)

```powershell
$w = 'D:\xampp-toolbox-work'
xampp-toolbox cutover wizard start --work-root $w --xampp-root D:\xampp
xampp-toolbox cutover wizard run --work-root $w
# repeat run until complete; production steps print planned_commands only
```

## License

MIT
