# Production readiness audit, pass 10: XAMPP Toolbox 2.0.9

Date: 2026-11-20. Source: HEAD `27ac4d5` (clean working tree). The release files were built from `81f723f`. Since then only `release-hashes.json` has changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that isn't true, exposure of local services to the network, the integrity of what the app downloads and runs with administrator rights, and whether the app works for the XAMPP setups people actually have.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found.** On the code side, 2.0.9 is ready for the VM qualification run.

There are two MEDIUM findings:

- **M1.** The new PHP fatal-error check (pass 9 H2) doesn't recognize Xdebug's error format. For anyone with Xdebug loaded, a PHP update that breaks a page still reports success and doesn't roll back. Xdebug is common on developer machines, and the PHP update carries it forward.
- **M2.** A backup made by the installed app has no restore route the user can find. The steps are only in `docs/OPERATOR.md` in the repository. The installer doesn't include that file, the app doesn't link to it, and the backup folder doesn't contain a copy.

Two LOW findings follow: stale "unqualified" wording in the user docs, and no end-of-life note after a full upgrade.

The safety-critical paths are sound, and I re-read them with the typical XAMPP machine in mind. That covers the promote, the htdocs resync, the MariaDB and phpMyAdmin switches, rollback, finalize, credentials, and choosing the target install. Details are under "Checked and found sound".

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 2 | M1, M2 |
| LOW | 2 | L1, L2 |

## Scope

**Left out on purpose.**

- Testing on a disposable VM, including the restore drill. You've said that's your job.
- Items in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repo, and AR-3 manual-only CI.
- The decision not to sign releases, and the `chrono` replacement already planned in [CHRONO_REPLACEMENT_PLAN.md](../CHRONO_REPLACEMENT_PLAN.md).
- The phpMyAdmin, tablespace-repair and storage-repair panic guards that pass 7 deferred (recorded in `NEXT_SESSION.md`).
- Full support for custom ports in the full upgrade (out of launch scope; pass 8 H1 dealt with the messaging).
- The optional parts pass 9 left out: `php -l` before a PHP switch, and the Restart Manager probe for open handles.

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was changed. I only read `D:\xampp\php\php.ini`.

- `cargo test --workspace`: 1,038 passed, 0 failed, 18 ignored (the real-stack tests). Same as the 2.0.9 build.
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm audit --audit-level=moderate`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities and 7 allowed warnings, the same count as pass 9 (the ones shown include `zvariant_derive`, `glib` and `rustix` from the cross-platform Tauri tree). `chrono`'s replacement is already planned.
- I recomputed the SHA-256 of every file in `release\`. All five match `release-hashes.json`. `xampp-toolbox-gui-2.0.9.exe` and `xampp-toolbox-2.0.9.exe` are byte-identical to `target\release`, and `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.9.exe`. The manifest records `dirty: false` and `"msi_payload_matches_exe": true` at `81f723f`.

**Checked by reading.**

- The 2.0.9 changes:
  - the PHP error markers and how they feed the regression rule (`health.rs`)
  - `keep_awake.rs`, the operation mutex, and the Inno `AppMutex`
  - the service-registration messages
- The full upgrade's promote (`cutover_wizard/steps.rs`, `run_promote_tree` and `promote_after_rename`) and the htdocs overlay and resync (`cutover_wizard/assembly.rs`, `file_inventory.rs`).
- `carry_forward.rs`: what is carried, its safety rules, and how "Leave" items reach the finalize warning.
- The phpMyAdmin switch, restore and finalize (`phpmyadmin_update/switch.rs`).
- The MariaDB switch's ordering, and its rollback wording in the GUI (`mariadb_update/switch.rs`, `ui/src/mariadb-update.ts`).
- The PHP build selection (thread-safe x64 only), the PHP 7 refusal, how extensions are carried (`php_update/release.rs`, `inventory.rs`, `extensions.rs`), and the downgrade checks in the full upgrade's preflight.
- How the target install is chosen in the GUI and the CLI (`discover.rs`, `commands.rs::explicit_xampp_root_setting`, `main.rs::confirmed_root`).
- How passwords reach child processes (`production_endpoints.rs`, `elevated_launch.rs`).
- The dump options for backups (`jobs.rs::mysqldump_database`) and the default work folder.
- The Tauri capabilities and CSP, and errors swallowed in the UI.
- The user-facing docs an installed user would rely on.

**Not read closely.** `config_diff.rs`, most of `ui/src/main.ts`, the phpMyAdmin storage and storage-repair modules, `local_https` (pass 9 read it), and the tablespace repair. A clean result here doesn't mean they're sound.

## MEDIUM

### M1. The PHP fatal-error check misses Xdebug's error format, so a broken PHP update still reports success for Xdebug users

- **Where:**
  - `src/health.rs` lines 80 to 95 (`PHP_ERROR_MARKERS`, `shows_php_error`).
  - `src/php_update/extensions.rs` line 311 (`versions_allow_old_ext_copy`). It keeps the old Xdebug DLL whenever the major and minor version match.
  - The test `php_error_text_is_recognised_with_html_errors_on_or_off` covers plain PHP output only.
- **What:** Pass 9 H2 made a 2xx page that shows a PHP fatal or parse error count as a regression. That rule triggers the PHP switch's and the full upgrade's automatic rollback. The markers match PHP's own output: `<b>Fatal error</b>:` with `html_errors` on, and `\nFatal error: ` with it off.

  Xdebug replaces PHP's error display with its own. Xdebug 3's default mode is `develop`, which does this. With `html_errors` on (PHP's built-in default; XAMPP's `php.ini` leaves the line commented out), it prints a table whose header reads:

  > `<span style='…'>( ! )</span> Fatal error: Uncaught Error: Call to undefined function create_function() in …`

  Here `Fatal error:` follows `</span> `. There's no `<b>` and no line break before it, so none of the six markers matches, and `php_error` stays `Some(false)`. Parse errors look the same.
- **Who it hits:** Xdebug isn't in a stock XAMPP, but it's one of the first things many PHP developers add. The app expects that: the PHP update reads `zend_extension` lines and rewrites `xdebug.log` and `xdebug.output_dir` for the test instance. A patch update within one line (8.2.12 to 8.2.x, the most common PHP update) copies the old `php_xdebug.dll` across, so Xdebug's format is used both before and after the switch. These users get the pass 9 H2 problem back in full:
  - "the N page(s) that loaded before still load without a PHP error", with no automatic rollback
  - the old PHP folder can then be deleted at finalize
- **A smaller side effect, same cause:** the full upgrade doesn't carry Xdebug (its DLL isn't in the new vendor tree, and old binaries are never carried). Take a page that was already broken before the upgrade. Xdebug's format hides its error in the baseline, and the plain format reveals it afterwards. That counts as a new regression, so the upgrade rolls back over a page that was already broken.
- **A related, smaller gap:** only the first 256 KB of a page is read (`MAX_HTTP_BODY_BYTES`, line 22). A fatal error late in a large page, such as a long WordPress front page whose footer widget fails, isn't seen. This is a deliberate bound and is acceptable. Say so in the success wording instead of changing it.
- **Why MEDIUM:** this is the same safeguard and the same consequence as pass 9 H2. The trigger is an opt-in extension, not the stock setup, which is why it's MEDIUM and not HIGH. No data is lost, and rollback stays available until finalize.
- **Fix:**
  1. Add Xdebug's markers to `PHP_ERROR_MARKERS`: `( ! )</span> Fatal error:` and `( ! )</span> Parse error:`. Xdebug's text-mode output starts with a line break, so the existing `\nFatal error: ` marker already covers that.
  2. Capture a real Xdebug 3 fatal-error page (HTML and text mode) from a scratch PHP. Add both to the marker test as fixtures, next to the existing plain-PHP samples, so the test checks real output rather than this report's description of it.
  3. Keep warnings and notices out, as now. Xdebug prints them with the same `( ! )</span>` prefix (`( ! )</span> Warning:`), so the marker must include `Fatal error:` or `Parse error:`.
  4. Optional: when the PHP update sees a `zend_extension` line for Xdebug, add one line to its review: "Xdebug is loaded, so PHP errors appear in Xdebug's format; the site check reads that format too." That tells the user the check still applies to them.

### M2. A backup made by the installed app has no restore route the user can find

- **Where:**
  - `docs/OPERATOR.md` line 208, "Restoring a standalone backup by hand". It says "The tool has no 'restore production from backup' command", and this is the only place the steps exist.
  - `src-tauri/tauri.conf.json` line 30: the MSI bundles only `THIRD-PARTY-NOTICES.txt`.
  - `src/backup.rs`: writes `backup-manifest.json`, the SQL exports and the file copy. It writes no text that says how to use them.
  - `ui/index.html` and `ui/src/*.ts`: no link to user documentation. `safe-open.ts` exists, but nothing uses it for help. The only references to `OPERATOR.md` are code comments.
- **What:** The app makes backups as a precondition of the full upgrade and the MariaDB switch, and on demand from the backup screen. Its own recovery paths don't use them: rollback uses the retained folders and the cold snapshot. A backup matters when those paths aren't available, for example:
  - after finalize has deleted the old install
  - after a disk or Windows failure
  - when someone wants one database back from before the upgrade

  That is the moment the user needs instructions. Someone who installed the MSI has none: not in the app, not in the backup folder, not on disk. The SQL files are named `database-NNNN.sql`, and their names are mapped in a JSON manifest. Doing the restore correctly also takes care that isn't obvious: use the same MariaDB version, stop Apache first, and handle the `mysql` system database separately. `OPERATOR.md` covers these points, but only in the repository.
- **Why MEDIUM:** nothing breaks and no data is lost by the app. But the backup is the last line of defence, and in the case where it's needed it's harder to use than it should be. For this audience (one person on their own machine, often not a DBA), this is a safeguard weaker than it appears.
- **Fix:**
  1. Write a plain-text `HOW-TO-RESTORE.txt` into every backup folder, generated by `backup.rs` from the same steps as `OPERATOR.md` § "Restoring a standalone backup by hand". Fill in the real values:
     - the MariaDB version the dumps came from
     - the XAMPP folder
     - a table mapping each `database-NNNN.sql` file to its database name
     - the exact `mysql.exe` command line for this install

     Generate it, don't copy it, so it can't drift from the manifest.
  2. On the backup-complete screen, and in the confirmation before finalize deletes the old install, add: "Your backup is in … To restore from it, open HOW-TO-RESTORE.txt in that folder." Add an "Open backup folder" button.
  3. Optional: bundle `docs/OPERATOR.md` and `docs/GUI.md` as resources (rendered to HTML or kept as text), and add a "Help" link in the footer next to "Open-source licenses". Alternatively, link to the release's documentation page.
  4. **Tests:** a backup writes `HOW-TO-RESTORE.txt` naming each exported database and the source version, and a partial backup's file says which databases are missing.

## LOW

### L1. The user docs still describe the app as unqualified, with open findings that are now closed

- **Where:** `docs/OPERATOR.md` lines 5 to 11, and `README.md` line 15.
- **What:** `OPERATOR.md` opens by saying the sixth-audit ledger "tracks unresolved recovery-copy endpoint, backup completeness, HTTPS/hosts, automatic recovery and other findings", and that "standalone backup coverage and a restore drill remain unqualified (BAK F2/F7–F9/F13)". The ledger it points to ([PASS6-FIX-PROGRESS-2026-11-05.md](../PASS6-FIX-PROGRESS-2026-11-05.md) line 7) records 141 of 141 implemented, 0 open, and BAK F2/F7–F9/F13 as done in `444f344` and `a178432`. Only VM qualification and the restore drill remain. `README.md` line 15 sends readers to the same backlog "for required safety work".
- **Why it matters:** these are the first paragraphs a user or reviewer reads. As written, they say the app isn't safe to use, and the evidence they point to says otherwise. Fine for an internal repo, but wrong for a public release.
- **Fix:** replace both paragraphs with one sentence: "Release qualification on a disposable VM is still open; see the checklist in [PRODUCTION-LAUNCH-GATE.md](../PRODUCTION-LAUNCH-GATE.md)." Remove it when the VM run passes.

### L2. A full upgrade can leave an out-of-support component, and the success screen doesn't say so

> **Correction (during remediation):** the pre-flight checks already had a PHP warning (`php_security_check` in `src/autopilot/preflight.rs`) for the *current* PHP, saying the new XAMPP's PHP may also be behind. The search below missed it because its wording is "security fixes", not "end of life" or "security support". The gap was MariaDB (no pre-flight warning) and the Finished page (nothing for either component).

- **Where:** `ui/src/autopilot.ts` lines 1684 to 1691 (the "completed" text). For comparison, the PHP and MariaDB modes already show support status (`ui/src/php-update.ts` line 402, `ui/src/mariadb-update.ts` line 309).
- **What:** The full upgrade installs whatever XAMPP release is chosen. The built-in pin, XAMPP 8.2.12, ships MariaDB 10.4, which stopped getting security fixes in June 2024. Its PHP 8.2.12 is also many patch releases behind the current 8.2.x. A user who runs the full upgrade "to be up to date" is told "XAMPP 8.2.12 is installed and running", and that is all. I found no mention of support status anywhere in the full-upgrade screens (`ui/src/autopilot.ts`, `ui/index.html`, `src/autopilot/*.rs`).
- **Why LOW:** this isn't a defect in what the app does. But the app already has the support data, and the user is likely to assume the opposite.
- **Fix:** on completion, check the installed PHP and MariaDB versions against the support data the component modes already use. For each one out of support, or behind its line's latest patch, add a sentence such as: "This XAMPP release includes MariaDB 10.4, which no longer gets security fixes. Use **MariaDB only** to move to a supported long-term release." Put the same line on the full upgrade's plan page, so the user knows before they start.

## Checked and found sound

- **Promote and the htdocs resync.**
  - Assembly preview overlays `htdocs` from the backup.
  - Promote mirrors live `htdocs` into the preview again after production is stopped, then rechecks it file by file. If anything is missing it refuses before the rename, with depth and file-count limits.
  - The cold snapshot is checked for staleness, completeness and the current maintenance window.
  - Free space is checked on the production drive, the incomplete marker is written before the rename, and everything after the rename runs under `uncancellable_guarded`.
  - Retained `*-previous-*` and `*-failed-*` copies are refused before the swap.
- **Carry-forward.** Old program binaries are never carried. Links are refused. Only allow-listed MariaDB options are carried. "Leave" items are listed before the old install is deleted.
- **phpMyAdmin switch.**
  - Journaled before each rename. Restore checks the old folder's inventory before putting it back.
  - Only real folders directly inside XAMPP can be deleted.
  - Finalize refuses when the old copy's `tmp` holds anything other than the Twig cache, so a user's exports aren't deleted.
  - The after-switch check uses the same regression rule as the PHP switch, so it also benefits from the M1 fix.
- **MariaDB switch.** Data is copied only after a clean stop. Before a rollback, the GUI says that writes since the switch are lost, offers a dump first, and names the dump to import into the old version.
- **Choosing the target install.**
  - The GUI's writing commands require an explicitly saved XAMPP folder and never auto-detect.
  - Every CLI command that writes needs `--confirm-root` to match the resolved folder. The commands where it's optional are status or non-deleting variants, and they're bound to the journal.
  - So the first-match auto-detect order in `discover.rs` can't change the wrong install.
- **Passwords.** Clients get the password through a short-lived `--defaults-extra-file` written with `atomic_write_private`, never on a command line or in `MYSQL_PWD`. Files left by a crash are swept. The elevated relaunch's `--set-env` route is limited to three non-secret settings, and the password relaunch is never elevated and uses the environment block.
- **Backup contents.** `mysqldump` runs with `--single-transaction --routines --triggers --events --hex-blob`, and the backup covers every database except the three virtual schemas.
- **Default work folder** is `%LOCALAPPDATA%\xampp-toolbox-work`: per-user and not synced by OneDrive.
- **PHP builds.** Only thread-safe x64 builds are offered. A PHP 7 install is sent to the full upgrade instead of being half-converted. Downgrades of PHP, MariaDB and phpMyAdmin are caught in the full upgrade's preflight.
- **Webview.** Capabilities are `core:default`, `dialog:default` and `opener:default` only. The CSP is unchanged from pass 9. Four UI errors are swallowed: the settings load at startup (`ui/src/main.ts` line 2469, which falls back to the first-run state), and three refreshes in `ui/src/recovery-copy.ts` after an action that has already reported its result.
- **The 2.0.9 additions.** `KeepAwake` clears its state on drop and on a panic. The operation mutex is created without ownership, so several holders can share it. Inno runs elevated (`PrivilegesRequired=admin`), so its `AppMutex` check can see a mutex the elevated app created. The service messages name the missing component.
- **Release files.** Hashes, MSI payload and version all match (see Scope).

## Suggested order of work

1. **Before publishing:** M1 (two markers, real fixtures and a test) and M2 parts 1, 2 and 4.
2. **At the same time, since it's text only:** L1.
3. **When convenient:** L2 and M2 part 3.

M1 and M2 change code, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the build you take to the VM, as `CLAUDE.md` requires. (Done; see "Remediation status".)

For the VM run, it's worth adding:

- Load Xdebug 3 in the VM's XAMPP, add a removed function to a plain PHP page, run a same-line PHP update, and confirm it rolls back with "shows a PHP fatal error".
- Make a backup, then follow only `HOW-TO-RESTORE.txt` to restore one database into a fresh XAMPP of the same version. This doubles as the launch gate's restore drill.

## Remediation status (after the audit)

All four findings are fixed, and the version is bumped to **2.0.10** in `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json`, `package.json`, `package-lock.json` and `Cargo.lock`. `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. The fixes are committed (`f202b68`), and 2.0.10 is built from that commit with `scripts\build-gui-release.ps1`. `release-hashes.json` records `dirty: false` and `"msi_payload_matches_exe": true`, and both portable exes are byte-identical to `target\release`.

Verification, with a scratch `CARGO_TARGET_DIR`, nothing in `D:\xampp` touched: `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\`, passed every step.

- Tests: 1,044 passed, 0 failed, 18 ignored (6 new).
- Clippy with warnings denied: clean.
- UI build, third-party notices and packaging regression: passed.
- `npm audit`: 0 vulnerabilities. `cargo audit`: 0 vulnerabilities, 7 allowed warnings.
- Playwright smoke: all checks passed, including the 3 new ones.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed (parts 1, 3, 4) | `PHP_ERROR_MARKERS` (`src/health.rs`) adds `( ! )</span> Fatal error:` and `( ! )</span> Parse error:`. A new test covers Xdebug's HTML table for a fatal and a parse error, its text mode, and confirms Xdebug-formatted warnings and deprecations still don't count. The PHP check adds an Info finding, "Xdebug is loaded, so PHP errors appear in Xdebug's format. The site check after the switch reads that format too.", with a test. **Part 2 (a real captured Xdebug page as the fixture) isn't done:** it needs Xdebug's DLL downloaded and run. The fixture follows Xdebug's own `html_formats` layout; comparing it with a real page is in the VM list in `NEXT_SESSION.md`. The 256 KiB bound is now documented in `HEALTH_CHECKS.md` and `OPERATOR.md`. |
| M2 | Fixed (parts 1, 2, 4) | `BackupManifest::save` (`src/manifest.rs`) writes `HOW-TO-RESTORE.txt` (CRLF) beside every manifest, so every backup path gets one and it always matches the manifest. It names the date, XAMPP folder, MariaDB version, database port and what the backup holds, gives a ready `mysql.exe` line per database file (accounts and grants separately, with the same-series warning), and lists failed or excluded databases. The GUI backup result names the file. A new **Open backup folder** button (`open_backup_folder`, refuses any folder outside the work folder or without a manifest) opens it. The full upgrade's delete-old-install confirmation names the backup folder and the file (`FinalizeNotice.backup_dir`). The CLI `backup` prints its path. Tests: per-database lines, version and port; a partial backup's missing databases; the file written on save; two smoke checks. **Part 3 (bundling the docs, a Help link) isn't done:** the generated file covers the restore case, which was the finding. |
| L1 | Fixed | `OPERATOR.md` and `README.md` now say that VM release qualification (including the restore drill) is what remains, pointing to the launch gate. |
| L2 | Fixed | New pre-flight warning `mariadb_security` for the current MariaDB, matching the existing PHP one. `autopilot::component_support_notes` (from the same support tables as the component modes) drives a note on **Finished** (`autopilot_support_notes`, `#ap-finish-support`) naming each out-of-support PHP or MariaDB now installed and the mode that fixes it. Tests: no notes when the versions can't be read; a smoke check for the Finished note. |

**Docs brought up to date in the same change:**

- `HEALTH_CHECKS.md`: it didn't describe the 2.0.9 PHP-error check at all; it now lists every regression rule and the markers.
- `GUI.md`: its IPC table was missing about 70 commands (all of MariaDB, phpMyAdmin, recovery copy, diagnostics, and newer autopilot and wizard commands); it now lists every registered command. Its build line said to build only with `npm run tauri:build`, which contradicted `CLAUDE.md`; it now points to `build-gui-release.ps1`.
- `PRODUCTION-LAUNCH-GATE.md`: the audit tally (30 / 17 / 94 → 141 implemented, 0 open) and "next coding task remains BAK F3" (done) were stale.
- `FEATURE_MATRIX.md`: the CI row didn't say CI is manual-only.
- `CUTOVER_WIZARD.md`, `AUTOMATED_MODE_PLAN.md`, `PHP_ONLY_MODE_PLAN.md` and `MIGRATION-SAFETY.md`: the site check and backups as they now work.
- `NEXT_SESSION.md`: the 2.0.10 state and its VM checks.
- `docs/README.md`: points to this report. Pass 8 moved to `archive/`, with its links fixed.
