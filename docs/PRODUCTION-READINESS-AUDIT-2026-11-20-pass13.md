# Production readiness audit, pass 13: XAMPP Toolbox 2.0.12

Date: 2026-11-20. Source: HEAD `94ee874` (clean working tree). The release files were built from `7355616`. Since then only `release-hashes.json` has changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found.** On the code side, 2.0.12 is fit for the VM qualification run. Fix M1 to M4 before a public release. M2 and M3 touch real user setups that are common (Wordfence, a hand-installed `localhost` certificate).

The pass 12 fixes were re-read and hold (see "Checked and found sound"). This pass then went to the areas earlier passes kept listing as "not read closely":
- staging, isolation and the rehearsal servers
- the cutover wizard's steps other than promote and rollback
- Automatic mode from the page down to the backend
- backups, the restore guide, and the MariaDB data path

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 7 | M1 to M7 |
| LOW | 12 | L1 to L12 |

The MEDIUM findings, in priority order:

- **M1.** The wizard's post-cutover health check can compare against a stale or missing baseline, and it can pass a broken upgrade. Complete then ends the rollback window.
- **M2.** A WordPress test copy's `.htaccess` is never checked. Wordfence's `auto_prepend_file` makes the "isolated" test site run production's WAF code and write into production's `wp-content`.
- **M3.** A hand-installed `apache\conf\ssl.crt\server.crt` and `ssl.key\server.key` are silently replaced by the new XAMPP's stock pair. The review never lists them.
- **M4.** A backup marked "COMPLETE BACKUP VERIFIED" can fail part-way through restore, using its own guide's command lines, on stock XAMPP's `max_allowed_packet = 1M`.
- **M5.** Reloading the page during an automatic run shows "interrupted, Recover below" while the job is still running.
- **M6.** Automatic mode's Upgrade, Recover, Keep and Finalize can be entered twice by a double-click. The second entry frees the page lock while the first job runs.
- **M7.** Four Automatic mode commands don't check which run the page shows. "Continue" marks a run as tested without checking that it was paused for testing.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was touched.
- `cargo test --workspace`: 1,067 passed, 0 failed, 18 ignored. This matches the 2.0.12 build record.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as before. `chrono` is the only one that ships, and it's already planned.
- I recomputed the SHA-256 of every file in `release\`. All five match `release-hashes.json` (`commit 7355616`, `dirty: false`, `msi_payload_matches_exe: true`), and `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.12.exe`.
- A socket test on this machine confirmed L2: a listener on `0.0.0.0:P` or `[::]:P` doesn't stop a later bind to `127.0.0.1:P`.

**Checked by reading:**
- **The 2.0.12 diff:**
  - `htdocs_links::make_junction` and its `REPARSE_DATA_BUFFER`
  - the server-level `<Directory>` and marker header in `local_sites/conf.rs`
  - `paths::validate_prefix_syntax`
  - the PHP extension copy in `php_update/prepare.rs`
  - `current_step_matches`
  - the settings baseline in `ui/src/main.ts`
  - `sites.ts`
- **Staging and isolation:** `isolate.rs`, `stage.rs`, `prepare.rs`, `rehearse.rs`, `test_db.rs`, `config_pack.rs`, `path_rewrite.rs`, `apache_smoke.rs`, `production_config.rs`, `release.rs`, `release_discovery.rs`, `owned_process.rs`, `ports.rs`, and the isolation checks in `php_update/test_instance.rs`.
- **The wizard:** `cutover_wizard/` (the steps other than promote and rollback; `session.rs`, `assembly.rs`, `lock.rs`, `cert_refs.rs`), `cutover.rs`, `config_diff.rs`, and `carry_forward.rs` beyond its rules.
- **Automatic mode:** all of `ui/src/autopilot.ts`, `src-tauri/src/autopilot_commands.rs`, `src/autopilot/*`, and the job slot, close guard and elevated relaunch.
- **Data:** `backup.rs`, `verify.rs`, `manifest.rs` (the restore guide), the mysqldump call in `jobs.rs`, `disk.rs`, `hash.rs`, and the MariaDB switch, rollback dump and finalize.

## MEDIUM

### M1. The post-cutover health check isn't tied to this session's baseline, so it can pass a broken upgrade

- **Where:**
  - `src/cutover_wizard/session.rs:421`: `record_step` moves past every outcome except `Failed`, including a dry run and a skip.
  - `src/cutover_wizard/steps.rs:2641` (`weak_baseline_blocker`) returns `None` when the baseline step never completed live. It is the only baseline condition that `check_before_stop` (~2427) and `run_promote_tree` (~1243) check.
  - `steps.rs:937-1011` (`run_health_check`) loads `<work>\cutover-wizard\health-baseline.json` without checking which session wrote it, or when. Nothing removes that file between sessions.
  - `steps.rs:865` (`run_capture_health_baseline`) can run after the promote.
  - `steps.rs:942` accepts a Start production services that completed at any time, not necessarily after the promote.
- **What:**
  1. **Ordinary Advanced-mode clicking.** The user runs the baseline step before authorizing reads. It records a dry run, and the wizard moves on. They authorize, and Stop, snapshot, Promote, Validate and Start all pass. With no baseline file, Health check fails, but the upgrade was made with no "before" reference. If an earlier session on the same work folder left a `health-baseline.json` behind, Health check compares against that old capture instead. A site or database that was down then isn't counted as a regression now. Complete is accepted, and Rollback production is refused from then on.
  2. **Forced step.** Health check finds regressions after the promote. The user runs **Run (forced)** on Capture health baseline, which records the broken new install as the baseline. Health check then passes, and Complete closes the rollback window.
- **Not affected:** Automatic mode, because `check_access` requires live reads before any step.
- **Why MEDIUM:** Health check is the only automatic gate before the user accepts the upgrade, which ends rollback. In scenario 1 it gives a false pass through ordinary clicks. The old install is still in the rollback folder until the user deletes it, which bounds the damage.
- **Fix:**
  1. In `check_before_stop`, refuse unless Capture health baseline completed live in this session.
  2. Save the session's `created_at` and the capture time in the baseline. Health check requires a baseline from this session, captured before the last stop.
  3. Refuse Capture health baseline once `promote_changed_production(session)` is true, or while maintenance is pending.
  4. In `run_health_check`, require Start production services to have completed since the promote.
  5. Correct the doc comment on `cutover_wizard_run_step_forced` (`src-tauri/src/commands.rs` ~1586). It says steps advance only on a "successful, non-skipped, non-dry-run outcome", which isn't true.
  6. **Tests:** Stop refuses without a live baseline. Health check refuses a baseline from another session. Capturing a baseline after the promote is refused.

### M2. A WordPress test copy's `.htaccess` can run production's code and write production's files

- **Where:**
  - `src/autopilot/executor.rs:513-535` (WordPress rehearsal) copies the site folder into the staged `htdocs` unchanged, including `.htaccess` and `wordfence-waf.php`.
  - The staged `httpd.conf` gives `htdocs` `AllowOverride All`, so `php_value` lines in `.htaccess` apply under mod_php.
  - `src/isolate.rs:183-202` (`stage_isolation_problems`), called before every test Apache start (`apache_smoke.rs:38`), follows `httpd.conf` Includes and `php.ini` only.
  - `wordpress_rollout.rs` (`confined_path_defines`) checks `wp-config.php` only. Nothing in `src/` reads `.htaccess` for isolation.
- **What:** with Wordfence's "Extended Protection" on Apache mod_php, the site's `.htaccess` holds `php_value auto_prepend_file 'D:\xampp\htdocs\shop/wordfence-waf.php'`. That file names production's `wp-content\plugins\wordfence\waf\bootstrap.php`, and sets `WFWAF_LOG_PATH` to production's `wp-content\wflogs\`. Every request the user makes to the test copy while trying it:
  - runs production's WAF code
  - writes WAF config and attack data into production's `wflogs`

  Any other `php_value error_log`, `session.save_path` or `upload_tmp_dir` in a site's `.htaccess` leaks the same way.
- **Why MEDIUM:** this is a wrong-target write into production's site files, the same class as pass 12 M1. The trigger is common: Wordfence is one of the most installed WordPress plugins, and Extended Protection is its recommended setting. Production's database isn't reached, the writes are WAF state rather than content, and the rehearsal is opt-in. Those limits keep it below HIGH.
- **Fix:**
  1. **Simplest:** in the isolated `httpd-xampp.conf`, set `php_admin_value auto_prepend_file none` and `php_admin_value auto_append_file none`. `.htaccess` can't override a `php_admin_value`.
  2. **Also:** after publishing a test site, scan every `.htaccess` under it with the rules that already exist for `php_value`, `php_admin_value`, the path settings and `ProxyPass` (`php_update/test_instance.rs:338-349`, `375-381`). Either rewrite production's site path to the copy (in `.htaccess` and `wordfence-waf.php`), or refuse the site and say why.
  3. **Test:** a fixture site with Wordfence's `.htaccess` block is refused or neutralised before the test Apache starts.

### M3. A hand-installed `localhost` certificate is silently replaced by the new XAMPP's stock one

- **Where:**
  - `src/config_diff.rs:239-251`: for files under `apache\conf` that both installs have, only `.conf` files are compared. Every other file hits `if !is_conf || carried { continue; }`.
  - `config_diff.rs:381`: `apache\conf` is in `COVERED_FOLDERS`, so the content comparison skips it too.
  - `carry_forward::plan_internal` (~959-968) builds carry candidates only from that report.
  - `cert_refs::require_referenced_certificates` passes, because a stock file exists at the same path.
- **What:** a common XAMPP HTTPS guide says to overwrite `apache\conf\ssl.crt\server.crt` and `ssl.key\server.key` with a mkcert or self-made trusted certificate. After a full upgrade, the new install holds the stock pair at those paths:
  - The differences review and the carry page never mention the files.
  - `https://localhost`, and every SSL vhost using those files, serves an untrusted certificate.
  - The user's own pair survives only in the rollback folder and the backup. The delete-old-install notice doesn't list it.

  The same silent replacement applies to an edited `mime.types`, `magic` or `openssl.cnf`.
- **Why MEDIUM:** a common hand-made setup is changed without a word, after the user was told they'd see every setting and file only their install has. Nothing breaks (Apache starts), and the key isn't lost while the backup is kept.
- **Fix:**
  1. For non-`.conf` files under `apache\conf` that both installs have and that differ, add them to `files_differing` when their extension marks them as settings or keys (`crt`, `key`, `pem`, `cer`, `cnf`, `types` and similar). That gives a "use my copy" carry candidate.
  2. **Test:** a same-named `ssl.crt\server.crt` with different bytes is listed and offered for carrying.

### M4. "COMPLETE BACKUP VERIFIED" doesn't mean the dumps restore, and the guide's restore lines fail on stock XAMPP for large binary rows

- **Where:**
  - `src/jobs.rs:885-896`: dumps use `--hex-blob`, which doubles binary data.
  - `src/manifest.rs:164`, `:213-218`: each restore line is `"<root>\mysql\bin\mysql.exe" --protocol=tcp --port=N -u root -p < "sql\database-NNNN.sql"`.
  - `src/verify.rs:361-436` checks each SQL file's size, SHA-256 and `-- Dump completed` tail only. Nothing in `src/` ever imports a dump.
  - Stock XAMPP's `my.ini` sets `max_allowed_packet = 1M` under `[mysqld]`. The wizard's own test fixture reflects this (`cutover_wizard/steps.rs:4302`).
- **What:** a row with a BLOB or VARBINARY value over about 512 KB becomes a single INSERT over 1 MB once hex-encoded. Examples are a file or image stored in the database, a cache table, or a serialized binary option. Following `HOW-TO-RESTORE.txt`, the import stops with `ERROR 2006` or `1153 Got a packet bigger than 'max_allowed_packet'`:
  - By then the dump has already run `DROP TABLE IF EXISTS` and `CREATE TABLE` for that table, so the table is left empty or partial.
  - Every later table in the file is not restored.
  - The guide says nothing about this error.

  This hits someone who is already recovering.
- **Why MEDIUM:** the one recovery path the app gives for SQL backups can fail half-way, with the backup labelled verified. The data is still intact in the `.sql` file, and raising the limit and re-running fixes it, so it is recoverable.
- **Fix:**
  1. In the guide, add `--max-allowed-packet=1G` to the client command line.
  2. Add a step before the first import: `{client} -e "SET GLOBAL max_allowed_packet=1073741824;"`. This must be set globally, before the restore connection opens.
  3. Optional: record the longest line in each dump in the manifest, and warn in the guide when it exceeds 1 MB.
  4. Longer term: an optional test restore into the recovery-copy server would make "verified" mean restorable.

### M5. Reloading the page during an automatic run shows "interrupted, Recover below" while the job is still running

- **Where:**
  - `src/autopilot/run.rs:460-495`: `load_run` turns every `Running` task or cutover into `Failed` or `Interrupted` on each read. It doesn't check whether this process still holds the run's job or its `autopilot-run.lock`.
  - `autopilot_get_run` (`src-tauri/src/autopilot_commands.rs` ~400) returns the converted state to the page.
  - Nothing blocks F5, Ctrl+R or the context menu's Refresh (no handler in `ui/`, nothing in `tauri.conf.json`). The page's own text even says "Reload this page" (`ui/src/autopilot.ts` ~1769).
- **What:**
  1. During "Swap in the new version", the user presses F5.
  2. `offerResumeOnLaunch` reads the run and shows "The upgrade was interrupted… your XAMPP may be partly changed… Recover below" (`autopilot.ts` 1758-1765).
  3. The real job keeps running in the backend. Recover is refused with "another operation is already running".
  4. When the job finishes, the page never updates, because `onProgress` ignores events while not busy.
  5. During preparation, the Resume page likewise says "interrupted (the app closed or crashed…)".
- **Why MEDIUM:** during the outage the user sees a recovery screen for a crash that hasn't happened, and Cancel is gone even before the point of no return. The backend's job slot and close guard still hold, so nothing is run twice. Whether WebView2 allows the reload in a release build is the open question: confidence is plausible.
- **Fix:**
  1. In `autopilot_get_run` and the other read-only callers, skip the conversion when this process's current job is the run's, or when the run's lock is held by a live process. Return `running: true` instead, and have the page poll until the job ends.
  2. Block reload: `preventDefault` on F5, Ctrl+R and `contextmenu`, or turn off WebView2's browser accelerator keys.

### M6. Automatic mode's main actions can be entered twice, and the second entry frees the page lock early

- **Where:**
  - `ui/src/autopilot.ts:366-368`: `setBusy(true)` returns `true` when the page is already busy, so a second caller goes ahead.
  - Each handler awaits its `ask()` dialog before taking the lock: `upgrade()` ~1360/1375, `recover()` ~1498/1507, `keepDespiteSiteCheck()` ~1526/1533, `finalize()` ~1627/1647.
- **What:** a double-click on **Upgrade** opens two confirmations, and the user confirms both.
  1. The first call takes the backend job slot.
  2. The second is refused by the backend ("another operation is already running"). Its error path reads the run, which M5's conversion shows as `Interrupted`, so the page says "interrupted… Recover".
  3. The second handler's `finally setBusy(false)` calls `endOperation()`. It re-enables the controls and hides Cancel, all while the first job is still running.
  4. The page corrects itself only when the first call returns.

  No double cutover is possible: the backend refuses the second call. Pass 12 M6 fixed the same pattern for the wizard only.
- **Fix:**
  1. Make `setBusy(true)` return `false` when the page is already busy.
  2. Take the lock (or disable the button) before `ask()`, as the wizard's Run button now does.
  3. M5's fix also removes the misleading "interrupted" text.

### M7. Four Automatic mode commands don't check which run the page shows, and Continue doesn't check the run is paused

- **Where:**
  - `autopilot_resume`, `autopilot_start_test_site` and `autopilot_continue_after_tests` (`src-tauri/src/autopilot_commands.rs` ~700-741), and `autopilot_rehearse_cutover` (~245), take no run id. Every other action calls `ensure_shown_run`.
  - `src/autopilot/prepare.rs:318-332` (`continue_after_tests_with`) never checks that the run is `PausedForTests`. It sets `tests_reviewed = true`, and `drive` later records "you confirmed the test stack checks".
  - `guard_folder_change` (`src-tauri/src/commands.rs` ~384) allows a work-folder change while a run is paused or prepared.
- **What:**
  1. While paused for testing, the user switches the work folder in Settings to another folder that also holds a run.
  2. They return to the "Try the test copy" page, which is now stale, and click **Continue**.
  3. The other run is marked as tested without anyone looking at it, and its preparation is driven on.

  Resume and Rehearse likewise act on a run the page doesn't show.
- **Why MEDIUM:** this is the case `ensure_shown_run` was added for, and the gate between testing and the upgrade is passed without the check it records. Preparation only reads production, so nothing live changes.
- **Fix:**
  1. Pass `runId` and call `ensure_shown_run` in all four commands.
  2. In `continue_after_tests_with`, refuse unless the run is `PausedForTests`.
  3. Optional: count a paused or prepared automatic run in `guard_folder_change`.

## LOW

### L1. The wizard's pre-stop check doesn't repeat two of Promote's checks, and Promote doesn't repeat the drift check

- **Where:** `src/cutover_wizard/steps.rs` `check_before_stop` (~2412-2491) and `run_promote_tree`.
- **What:**
  - `check_before_stop` doesn't check that the config review is current (Promote refuses on that, ~1236).
  - It doesn't check that the rollback folder is still free (~1222). Only Run gates checked that, possibly days earlier.

  So a stop can be followed by a Promote refusal, which wastes the outage. Conversely, `ensure_production_matches_preview` and `stale_carried_content` run before the stop but not again in Promote. A `php.ini`, `my.ini` or vhost edit made while the services are stopped stays only in the rollback folder, with no warning.
- **Fix:** add both checks to `check_before_stop`, and call `ensure_production_matches_preview` again in `run_promote_tree` before the rename.

### L2. "Port is free" checks only 127.0.0.1

- **Where:** `src/ports.rs:9-12` (`is_port_free` binds `127.0.0.1:port`). Used by `isolate.rs:74`, `apache_smoke.rs:102/237`, `test_db.rs:84/146` and `rehearse.rs:140-157`.
- **What:** a listener on `0.0.0.0`, `[::]` or `[::1]` doesn't stop the bind, which I confirmed by test. So Docker, a Node dev server, or a production MariaDB moved to 3307 makes the check say "free". The test server then starts, and `OwnedProcess::owns_port` refuses because two processes listen on the port. Nothing reaches the wrong server, but the user gets "test HTTP listener is not owned by the child" with no hint of what holds the port. The rehearsal report can also print "Port 3306 (production MariaDB): free" while production is running.
- **Fix:** treat a port as free only when `owned_process::listening_pids(port)` is empty on any address, and name the process holding it.

### L3. A crash during a test Apache start or smoke test leaves an untracked `httpd.exe`

- **Where:**
  - `src/apache_smoke.rs:130-189`: the smoke child is never recorded or tied to the job object.
  - `start_test_apache` (~242-254) saves its identity only after a wait of up to 30 s.
- **What:** after a crash, kill, reboot or sign-out in that window, `httpd.exe` keeps port 8080 and the staged files open:
  - The next start says the port is in use.
  - Isolate refuses because "staged executables appear to be running".
  - Re-staging fails on locked files.

  The user has to find the process in Task Manager. Closing the window is blocked while a job runs, so the trigger is unlikely.
- **Fix:** use `owned_process::end_with_this_process` for the smoke child, and for the test Apache until it is committed. Save the identity right after the process starts, as `test_db.rs:158-159` already does.

### L4. The PHP test-copy isolation check misses `session.save_path = "N;path"` and `opcache.error_log`

- **Where:** `src/php_update/test_instance.rs:493-507`, `590-621`.
- **What:** for `"2;D:/sessions"`, the value is treated as relative and accepted, but PHP writes to `D:/sessions`. `opcache.error_log` isn't in the list of path settings. A path under production or an XAMPP root is still rewritten by `path_rewrite`, so only a shared folder outside XAMPP is affected.
- **Fix:** for `session.save_path`, check the part after the last `;`, and add `opcache.error_log` to the list.

### L5. A `php.ini` that isn't UTF-8 makes isolate fail with an error that doesn't name the file

- **Where:** `src/apache_php_preload.rs:37`, `57` use `std::fs::read_to_string`, after `isolate.rs:110-117` has kept the file's ANSI encoding.
- **What:** a Windows-1252 character in a comment, from an older Notepad, fails isolate with "stream did not contain valid UTF-8" and no path.
- **Fix:** read and write through `error::read_text_file`, keeping the encoding, as the rest of isolate does.

### L6. MariaDB-only update: a non-ASCII database name blocks the switch, and the message blames the backup

- **Where:** `src/mariadb_update/switch.rs:460` runs `SHOW DATABASES` through `sql()` without `--default-character-set=utf8mb4`, and decodes with `from_utf8_lossy` (`prepare.rs:750`). The backup lists databases with utf8mb4 and strict decoding (`discover.rs:558-566`). `backup_covers_install` (`switch.rs:82-96`) compares the two lists.
- **What:** a database named `café` reads as `caf\u{FFFD}` through 10.4's latin1 default. The comparison fails with "The backup doesn't cover the expected databases", even though the backup succeeded. It fails safe: nothing is stopped.
- **Fix:** pass `--default-character-set=utf8mb4` in `sql()` (which also fixes `tables()` and the finalize table count), and decode strictly.

### L7. The restore guide says to restore only into the original MariaDB version

- **Where:** `src/manifest.rs:188`.
- **What:** after a 10.4-to-11.x update is finalized, the pre-switch SQL backup is the only pre-upgrade copy, but the guide says to restore it into 10.4. User databases import fine into a newer server. Only the `mysql` system database needs the same version, and step 2 already says so.
- **Fix:** limit the same-version rule to step 2. Say that user databases can be restored into this version or a newer one.

### L8. The per-database free-space estimate is zero for names with `-`, spaces or non-ASCII characters

- **Where:** `src/backup.rs:403-407` sizes `datadir.join(name)`, but MariaDB stores `my-site` on disk as `my@002dsite`, so the size falls back to 0.
- **What:** that check falls back to its 1 GB margin alone. The whole-data-folder check at the start (`backup.rs:183-196`) still bounds the risk. Recovery copy's own estimate (`recovery_copy.rs:354`) counts `DATA_LENGTH` only: no indexes, and no doubling for `--hex-blob`.
- **Fix:** size each database from `information_schema.TABLES` (`DATA_LENGTH + INDEX_LENGTH`), and double it for hex, as the backup does.

### L9. Automatic mode: "continue without testing" after a reboot does something different from what it says

- **Where:**
  - `ui/src/autopilot.ts:1014-1016` offers it when the test site can't start.
  - `src/autopilot/executor.rs:718-726`: the test DB start is no longer valid after a reboot.
  - `src/autopilot/prepare.rs:458-464` resets `tests_reviewed`.
- **What:** continuing records "you confirmed the test stack checks". It also re-runs the database import and site steps, which resets `tests_reviewed`, so after a long re-import the user lands back on the test pause. If the site still won't start, the only way past is Start over with the test pause turned off.
- **Fix:** add an explicit "skip testing" that is recorded as skipped, and check whether the test DB needs rebuilding before offering to continue.

### L10. Automatic mode shows stale state when you come back to it, and has no rollback button after an upgrade it finished

- **Where:**
  - `ui/src/autopilot.ts` `enter()` (~1991-1997) shows the last page from memory.
  - The finish page offers no rollback, though `recover_with` accepts a completed, unfinalized run (`src/autopilot/cutover.rs:527-534`).
- **What:**
  - After a Rollback production in Advanced mode, the finish page still says "installed and running" and offers Finalize. The backend refuses it, which is correct.
  - Opening such a run fresh shows "stopped at an unknown step: ." (~1745-1756).
  - To undo a finished upgrade, the user is sent to the wizard.
- **Fix:**
  1. Reload the run on entry, and word the reconciled rollback separately.
  2. Offer "Put my old XAMPP back" on the finish page, with the typed-folder form.

### L11. Automatic mode: swallowed errors and small state gaps

- **Errors that are swallowed or leave the page stuck:**
  - In `runPreparation`, the second `autopilot_get_run` (`autopilot.ts` ~866) has no catch. If it throws, the outcome panel and its Retry are never shown.
  - The `.ap-browse`, `ap-pick-archive` and `ap-cancel` (~1898) handlers have no catch. A failed Cancel stays disabled.
  - `ensureTestSite` runs a job outside `setBusy`, so a quick Continue gets a confusing "interrupted before…" message.
- **Ownership check:** `set_upgrade_preferences` (`src/autopilot/cutover.rs:826-848`) skips the autopilot lock and `ensure_run_belongs_here`. A run file copied in from another folder could have its original overwritten. The trigger is contrived.
- **Lost record:** a rehearsal after a rolled-back upgrade replaces `run.cutover` (`cutover.rs:191`). That drops the displaced-folder path and its "recover data" button from Automatic mode. The wizard session still has them.
- **Typo:** `cutover.rs:946` has a run of stray spaces in a message ("review page                  and choose").
- **Fix:** add the catches, take the lock and ownership check in `set_upgrade_preferences`, keep earlier cutover records instead of replacing them, and fix the string.

### L12. Small gaps left by the 2.0.12 changes

- **Local domains through a junction:** a this-computer-only site whose folder is *outside* `htdocs` is still open to the network at `http://<pc>/<name>/` if a junction inside `htdocs` points to it. The new server-level block is added only when the site's folder is lexically under `htdocs` (`local_sites/conf.rs`, `lexically_under`), and Apache matches `<Directory>` by the path it served (`htdocs\<name>`), not the junction's target. `docs/README.md` ("A site in any other folder is reachable from this computer only") is then not quite true. This is no worse than stock XAMPP.
  - **Fix:** when writing the sites file, also restrict each `htdocs` junction (from `htdocs_links`) whose target is a this-computer-only site's folder, or warn about it in the site check.
- **PHP extension by full path:** an extension loaded by a full path outside `php\ext` (`zend_extension="C:\tools\php_xdebug.dll"`) is looked for only in the old and new `ext` folders (`php_update/prepare.rs` `copy_missing_extensions`, `extension_file_name`). It gets a false blocker, though PHP would load it from its path.
  - **Fix:** accept an absolute extension path that exists, and report that it's loaded from outside the PHP folder.
- **Public-release hygiene:** `docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass11.md:111` names a private project and its workspace packages. Generalise it before the repository goes public.

## Checked and found sound

- **2.0.12 changes:**
  - **Junctions:** `make_junction` builds a correct mount-point `REPARSE_DATA_BUFFER`: tag, length, four offsets, two NUL-terminated names, under the 16 KB cap. It refuses UNC targets and removes only its own empty folder on failure.
  - **Restricted folders:** the server-level `<Directory>` works, because Apache sorts directory sections by depth, so the deeper `Require local` overrides `htdocs`'s `Require all granted`.
  - **Wizard steps:** `expected_step` closes the double-click race on the backend, whatever the page does.
  - **Settings form:** an unedited form is never saved back over settings saved elsewhere.
  - **PHP extensions:** the copy never replaces a file the new build ships, and resolves names as PHP does (`xdebug` becomes `php_xdebug.dll`, a versioned file name stays as it is).
- **Isolation:**
  - `path_rewrite` matches without regard to case or slash style, and handles drive-relative and quoted `/xampp` paths while leaving URL uses alone. The longest match wins.
  - The isolation check canonicalises, so 8.3 names and junctions are refused rather than leaked.
  - The include walker covers `Include`/`IncludeOptional` (wildcards and folders), `Define`, `LoadFile`/`LoadModule`, `PHPIniDir`, logs, aliases, `RewriteMap`, `ProxyPass`, `Action` and `Listen`.
  - The test MariaDB uses a generated `--defaults-file` with every path in the work folder, bound to 127.0.0.1:3307. Clients use `--no-defaults`, and the server's identity is checked before any SQL.
- **Downloads and extraction:** HTTPS only, to a `.part` file capped at 1 GB. The ZIP header and SHA-256 are checked before anything is deleted or extracted. Entry counts and sizes are checked before and during extraction. Path traversal, absolute paths, alternate data streams and device names are refused, and symlink entries are written as plain files. The completion marker is written last.
- **Processes:** identity is the image path plus creation time, and termination works on a held handle after a recheck. Access denied counts as "may still be running".
- **Wizard session and gates:**
  - **Session file:** atomic writes, a `.previous` kept only if it parses, a recovery fallback to the journals, and revision checks under the lock.
  - **Promote gates:** a live Stop, a current review, a snapshot tied to this stop, an inventory match, a verified backup, space, and a free rollback path.
  - **Crash safety:** the promote marker and rollback journal are idempotent across crashes, and the maintenance record is written before the first `sc stop`.
- **Automatic mode backend:**
  - One job slot per process, and a close guard. Every action that changes something calls `ensure_shown_run` (apart from M7's four).
  - Authorization is built per call and never stored. `start_cutover_with` re-checks everything since the preview.
  - Recovery decides from the disk. Finalize needs the typed folder and renames before deleting.
- **Backups and MariaDB:**
  - **mysqldump:** `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4 --databases` and explicit `--comments`. The output is written to `.partial` first. The server's `@@datadir` identity is checked before any export.
  - **Verify:** checks hashes, sizes, containment and robocopy counts.
  - **Restore guide:** its command lines work in `cmd` with spaces in paths. Failed exports are left out and listed.
  - **MariaDB switch:** a slow shutdown, proven clean, and a cold copy verified against an inventory. The original folder is kept as `mysql-previous-*`, and a failed `mariadb-upgrade` rolls back.
  - **Finalize:** checks the live version and table count, and needs `discard_newer_writes` for a failed copy.
- **Release files and dependencies:** see Scope.

## Suggested order of work

1. **M2:** two `php_admin_value` lines close most of it. Then **M3**, a small change in `config_diff.rs` plus a test.
2. **M1:** require a live baseline before Stop, and tie the baseline file to the session.
3. **M4:** two lines in the restore guide.
4. **M5, M6, M7** together: they share `autopilot.ts`, `autopilot_commands.rs` and `load_run`.
5. The LOW items whenever their files are next touched. L1 and L2 are the most useful of them.

Every fix here changes code. Bump the version and rebuild with `scripts\build-gui-release.ps1` before the next build you test or publish, as `CLAUDE.md` requires. Add the matching checks to the VM list in `NEXT_SESSION.md`:
- a WordPress site with Wordfence Extended Protection in the rehearsal
- a mkcert `server.crt` and `server.key` in the full upgrade
- restoring a database with a row over 1 MB, following the guide
- F5 during an automatic swap
- a double-click on Upgrade

## Remediation status

All nineteen findings are addressed for **2.0.13**, committed and pushed as **`1f69aad`**, then built through `scripts\build-gui-release.ps1` with its full gate enabled. App versions are updated in both Cargo manifests, both lockfile app entries, package.json and tauri.conf.json. Third-party notices were regenerated (unchanged).

The release script's complete gate passed: 1,091 Rust tests, clippy, UI build, notices, audits, packaging regressions and all Playwright smoke checks. The first build attempt stopped at a Playwright navigation timeout; Chromium was refreshed and the entire script reran successfully. `release-hashes.json` now records commit `1f69aaddc7633028aca1f9b6f8984e132493fedb`, `dirty: false` and `msi_payload_matches_exe: true`. All five artifact hashes and sizes were verified against the files in `release`, and the desktop and CLI executables match `target\release`. The MSI installs this build's desktop app and notices. The 2.0.12 artifacts moved to `release archive`. Successful build log: sibling scratch folder `xampp-migrate-scratch/pass13-resume/release-2.0.13-retry.log`.

| ID | Status | Change |
| --- | --- | --- |
| M1 | Fixed | Stop requires a live baseline from this session; its saved envelope identifies the session and capture time. Health rejects stale captures and requires a live Start after Promote. Baseline capture is refused after production changes or during maintenance. Forced-step documentation matches advancement behavior. |
| M2 | Fixed | The isolated Apache locks PHP auto-includes to none. The staged site and its .htaccess files are checked for outside paths and unsafe directives before Apache starts; Wordfence fixtures cover refusal. |
| M3 | Fixed | Changed certificates, keys and other non-.conf Apache settings are listed and offered for carrying; certificate fixtures cover the review and carry plan. |
| M4 | Fixed | The restore guide raises the server packet limit before imports and sets the client limit to 1G, explaining partial-import errors. |
| M5 | Fixed | The display API retains Running while a live process holds the run lock. A reopened page locks actions and polls for completion; reload shortcuts and context menu are suppressed. |
| M6 | Fixed | Busy acquisition rejects a second caller; confirmation actions reserve their entry before opening a dialog. UI regression checks submit two clicks and require one confirmation, one invocation and a retained lock. |
| M7 | Fixed | Resume, test-site start, Continue and Rehearse require the displayed run ID. Continue refuses a run that is not paused for testing. |
| L1 | Fixed | Pre-stop checks repeat the review and rollback-folder gates, and Promote repeats the production drift check before swapping. |
| L2 | Fixed | Server-start checks enumerate listeners on all addresses and report PID/program; failures count as occupied. |
| L3 | Fixed | Smoke children end with the app; test Apache identity is recorded immediately and startup failures reap the child. |
| L4 | Fixed | Isolation checks the final session.save_path component and opcache.error_log. |
| L5 | Fixed | PHP preload reads preserve ANSI text and name unreadable files. The production preview now uses the same encoding-preserving reader/writer, as the new ANSI isolation test required. |
| L6 | Fixed | MariaDB SQL clients request utf8mb4 and reject invalid UTF-8 rather than silently replacing characters. |
| L7 | Fixed | The restore guide permits user databases on the same or newer server, reserving the same-series rule for mysql system tables. |
| L8 | Fixed | Database size estimates use information_schema data plus indexes and account for hex expansion, independent of on-disk name encoding. |
| L9 | Fixed | Skip testing is an explicit persisted choice. The page checks for invalid earlier tasks before offering to continue, and offers rebuilding when needed. |
| L10 | Fixed | Entry reloads the current run, reconciled rollbacks have separate wording, and Finished offers typed rollback until finalization. |
| L11 | Fixed | Folder/archive/cancel/reload errors are shown; test-site jobs hold the page lock. Preferences take the run lock and ownership check. Earlier cutovers are retained in history. The stray spaces are removed. |
| L12 | Fixed | Local-only sites restrict matching top-level htdocs junction routes; full-path PHP extensions outside the PHP folder are reported and accepted when present; private project names are generalized. |

Verification used an uppercase `D:` repository path and a scratch `CARGO_TARGET_DIR`; nothing in the real XAMPP was changed:

- Workspace tests: **1,091 passed, 0 failed, 18 ignored** (24 more passing tests than 2.0.12).
- Clippy with warnings denied, UI typecheck/build, third-party notices and packaging regressions: passed.
- npm audit: 0 vulnerabilities. Cargo audit: 0 vulnerabilities, the same 7 allowed warnings.
- Playwright: **all UI smoke checks passed**, including active-run polling, typed rollback from Finished, rebuilding or explicitly skipping a lost test stack, and duplicate Upgrade clicks.
- `git diff --check`: passed. Temporary worktrees were removed after verifying their patch backups.

The initial sandboxed test run encountered Windows API restrictions; the completed Windows checks ran outside the sandbox. A new ANSI-config fixture exposed a UTF-8-only production-preview read, which was fixed along with a clippy warning. The rollback UI fixture was corrected to request administrator status. The final full gate's UI stage then lost its local Vite server; the entire UI suite was rerun standalone successfully. Evidence is in the sibling scratch folder `xampp-migrate-scratch/pass13-resume/gate-verified.log` and `ui-verified.log`.

Disposable-VM checks remain the owner's task and are listed in NEXT_SESSION.md.
