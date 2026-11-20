# Production readiness audit, pass 11: XAMPP Toolbox 2.0.10

Date: 2026-11-20. Source: HEAD `ce97521` (clean working tree). The release files were built from `f202b68`; since then only `release-hashes.json` has changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that isn't true, exposure of local services to the network, the integrity of what the app downloads and runs with administrator rights, and whether the app works for the XAMPP setups people actually have.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL issue found.** There are two HIGH findings. Neither damages anything: both refuse or fail closed. But each stops the app's main features from working for a large group of ordinary users.

- **H1.** Service state is read from the text that `sc.exe` prints, and those labels (`STATE`, `BINARY_PATH_NAME`) come from a per-language resource file. On a Windows display language that translates them, every service stop and start in the full upgrade, the MariaDB switch and the PHP switch waits out its timeout (up to 5 minutes each). It then reports that the service didn't stop or start, even though it did. The full upgrade's "services backed up" gate can never pass either. Service discovery already moved to the Windows API for exactly this reason; these call sites were left behind.
- **H2.** A typical developer's `htdocs` blocks the full upgrade and the file backup. On this machine, `D:\xampp\htdocs` holds 600,089 files (the limit is 100,000), reaches 19 folder levels (the limit is 12), and contains 9 junctions created by npm workspaces and git worktrees, which are refused outright. The refusal comes at pre-flight, before anything changes. But the advice is to move projects out, set environment variables, or "replace [junctions] with real folders", and that last step would break the projects.

Two LOW findings follow: the owner's Windows profile path in two tracked archive documents, and one imprecise sentence in the generated restore guide.

The 2.0.10 changes (the Xdebug markers, `HOW-TO-RESTORE.txt`, **Open backup folder**, the support notes) are sound. So are the areas earlier passes hadn't read closely that I read this time: tablespace repair, phpMyAdmin storage repair and `config_diff`. Details are under "Checked and found sound".

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 2 | H1, H2 |
| MEDIUM | 0 | none |
| LOW | 2 | L1, L2 |

## Scope

**Left out on purpose.**

- Testing on a disposable VM. You've said that's your job.
- Items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repo, and AR-3 manual-only CI.
- The decision not to sign releases, and the `chrono` replacement already planned.
- The deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`).
- Requiring Apache and MariaDB to be Windows services. That's a design decision, and pass 9 fixed the messaging.

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was changed. I read from `D:\xampp\htdocs` only, to count files, depth and links.

- `cargo test --workspace`: 1,044 passed, 0 failed, 18 ignored. Same as the 2.0.10 build.
- I recomputed the SHA-256 of every file in `release\`. All five match `release-hashes.json`. `xampp-toolbox-gui-2.0.10.exe` is byte-identical to `target\release\xampp-toolbox-gui.exe`, and `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.10.exe`.
- I read `C:\Windows\System32\en-US\sc.exe.mui`. The `STATE              : %6  %7` and `BINARY_PATH_NAME   : %9` lines are message resources, which Windows localises per display language (H1).
- I scanned `D:\xampp\htdocs` read-only: 600,089 files, deepest path 19 levels, 9 junctions (H2).

**Checked by reading.**

- The 2.0.10 diff: `manifest.rs` (restore guide), `commands.rs::open_backup_folder`, `health.rs` markers, `autopilot::component_support_notes`, and the backup-scope wording.
- `jobs.rs::mysqldump_database_from` (to confirm the restore guide's command lines work: dumps use `--databases`, so each carries its own `CREATE DATABASE` and `USE`).
- `mariadb_update/tablespaces.rs`: plan, decide, repair, move-out and restart.
- `phpmyadmin_update/storage_repair.rs`: the repair flow and its gates.
- `config_diff.rs` and the `php.ini` and `my.ini` handling in `carry_forward.rs`.
- `services.rs`, `discover.rs` (service listing), `mariadb_update/control.rs`, and every `sc.exe` call site.
- `jobs.rs` robocopy summary parsing (including the translated-label fallback).
- `file_inventory.rs` htdocs limits, `cutover.rs` link and size blockers, `jobs.rs::production_links`.
- `safety_io::operation_lock` and `normalized`, `production_endpoints.rs` client defaults, `diagnostics.rs` redaction, `elevated_launch.rs`, `power.rs`, the window close guard, the Inno script, `tauri.conf.json` and the capabilities.
- Error handling across `ui/src/*.ts` (swallowed errors).
- What git tracks, ahead of a public release.

**Not read closely.** `local_https`, `local_sites`, `wordpress_rollout.rs`, `recovery_copy.rs`, the PHP and MariaDB `prepare.rs`, and most of `ui/src/main.ts` beyond error handling. Earlier passes read most of these. A clean result here doesn't mean they're sound.

## HIGH

### H1. Service state comes from translated `sc.exe` text, so switches and the full upgrade fail on non-English Windows

- **Where:**
  - `src/services.rs` line 355 (`sc_state_code`): accepts only a line whose key is exactly `STATE`.
  - `src/services.rs` line 322 (`extract_image_path`): reads only a line starting with `BINARY_PATH_NAME`.
  - `src/services.rs` line 912 (`wait_for_service_state_patiently`), and `wait_for_service_state` and `service_running` (line 369), which are built on it.
  - `src/services.rs` line 828 (`assert_production_mariadb_service_stopped`): runs before the cold snapshot and the promote.
  - `src/services.rs` line 245 (`service_backup_exists`): matches on the image path that `extract_image_path` returns.
  - Callers: `mariadb_update/control.rs` (`ServiceMariaDb::start` and `stop`, 300-second timeout), `php_update/test_instance.rs` lines 934 to 958, `cutover_wizard/steps.rs` (stop services, start, recovery restarts: lines 1058, 1992, 2022, 2041, 2812, 2818), `autopilot/cutover.rs` line 1033.
- **What:** `sc query` and `sc qc` print their field labels from `sc.exe.mui`, the per-language resource file. On this machine, `en-US\sc.exe.mui` holds `STATE              : %6  %7` and `BINARY_PATH_NAME   : %9` as message strings. Windows localises these resources per display language, so a translated label (German `STATUS`, for example) is expected. The app then sees no `STATE` line, and `sc_state_code` returns `None`.

  The code already knows this. `discover.rs` line 263 replaced `sc.exe` parsing for service listing with `EnumServicesStatusExW` and `QueryServiceConfigW`, with the comment that the `STATE` line was something "no caller could compare against". The wait loops, the stopped-check before the swap and the service backup still parse the text.

  What a user on a translated Windows would see:
  - **MariaDB switch:** `sc stop` succeeds, so MariaDB stops. The wait never matches, so `ServiceMariaDb::stop` fails after 300 seconds with "did not reach STOPPED". Any restart on the failure path goes through `ServiceMariaDb::start`, which waits the same way, so it too reports failure after a successful start. Meanwhile `running_state` uses the API and reports the true state, so the app's messages contradict each other. (I traced the stop and start waits, not every branch of the switch's failure handling.)
  - **PHP switch:** the same, with Apache and a 60-second timeout.
  - **Full upgrade:** the "stop services" step stops Apache, then fails before stopping MariaDB, so the maintenance window is open with Apache down. Recovery restarts go through the same wait. If the waits were bypassed, `assert_production_mariadb_service_stopped` would still always refuse the cold snapshot and the promote.
  - **Services backup gate:** `extract_image_path` returns an empty string, so `service_backup_exists` is false even after the user runs the services backup. The full upgrade stays stuck on "run backup-services".
- **Who it hits:** anyone whose Windows display language translates these labels. XAMPP has a large non-English user base (German, Spanish, French, Portuguese, Italian and others).
- **Why HIGH:** no data is lost, and every path fails closed. But the app's main modes can't complete for a large group of users. They lose up to ten minutes per attempt to timeouts, and are told a service is down when it isn't. That matches "a common setup the app can't serve, or misdirects".
- **Confidence:** the labels are proven localisable; I didn't confirm the wording in each language. The fix doesn't depend on that: it removes text parsing from these paths altogether.
- **Fix:**
  1. Add `service_state(name) -> Result<u32>` in `services.rs`, using `OpenSCManagerW`, then `OpenServiceW` (`SERVICE_QUERY_STATUS`), then `QueryServiceStatusEx` (`SC_STATUS_PROCESS_INFO`), and return `dwCurrentState`. The `Win32_System_Services` feature is already enabled, and `discover.rs` lines 268 and 391 already open the SCM this way.
  2. Use it in `wait_for_service_state_patiently`, `service_running` and `assert_production_mariadb_service_stopped`. Keep the existing state constants and pending-state logic; only the source of the number changes.
  3. In `backup_services`, take the image path from `QueryServiceConfigW` (the `discover.rs` helper) instead of `extract_image_path`. Keep writing the `sc qc` and `sc query` text files as a human-readable record only.
  4. Starting and stopping can stay on `sc start` and `sc stop`: they're judged by exit code (`service_request_result`, `sc_exit_ok`), which isn't translated. Moving them to `StartServiceW` and `ControlService` would remove `sc.exe` entirely, but that's optional.
  5. **Tests:** a unit test that `service_backup_exists` works from an image path supplied by the API helper, not from `sc` text. Then a test, using a fake state source, that `wait_for_service_state_patiently` returns once the state reads 1 or 4 whatever `sc` prints. Delete `sc_state_code` or keep it only for display.

### H2. A typical developer `htdocs` blocks the full upgrade and the file backup

- **Where:**
  - `src/file_inventory.rs` lines 648 to 649: `HTDOCS_RECONCILE_DEFAULT_DEPTH = 12`, `HTDOCS_RECONCILE_DEFAULT_MAX_FILES = 100_000`.
  - `src/file_inventory.rs` line 54 (`scan_htdocs_for_promote`): any link is an error.
  - `src/cutover.rs` lines 708 to 755 (`backup_link_blocker`, `link_blocker`, `htdocs_limit_blocker_with`) and `src/jobs.rs` line 611 (`production_links`, which walks the whole XAMPP tree at unlimited depth).
  - `src/autopilot/preflight.rs` around line 137 (`htdocs_size` check), and `src/backup.rs` line 537 (the file copy refuses any link).
- **What:** I measured the owner's own XAMPP (read-only):

  | | `D:\xampp\htdocs` | Default limit |
  | --- | --- | --- |
  | Files | 600,089 | 100,000 |
  | Deepest path | 19 levels (`…\node_modules\protractor\node_modules\selenium-webdriver\node_modules\ws\node_modules\bufferutil\build\Release\.deps\…`) | 12 |
  | Junctions | 9 | 0 allowed |

  All 9 junctions are ordinary developer tooling, and every one points to another folder *inside the same `htdocs`*:
  - 5 created by npm workspaces (`intopia-web-scan\node_modules\@intopia\* → apps\…, packages\…`)
  - 4 created in Claude Code agent worktrees (`.claude\worktrees\agent-…\node_modules → …\node_modules`)

  These numbers aren't unusual. One Laravel or React project with `node_modules` and `vendor` is often 30,000 to 80,000 files, and a stock Laravel 11 framework tree already goes 12 to 13 levels deep below the project folder. Any npm, Yarn or pnpm workspace creates junctions on Windows, and pnpm builds all of `node_modules` from them.

  The result:
  - **Full upgrade:** pre-flight fails `htdocs_size` (and the links check). Refusing at pre-flight is right, since pass 8 moved it before the outage. But the message offers two ways out: move projects out of `htdocs`, or "raise `XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES` / `_DEPTH`". It doesn't mention the **Settings → Promote / htdocs reconcile limits** fields the app already has, and `OPERATOR.md` calls raising them a weakening of the check, to be used only as a last resort.
  - **Junctions have no way through at all.** `link_blocker` says "Replace them with real folders, or move them out". Replacing workspace junctions with copies breaks the workspace, and the user's only real option is to delete `node_modules` and the worktrees.
  - **File backup:** the same link check refuses the file copy, leaving database-only backups. The full upgrade needs a full-install backup, so it's blocked on this route too.
- **Why HIGH:** the full upgrade is the headline feature. It can't run on the owner's own machine, and probably not on most developer machines with Node or Composer projects in `htdocs`. Nothing is damaged, but the advice either doesn't help (environment variables, for a GUI user) or does harm (replacing junctions with real folders). This is the same class as pass 8 H1 (custom ports) and pass 9 H1 (services).
- **Fix:**
  1. **Allow links whose target is inside the same `htdocs`.** Canonicalise each link's target. If it's under the canonical `htdocs` and isn't itself a link, its content is already copied and checked through its real path. Record such links (path to target, relative) in the scan, the backup manifest and the assembly manifest. Skip them in the copy (robocopy `/XJ` already does) and in the file-by-file recheck. Recreate them as junctions in the preview before the promote: the repo already makes junctions with `cmd /c mklink /J` in `cutover.rs` lines 849 and 878. List them in `HOW-TO-RESTORE.txt` so a restore of the file copy can recreate them. Keep refusing links that point outside `htdocs`, or outside the XAMPP folder.
  2. **Set the limits by time, not by fixed numbers.** Depth costs nothing by itself (the walk is iterative), so raise its default to the existing cap of 64 or drop it. For files, pre-flight already counts them: estimate the outage the recheck will take (files × measured per-file cost, or files and total bytes when `quick_htdocs_promote_check` is off). Show that estimate, and let the user accept it for this run, rather than refusing at 100,000.
  3. **Fix the messages.** Name the Settings path in the `htdocs_size` failure, give the counts found against the limits, and stop advising "replace them with real folders" for in-`htdocs` links. Tone down the "last resort" wording in `OPERATOR.md` once item 2 makes the trade-off visible.
  4. **Optional, larger:** the promote already renames the whole tree. Moving `htdocs` across by a same-volume rename, instead of mirroring and rechecking it during the outage, would make its size irrelevant to downtime. It needs care in rollback, so treat it as a design change, not part of this fix.
  5. **Tests:** a junction inside `htdocs` to a sibling folder: pre-flight passes, the backup holds the target once and records the link, and the preview recreates the junction. A junction to a folder outside `htdocs` is still refused. A tree deeper than 12 levels passes at the new default. The `htdocs_size` failure text names the Settings path.

## LOW

### L1. Two tracked archive documents contain the owner's Windows profile path

- **Where:** `docs/archive/NEXT-SESSION-2026-11-09-cutover-blocked-on-backup-verify.md` line 23, and `docs/archive/WORDPRESS-TEST-404-HANDOFF-2026-11-15.md` lines 12, 38 and 44 (`C:\Users\<name>\AppData\Local\xampp-toolbox-work…`).
- **What:** `.gitignore` already keeps `vm-logs\` (which holds a real backup manifest with that username and real database names) and the personal WordPress catalogue out of git. These two archived notes slipped through. `NEXT_SESSION.md` says CI triggers come back when the repo goes public.
- **Fix:** replace the path with `%LOCALAPPDATA%\xampp-toolbox-work…` in both files before the repository is made public. They're also in git history; decide whether that matters to you (a username only, so probably not).

### L2. The restore guide says a restore "replaces" a database's tables, but tables created after the backup stay

- **Where:** `src/manifest.rs`, `restore_guide`: "Restoring a database replaces its tables. Anything written since this backup is lost."
- **What:** each dump has `CREATE DATABASE IF NOT EXISTS` and `DROP TABLE IF EXISTS` for each table it holds, but no `DROP DATABASE`. Tables created after the backup, such as a plugin installed since, survive the restore next to the restored ones. For WordPress, that can leave a plugin's tables without the options rows that refer to them. That's harmless, but not what the sentence says.
- **Fix:** "Restoring a database replaces the tables in this backup with their backed-up contents. Tables created since the backup are left as they are; to get the database exactly as it was, drop it first (`DROP DATABASE name;`) and then restore." Update the matching test.

## Checked and found sound

- **2.0.10 restore guide.** Each dump is made with `--databases`, so the per-file `mysql.exe … < "sql\database-NNNN.sql"` lines create and select the right database with no database argument. Successful exports store paths relative to the backup folder, so the lines work from a Command Prompt opened there. Failed exports, which keep absolute paths, are left out of the commands and listed under "Not in this backup". The `mysql` database has its own same-series warning and `FLUSH PRIVILEGES`.
- **Open backup folder.** Refuses anything outside the work folder (normalised, case-insensitive), or without a `backup-manifest.json`.
- **Tablespace repair.**
  - The plan only reads.
  - The repair re-plans under both locks, and refuses unless the plan equals the one the user reviewed.
  - Every file is copied and hash-verified, and the journal written, before the data folder changes.
  - The move-out is uncancellable. Any failure puts the files back, restarts, and closes the record only once every original matches its copy and MariaDB runs.
  - Partitioned tables and unreadable names are left for manual repair.
  - `quoted_table_of` builds the SQL from the file name, so a dotted name can't `DISCARD` the wrong table.
- **phpMyAdmin storage repair.** Typed-path authorisation, both locks, and a refusal during an open phpMyAdmin update. It won't grant to `root` or on a system database. Offline repair needs a separate approval, the service, elevation, a free-space check and a journal, and no user SQL is accepted.
- **`config_diff.rs` and `php.ini`.** `config_diff` only reads and reports. The user's `php.ini` extensions and limits are carried by `carry_forward.rs` only where the new PHP has the DLL. `my.ini` options are allow-listed.
- **Robocopy summaries** are read by position when the labels are translated, and an unreadable summary blocks. This is the right pattern, and the one H1 needs for `sc.exe`.
- **Operation locks** key on the normalised, lowercased path, so `c:\xampp` and `C:\xampp` share one lock. The smoke test's uppercase-drive requirement is a test-harness matter, not a product bug.
- **Credentials.** The temporary client options file quotes the password (tested with `#` and quotes), is written private to `%TEMP%`, removed on drop, and swept after a crash. Diagnostics redact known secrets and `password=`-style assignments.
- **Install and shutdown guards.** The Inno wrapper waits on the operation mutex. An MSI upgrade during a job hits the same `WM_QUERYENDSESSION` refusal Restart Manager uses, and closing the window is prevented while a job runs.
- **Target selection.** Auto-detect only tries a short list of common folders, and every write needs the explicitly saved or confirmed root (unchanged since pass 10).
- **UI errors.** The only swallowed errors are the three recovery-copy refreshes pass 10 noted.
- **Release files.** Hashes and binary identity match (see Scope).

## Suggested order of work

1. **H1.** Small and self-contained: one helper on an API the code already uses, three call sites, and the services backup. Without it, every non-English user's first switch fails.
2. **H2, items 1 and 3** (links inside `htdocs`, and the messages), then **item 2** (time-based limits). Run the result against a copy of a real developer `htdocs`, not only fixtures. Item 4 is a later design change.
3. **L1** before the repository goes public. **L2** whenever `manifest.rs` is next touched.

Both HIGH fixes change code, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the next build you test or publish, as `CLAUDE.md` requires.

## Remediation status (after the audit)

All four findings are fixed in the working tree. The version is bumped to **2.0.11** in `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json`, `package.json`, `package-lock.json` and `Cargo.lock`. `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. **Not yet committed or built:** commit, then run `scripts\build-gui-release.ps1`, so `release-hashes.json` records the commit with `dirty: false`.

Verification, with a scratch `CARGO_TARGET_DIR`, nothing in `D:\xampp` changed: `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\`, passed every step.

- Tests: 1,056 passed, 0 failed, 18 ignored (12 new).
- Clippy with warnings denied: clean.
- UI build, third-party notices and packaging regression: passed.
- `npm audit`: 0 vulnerabilities. `cargo audit`: 0 vulnerabilities, 7 allowed warnings (unchanged).
- Playwright smoke: all checks passed.

| ID | Status | What changed |
| --- | --- | --- |
| H1 | Fixed | New `discover::service_current_state` (`OpenServiceW` + `QueryServiceStatusEx`) and `discover::service_image_path` (`QueryServiceConfigW`). `services::current_state` uses the API, falling back to English `sc query` text only if the service manager can't be asked; it never guesses a state. `wait_for_service_state_patiently` (now via `wait_for_state_with`, which takes its state source as a parameter), `service_running` and `assert_production_mariadb_service_stopped` all read the code from it. `backup_services` takes the image path from the API, so `service_backup_exists` works whatever the display language; the `sc` text files are kept as a readable record. Starting and stopping still go through `sc start`/`sc stop`, judged by exit code. Tests: the wait finishes on codes alone (pending then stopped, pending then running) and fails at its timeout when the state can't be read; the API answer wins without the text being read, English text is the fallback, a translated label with no API answer is an error naming the service; and a Windows-only test reads `RpcSs` from the real service manager (running, `svchost.exe` command line, an unknown service is an error). |
| H2 | Fixed (items 1 to 3; item 4 not done) | New `src/htdocs_links.rs`: a junction or folder symlink under `htdocs` whose resolved target is a real folder under the same `htdocs` (not `htdocs` itself, not a folder holding the link) is *carried*. `production_links` (pre-flight and backup), the shallow scan before every robocopy, `scan_htdocs_for_promote`, the promote's file-by-file check (full and quick) and its top-level entry check pass over carried links and still refuse every other link. The backup records them in `file_copy.htdocs_links`, and `HOW-TO-RESTORE.txt` lists a `mklink /J` line for each. The promote reads them from the stopped live `htdocs` before the rename and makes them again (`mklink /J`, then checked) after both copies and before the incomplete-marker goes, so a failure is an incomplete promote that rolls back. Defaults are now 64 levels and 1,000,000 files; settings files that hold the old default pair (12, 100,000) load as the new defaults, and any other saved value is kept. The downtime estimate adds the htdocs check (both trees read, or nothing with the quick check). The refusal messages name **Settings → Promote / htdocs reconcile limits** and the numbers, and no longer advise replacing links with real folders. Tests: scan and recreate (carried, outside, loop; idempotent; refuses something in the way and an escaping record; deleting the folder keeps the target), the restore line, end to end on a fake install (workspace junctions nested and top-level: pre-flight, backup and size checks pass, the check against a copy without the links finds nothing missing, and they're made again in the copy), the settings migration, the estimate, and the restore guide's link section. Checked read-only against the real `D:\xampp`: the link, backup and size checks that refused before now pass, and all 9 junctions are recognised as carried with the right targets. **Item 4** (moving `htdocs` by rename instead of copying it during the outage) is a design change and was left out, as the finding said. |
| L1 | Fixed | The profile path in both archived documents is now `%LOCALAPPDATA%` (and `$env:LOCALAPPDATA` in the PowerShell line). It is still in git history. |
| L2 | Fixed | The restore guide says only the backed-up tables are replaced, that newer tables stay, and how to start clean (`DROP DATABASE name;`). Test added. |

**Docs brought up to date in the same change:** `OPERATOR.md` (the new limits, the settings migration, and a "Links in `htdocs`" paragraph), `MIGRATION-SAFETY.md` (the link exception), the in-app Settings hint, `NEXT_SESSION.md` (2.0.11 state and its VM checks), and `docs/README.md` (points here; pass 9 moved to `archive/` with its links fixed).
