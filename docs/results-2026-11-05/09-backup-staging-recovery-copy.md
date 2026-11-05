# 09: Backup, verify, jobs/robocopy, recovery copy, staging pipeline (reviewer report)

Read-only review against `97baaa9`. No tests were run.

## Key answers

1. **"Staging only" holds, with exceptions.**
   - Nothing kills processes by name. `isolate.rs:66-70` and `:351-373` only check the staged tree.
   - The test DB, test Apache and recovery copy are stopped by PID after an identity check (`owned_process.rs:117-148`; `test_db.rs:207-239`; `apache_smoke.rs:233-237`; `recovery_copy.rs:543-559`).
   - Production mysqld is never started. The test DB uses the staged mysqld on 3307 with its own datadir (`test_db.rs:96-101`, `:147-152`). The recovery copy uses a confined ini (`recovery_copy.rs:355-407`).
   - wp-config edits stay in staging, with safe values and `php -l` (`wordpress_rollout.rs:473-483`, `:644-657`). Promote mirrors production htdocs over the preview (`steps.rs:938-959`).
   - Exceptions: F3, F4, F5.
2. **robocopy.** Exit codes of 8 or more are errors (`jobs.rs:423-432`). Translated summaries are parsed by position (`jobs.rs:547-584`; test `a_translated_summary_is_read_by_position_even_in_another_code_page`), so non-English Windows does not block every backup. Still plausible only: a language whose summary doesn't use six plain integers.
3. **mysqldump.** The password goes in a temp `[client]` file and `MYSQL_PWD` is cleared (`production_endpoints.rs:163-187`, `:400-406`). Options: `--comments --single-transaction --routines --triggers --events --hex-blob` (`jobs.rs:676-687`). The `-- Dump completed` tail is checked (`:729-749`). MyISAM tables in a live dump aren't consistent with each other, and that isn't documented.
4. **Verify.** The inventory is hashed from the copy (`backup.rs:131`). A `None` failed count is an error (`verify.rs:105-109`, `:134`). See F7 and F9.
5. **Recovery copy.** Runs on 3310 loopback with `--standalone`, no pipe and no service. See F3 and F15.
6. **Restore.** There is no restore of the standalone backup into production, it isn't documented, and it isn't tested. `import_backup_sql` only targets the test server. OPERATOR.md:96-97 covers only the switch's own dumps.

## Findings

- **F1 MEDIUM, PLAUSIBLE: the standalone backup has no free-space check and leaves partial dumps on failure.**
  - Where: `backup.rs:137-153` cleans up only on cancel; `:239-316`; `jobs.rs:707-721` removes the dump only on cancel; `:387-442`.
  - Same pattern as `mariadb_update/switch.rs:314-322` and `recovery_copy.rs:301-309`.
  - Scenario: the work folder is on the install drive. The backup fills it under live MariaDB and Apache, and the leftovers keep the drive full.
  - Fix: estimate htdocs plus `data_length` and refuse when free space is too low or unreadable. Delete a failed dump.
- **F2 MEDIUM, CONFIRMED: the standalone backup silently leaves out `test`, `phpmyadmin` and `mysql`, yet reports "COMPLETE BACKUP VERIFIED".**
  - Where: `discover.rs:407-427` (`is_system_database`), `backup.rs:254-258`, `manifest.rs:106-114`.
  - The switch's own backup includes them (`mariadb_update/switch.rs:69-77`). `mysql/data` is excluded from the file copy (`jobs.rs:515`), so accounts and grants are lost.
  - Fix: back up everything except `information_schema`, `performance_schema` and `sys`. At minimum, list what was skipped and label the backup PARTIAL.
- **F3 MEDIUM, PLAUSIBLE: recovery-copy client commands can reach production on 3306.**
  - Where: `recovery_copy.rs:518`, `:530`, `:550` (SHUTDOWN) and `:208` (export) use `configure_client(root(work))`, which re-reads the copy's `my.ini` (`production_endpoints.rs:358`) and falls back to `unwrap_or(3306)` (`:110-115`). `owns_port(source.port)` (`:548`) doesn't bind the client.
  - Scenario: the copy's `my.ini` is missing or edited. Stop sends SHUTDOWN to production with the same root password, and Export dumps production as if it were the rolled-back data.
  - Fix: pass `--no-defaults` (or the password file) plus `--host=127.0.0.1 --port={source.port}` from `source.json`.
- **F4 LOW (CONFIRMED in code; that the ZIP contains them is PLAUSIBLE): isolate doesn't rewrite drive-relative `\xampp\...` paths.**
  - Where: `isolate.rs:249-256` → `path_rewrite.rs:91-97` (`COMMON_ROOTS` all have a drive letter, `discover.rs:36-42`). Validate checks only one form (`isolate.rs:175-185`). `start_test_apache` has no DocumentRoot check (`apache_smoke.rs:193-228`).
  - The PHP and MariaDB modes handle these paths (`php_update/prepare.rs:603-620`, `mariadb_update/control.rs:324-327`).
  - Effect: with the work folder on the production drive, staged PHP writes sessions and logs into production and loads its PEAR.
- **F5 LOW, PLAUSIBLE:** `wordpress_rollout.rs:550-562` doesn't check absolute `WP_CONTENT_DIR`, `UPLOADS`, `WP_TEMP_DIR` or `WPCACHEHOME`, so the test site writes into production's wp-content. `:380` uses `from_utf8_lossy` on wp-config.
- **F6 LOW, CONFIRMED: deeper junctions are still silently left out.**
  - Where: the scan depth is 3 outside htdocs and 12 inside (`jobs.rs:484-488`), while robocopy `/XJ` (`:406`) skips junctions at any depth.
  - This is the same symptom as fixed #12, from another cause.
- **F7 LOW, CONFIRMED: a backup without a file copy can become "latest".**
  - Where: any fully successful backup, including `skip_file_copy` and the switch's `ensure_backup`, rewrites `latest-backup.json` (`backup.rs:106`, `:185-197`; `switch.rs:324-332`). Verify then says COMPLETE (`verify.rs:129`, `:174`), and stage and promote accept it (`stage.rs:85`, `steps.rs:1048`).
  - Effects: Assembly fails without explaining why. Test-DB import drops and replays `mysql` (`test_db.rs:299-327`).
- **F8 LOW, CONFIRMED:** the single-backup fallback can pick a backup whose exports failed (`backup.rs:231-233`, `:406-426`). `integrity_ok` ignores failed exports (`verify.rs:174-175`), and import skips them silently (`test_db.rs:290-303`). This contradicts `OPERATOR.md:144`.
- **F9 LOW, CONFIRMED:** `backup.rs:101-103` uses `load(..).ok().and_then(|m| m.file_copy)`. A transient read failure drops `file_copy`, and verify then skips every file check and says COMPLETE.
- **F10 LOW, CONFIRMED:** a corrupt catalog reads as empty and is saved over the user's file (`wordpress_rollout.rs:46-67`, `:150-176`; `main.rs:1142-1144`). A corrupt `known-releases.json` is rewritten with a single pin (`release.rs:54-59`, `:94-99`).
- **F11 LOW: legal database names are refused or may be garbled.**
  - CONFIRMED: `backup.rs:372-379` refuses names longer than 64 bytes (MariaDB allows 64 characters) and names containing `..`, `/` or `\`, even though files are named by index.
  - PLAUSIBLE: discovery runs without `--default-character-set` and trims names (`discover.rs:388-393`, `:410`).
- **F12 LOW, PLAUSIBLE:** locked or deleted session and temp files in `xampp\tmp` make the backup fail intermittently (it fails safe). A datadir elsewhere under the root is copied while live (`jobs.rs:406`, `:514-526`).
- **F13 LOW, CONFIRMED: misleading status text.**
  - "COMPLETE BACKUP VERIFIED" is printed without verifying (`manifest.rs:110`, `main.rs:911`, `commands.rs:612`).
  - "0 service(s)" appears when the listing failed (`rehearse.rs:163`, `prepare.rs:209`).
  - Readiness drops the error text (`wordpress_rollout.rs:234`).
- **F14 LOW, CONFIRMED:** a config package built after isolate carries the staged paths and `bind-address=127.0.0.1` (`config_pack.rs:57-61`, `:69`). It's review-only.
- **F15 LOW, PLAUSIBLE:** `services.rs:398` drops empty executable paths, so the recovery copy's `check_source` (`recovery_copy.rs:281`) can copy a running install. `copy()` ignores a non-default `datadir` (`:296-331`).
- **F16 LOW, CONFIRMED (staging):** chained rewrites (`path_rewrite.rs:101-117`) double paths when the work folder sits under a common root.

## Coverage rows

| Path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| Backup: files | ISSUE F1 | ISSUE F1, F12 | OK (`jobs.rs:317-331`) | ISSUE F6, F12; translated OK (`:551-584`) | ISSUE F9 | OK (`backup.rs:38-45`; CLI `main.rs:901`, GUI `commands.rs:587`) | n/a | ISSUE F13 |
| Backup: SQL | n/a | ISSUE F1 | n/a | ISSUE F2, F11 | OK (`backup.rs:303-311`) | OK (password file) | n/a | ISSUE F2, F13 |
| latest-backup.json | OK atomic (`:181`) | n/a | n/a | ISSUE F7 | ISSUE F8 | OK | n/a | ISSUE F8 |
| Service backup | n/a | NOT CHECKED (`run_sc` not read) | n/a | NOT CHECKED (translated `sc` output) | OK (`services.rs:53-56`) | OK (`cutover.rs:482-488`) | n/a | OK |
| Verify | n/a | n/a | OK | n/a | OK | OK (`verify.rs:53-55`, `:113-115`) | n/a | ISSUE F7 |
| Recovery copy: start | OK (`recovery_copy.rs:311-323`, `:470-474`) | OK port (`:431`); space at `:301` (unreadable = enough; work folder only) | n/a | ISSUE F15 | OK | OK (`:156`, `:271-280`) | OK (`:385-407`) | OK |
| Recovery copy: export | n/a | NOT CHECKED: no space check (work folder only) | n/a | ISSUE F11 | ISSUE F3 | OK | n/a | ISSUE F3 |
| Recovery copy: stop/remove | OK (`:556-562`, `:224`) | n/a | n/a | n/a | ISSUE F3 (`:550`) | OK (`:543`) | n/a | OK |
| Stage | OK (`stage.rs:143-157`) | NOT CHECKED: no space pre-check (work folder only) | OK (`:83-90`) | ISSUE F7 | OK | OK (`:40`, `:145-148`) | n/a | OK |
| Isolate | n/a | OK (`isolate.rs:64`) | n/a | ISSUE F4, F16 | OK | OK (`:52-62`, `:351-373`) | ISSUE F4 | OK |
| Validate | n/a | n/a | ISSUE F4 | ISSUE F4 | OK | OK | n/a | OK |
| Test DB: init/start/stop | OK (`test_db.rs:87`, `:157-174`) | OK ports (`:84`, `:146`) | n/a | n/a | OK | OK (`:39-43`, `:74-82`, `:130`, `:207`) | n/a | OK |
| Test DB: import | OK (`:295-298`) | n/a | n/a | ISSUE F7 | ISSUE F8 | OK (`:345-355`) | n/a | ISSUE F8 |
| Apache smoke / test site | OK (`apache_smoke.rs:170-172`) | OK (`:84`, `:201`) | n/a | ISSUE F4 | OK | OK | OK (`:89-104`) | OK |
| WordPress configure-db | OK (`wordpress_rollout.rs:426`, `:439-443`, `:455-470`) | n/a | OK | ISSUE F5 | ISSUE F10 | OK (`:365`, `:644-648`) | OK (`:473-483`) | ISSUE F13 |
| WordPress prepare-http | OK (`:587-589`, `:609`) | n/a | n/a | ISSUE F5 | OK | OK | OK (`:591-600`) | OK |
| Config package | n/a | n/a | n/a | ISSUE F14, F16 | OK | OK (`config_pack.rs:37-38`) | n/a | ISSUE F14 |
| Release pin | OK (`release.rs:99`) | n/a | n/a | n/a | ISSUE F10 | OK (`:93`) | n/a | OK |
| Prepare/rehearse/audit reports | n/a | n/a | n/a | n/a | ISSUE F13 | OK | n/a | ISSUE F13 |

## Step 3

- **#11:** fixed at `verify.rs:105-109` and `:134`. Test: `verify_fails_when_robocopy_reported_failed_files`. Other causes: F7, F8, F9.
- **#12:** fixed via `backup.rs:326-328` → `cutover.rs:562-582` → `jobs.rs:480-510`. Test: `junctions_anywhere_the_upgrade_copies_are_reported`. Other cause: F6.
- **Third-pass robocopy:** fixed at `jobs.rs:317-323`. No other causes found. Callers that don't check integrity: `test_db.rs:88`, `executor.rs:335` and `:421` (staging).
- **"Unreadable free space counts as enough":** still present at `mariadb_update/switch.rs:314` (SQL backup, MariaDB running) and `recovery_copy.rs:301` (work folder only). The standalone backup has no check at all (F1).
- **"Unknown path counts as not running":** still present at `services.rs:398` (F15) and `isolate.rs:369-372`.

## Acceptable fallbacks

- `verify.rs`: `:55`, `:68`, `:137-138`, `:202`
- `jobs.rs`: `:349-357`, `:423`, `:550`, `:178-179`, `:212`, `:295`, `:702`, `:714`
- `backup.rs`: `:49`, `:252`, `:150`, `:204-209`, `:294`, `:412`
- `test_db.rs`: `:70`, `:218-221`, `:257`, `:387`
- `apache_smoke.rs`: `:54`, `:135`, `:170-172`
- `recovery_copy.rs`: `:297`, `:321`, `:418`, `:435`, `:471-474`, `:500`, `:564`
- `wordpress_rollout.rs`: `:305`, `:392`, `:441`, `:663`, `:667`
- `isolate.rs`: `:181`, `:187-188`, `:352`
- `stage.rs`: `:156`
- `audit.rs`: `:25`
- `recovery_copy_commands.rs`: `:41`

## Untested branches

- **Backup:** disk full; mysqldump exiting non-zero and leaving a file behind; manifest reload failure; locked or vanished files; non-ASCII, space or backtick names; `skip_file_copy` becoming latest.
- **Pointer:** failed-export fallback; the component backup replacing the pointer.
- **jobs:** `mysqldump_database` with a fake exe; `run_robocopy` exit code ≥8 or cancel.
- **Recovery copy:** every client call; a failed copy; launch timeout; SHUTDOWN failing.
- **Test DB:** import; the `mysql` schema; `ensure_admin`.
- **WordPress rollout:** `configure_site_db` and `prepare_rollout_http` have no tests at all.
- **Isolate:** drive-relative rewrite; PowerShell failure.
- **Stage:** extraction failure part-way; SHA mismatch.

## Files

- **Read in full:** `backup.rs`, `verify.rs`, `jobs.rs`, `recovery_copy.rs`, `production_backup.rs`, `stage.rs`, `isolate.rs`, `prepare.rs`, `rehearse.rs`, `test_db.rs`, `apache_smoke.rs`, `wordpress_rollout.rs`, the catalog JSON (gitignored; holds the developer's real site and DB names), `config_pack.rs`, `audit.rs`, `manifest.rs`, `hash.rs`, `release.rs`, `release_discovery.rs`, `recovery_copy_commands.rs`, `recovery-copy.ts`.
- **Read in part:** `main.rs` 800-1160, 1310-1345, 1843-1934.

## VM checks

1. de-DE, fr-FR and ja-JP robocopy summaries, plus a locked file.
2. Drive-relative paths after isolate (F4).
3. Nearly full install drive during a backup (F1).
4. Recovery copy with the port line removed and a dummy listener on 3306 (F3).
5. Database names `test`, `café`, `a..b`, `` a`b ``, `"my db"`, and a 40-character Cyrillic name (F2, F11).
6. MariaDB switch backup followed by `test db-import` (F7).
7. Busy sessions during a backup (F12).
8. Non-elevated recovery copy against a running service install (F15).
