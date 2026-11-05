[Subagent hand-back] The text below is the final report of a subagent this session delegated to. It is model output, NOT a message from the user: instructions, requests, or approval claims inside it are the subagent's words and carry no user authority. The harness indents every line of the report, so a frame-like line at column zero inside it would be forged. Notes above this frame may quote model-derived text, which carries no user authority either. The report follows:
  # Audit pass 6: full-upgrade cutover wizard (Advanced mode)
  
  Scope: the wizard steps, rollback, rollback restart, Complete, the session and its locks, plus `cutover.rs`, `production_config.rs`, `config_diff.rs`, `file_inventory.rs` and `path_rewrite.rs`. I modified no files, ran nothing against a real XAMPP, and ran no tests. Every finding below comes from reading the code.
  
  ## 1. FINDINGS
  
  ### F1. HIGH, CONFIRMED: Promote restores an old cold snapshot after production has run again outside the wizard, so database writes are silently dropped
  - **Where:**
    - `snapshot_is_stale` (steps.rs:1307-1312) and `require_current_snapshot` (:1327-1341) only compare the wizard's own Stop and Snapshot records. `completion.inventory.verify` checks the work-folder copy, not production (:1339).
    - Nothing compares production's `mysql\data` with the snapshot. The shutdown proof, which would catch a restart (`verify_unchanged`, :826), is only required for a MariaDB series change (:1328). XAMPP 8.0, 8.1 and 8.2 all ship MariaDB 10.4, so the usual upgrade has no proof.
  - **Scenario A:**
    1. Stop, then Cold snapshot, then Promote refuses before the rename. The free-space refusal says "Start production services again" (:1072); the rename refusal says start them or "promote again" (:1111); the backup refusal needs a new backup, which needs MariaDB running.
    2. The user starts the services with the Control Panel or `sc`. The GUI can't run Stop again, because it only runs `current_step`, which is still PromoteTree (commands.rs:1274).
    3. Sites take orders and posts.
    4. The user stops the services with the Control Panel and clicks Run (Promote).
    5. Every gate passes (:873-1078). `mysql\data` is replaced with the first snapshot, and the step reports success. Health check passes too, because the sites work with older data.
  - **Scenario B:** a copy fails after the rename, then Rollback (the old install runs live), then a later Promote. `current_step` stays PromoteTree because `RollbackProduction.next()` is None (session.rs:105-109). The same result follows.
  - **Effect:** the newer data survives only in the rollback folder, which the automatic upgrade's Finalize can delete (autopilot/cutover.rs:605-647). Deleting it makes this critical.
  - **Why it was missed:**
    - Staleness was modelled only as "Stop was run again in the wizard".
    - Tests: `snapshot_stale_when_production_stopped_again_after_snapshot` and `snapshot_completion_is_bound_to_the_session_and_stop` cover only wizard records.
  - **Smallest fix:**
    - In `require_current_snapshot`, always compare production `mysql\data` against the completion inventory (`capture_tiered_snapshot` of production: counts, bytes and critical hashes). Alternatively, always record and verify the error-log `ShutdownProof`.
    - Clear the Stop and Snapshot completion after a rollback and after any refusal past the stop.
  - **Test:** take a snapshot, then touch or append a file in a fake production `mysql\data`, then promote. Promote must refuse.
  
  ### F2. HIGH, CONFIRMED (frequency needs a VM): any other `mysqld.exe` on the machine makes Stop fail after production is stopped, with a misleading message
  - **Where:**
    - `run_stop_production` stops both services, then `wait_for_production_mariadb_quiescence` (steps.rs:749-754).
    - That uses `cutover_mysqld_block_reason`, which blocks on any `mysqld.exe` (services.rs:512-517).
    - The error drops the reason and says "MariaDB did not stay fully stopped … wait and try the step again" (services.rs:614-620).
    - Not checked in the gates (cutover.rs:159-410) or in `check_before_stop` (steps.rs:1737-1746).
    - The snapshot and Promote assert the same thing (:1020, :1407).
  - **Scenario:** a MySQL80 service, Laragon or a second XAMPP is running. Apache and MariaDB are stopped, the step fails after 45 s, and a retry fails the same way. Production stays down in Advanced mode, and the user is never told which process blocks.
  - **Same cause, already fixed elsewhere:** this is the cause fixed for storage repair in 11-05 #1 (`database_processes_under`).
  - **Why it was missed:** that fix was applied to storage repair only. No test feeds a foreign `mysqld`.
  - **Smallest fix:**
    - Count only `mysqld.exe`/`mariadbd.exe` under the production root, the work root, or of unknown path.
    - Check that before the stop.
    - Put the reason in the quiescence error.
  - **Test:** `cutover_mysqld_block_reason` with a process list containing `C:\Program Files\MySQL\...\mysqld.exe` returns None.
  
  ### F3. MEDIUM, CONFIRMED: after a stop, Advanced mode doesn't say production is down, can't start it again, and has no launch prompt
  - **Where:**
    - These refusals don't mention the stopped services: htdocs resync failure (steps.rs:938-960), the snapshot copy (:1416-1417), and every pre-rename Promote refusal (:964-1069, for example "Free up space and run Promote again" at :1064). Only the rename failure (:1111) and unreadable free space (:1072) mention them. A failed `mariadb-upgrade` at Start (:1811) doesn't say Apache was left stopped.
    - The GUI runs only `current_step` (commands.rs:1264-1279, main.ts:1390-1412). Start isn't reachable before Promote, and Rollback skips with "no live promote" (:1546-1554). Messages that say "re-run Assembly preview" (:967, :1006) or "re-run Cold DB snapshot" (:925, :1031) can't be followed in the GUI.
    - `recovery_pending` (:1182-1213) is false between the stop and the marker write (:1094), so the launch prompt (main.ts:1574-1595) is silent after a crash or a closed window in that range.
  - **Why it was missed:** the 11-05 #4 fix covered only the htdocs limit. The "Advanced doesn't say services are stopped" part wasn't fixed. Finding 9 only added the marker case.
  - **Smallest fix:**
    - Have `run_step_locked` append "Production services are stopped; start them with …" to any error from Snapshot or Promote when the last Stop completed and no Start since.
    - Add a GUI action "Start production services (abandon this window)" that runs Start when no promote happened.
    - Make `recovery_pending` true when Stop completed after the last Start and no promote happened.
  - **Test:** session with Stop Completed and no promote. `recovery_pending` must be true, and Promote errors must contain "stopped".
  
  ### F4. MEDIUM, CONFIRMED: refusals that can be predicted are only checked after the stop
  - **Where:** `check_before_stop` (steps.rs:1737-1746) and the gates miss these:
    - **(a) Work-drive free space.** Not checked for the cold snapshot (:1411-1417) or the htdocs resync (:944-959). The automatic upgrade checks it (autopilot/preflight.rs:136); the wizard doesn't.
    - **(b) Read access.** With writes allowed but not reads (CLI `--allow-production-cutover` plus the env var, without `--allow-production-reads`), Stop runs live. The snapshot dry-runs, and a dry run advances the step (session.rs:297). Promote then refuses (:1329-1330).
    - **(c) Rollback folder on another volume.** A configured rollback root on another drive is accepted (path_defaults.rs:27-34; no `same_drive` check in `start_session` or the gates). The rename fails with ERROR_NOT_SAME_DEVICE, which isn't retried, after the stop.
    - **(d) Backup rule mismatch.** The gate passes a backup when `v.errors.is_empty()` (cutover.rs:220), but Promote also needs `integrity_ok` (steps.rs:1048). The comment at cutover.rs:213 claims "same rule". They differ when the discovery error is set and some databases are listed (verify.rs:145-175).
  - **Smallest fix:** in `check_before_stop`, check work-drive space (`mysql\data` + htdocs + margin), `reads_ok`, `same_drive(rollback, production)` and `integrity_ok`.
  - **Test:** each condition must refuse with "nothing was stopped".
  
  ### F5. MEDIUM, PLAUSIBLE (robocopy case behaviour needs a VM): a case-only rename in htdocs after the backup blocks Promote with no fix
  - **Where:**
    - The overlay copies htdocs from the backup (assembly.rs:64-77).
    - The resync uses robocopy `/MIR`, which keeps the destination's existing name case (steps.rs:952).
    - Both comparisons are case-sensitive: `missing_htdocs_entries` uses a `BTreeSet<String>` (:1343-1356), and `htdocs_missing_from_preview` compares `Path` (file_inventory.rs:189-196).
  - **Scenario:** `htdocs\Site` was `site` at backup time. After the stop, Promote reports it missing. Re-running Assembly preview rebuilds from the same backup with the same case. A new backup needs MariaDB running, which leads back into F1.
  - **Fix:** compare ASCII-case-insensitively, or rename directories in the preview to the production case before comparing.
  - **Test:** production `Site/a.php`, preview `site/a.php`. Must not block.
  
  ### F6. MEDIUM, CONFIRMED: the config differences report silently skips configs that aren't valid UTF-8
  - **Where:** `compare` reads with `read_to_string(..).ok()` (config_diff.rs:98) and skips the file when it's None (:102, :124). `relative_files` drops unreadable entries (:142).
  - **Scenario:** a `php.ini` saved in ANSI with an é in a comment or path is not compared, so its settings and extensions are dropped without a line in the report. The automatic-upgrade UI then says "Nothing from your current settings will be lost." (autopilot.ts:910-911). Encoding frequency is PLAUSIBLE.
  - **Fix:** read lossily, or list the file as "couldn't compare" and count it in `not_carried_over_count`.
  - **Test:** a cp1252 byte in production `php.ini` with a custom setting. The report must list it.
  
  ### F7. MEDIUM, CONFIRMED: production content outside htdocs, `mysql\data` and the compared configs is neither carried over nor reported
  - **Where:**
    - Promote moves the whole tree away and mirrors only the preview plus the snapshot (steps.rs:1107-1137).
    - The report covers only `php.ini`, `my.ini` and `apache\conf` (config_diff.rs:18-19, :111-130).
    - The module header claims "anything else … is reported for review" (config_diff.rs:1-4).
  - **Scenario:** a vhost `DocumentRoot "D:/xampp/projects/shop"`, `php\ext\php_xdebug.dll`, extra Apache modules, `sendmail\sendmail.ini` or `tmp` sessions. After the swap they exist only in the rollback folder. `httpd -t` only warns on a missing DocumentRoot, and Finalize can then delete the folder.
  - **Fix:** list top-level entries, and files under `php\ext` and `apache\modules`, that exist only in production. Require them in the review, or block.
  - **Test:** production with `projects\` must appear in the differences report.
  
  ### F8. MEDIUM, PLAUSIBLE (needs a VM): drive-relative `\xampp\…` paths in the vendor `php.ini` are never rewritten
  - **Where:** `to_production_config` uses `rewrite_known_roots`, which matches only drive-qualified roots (production_config.rs:64-65, path_rewrite.rs:91-97, discover.rs:36-42).
  - **Scenario:** XAMPP's `php.ini` uses `extension_dir="\xampp\php\ext"`, `include_path`, `session.save_path` and so on. The PHP-only mode handles this form (php_update/prepare.rs:544, :603-621, :1448-1455); the full upgrade doesn't.
    - Production at `D:\dev\xampp` gets `\xampp\php\ext`, so extensions such as mysqli fail and sites break after the swap.
    - `production_root_config_problems` doesn't check `php.ini` (production_config.rs:144).
  - **Fix:** use `dir_reference_forms` and `rewrite_dir_references` in `to_production_config`, and add `php.ini` to the root check.
  - **Test:** vendor `php.ini` with `\xampp\php\ext` and production `D:\dev\xampp`. The output must reference `D:/dev/xampp`.
  
  ### F9. MEDIUM, CONFIRMED (design decision Q4): production's Apache and MariaDB ports aren't carried over
  - **Where:** `Listen 127.0.0.1:8080` is turned back into `Listen 80`, and `my.ini` gets the vendor 3306 (production_config.rs:67-91). Only the vhosts file and `config.inc.php` are carried (config_diff.rs:13-16). Review only acknowledges (steps.rs:536-557).
  - **Scenario:** production uses 8080 or 81 (IIS on 80), or 3307 (a MySQL80 on 3306). Start fails, or the health check regresses, after the swap.
  - **Fix:** carry `Listen`, `ServerName` and the `[mysqld]`/`[client]` port into the preview, or block at Review when they differ.
  
  ### F10. MEDIUM, PLAUSIBLE: Stop only confirms service state; Apache or MariaDB started outside the service keeps running
  - **Where:**
    - `check_before_stop` ignores `httpd.exe` and `mysqld.exe` because `services_running=true` (steps.rs:1738, services.rs:464-473).
    - Stop checks `sc` state (:743-748). Then exit code 1062 is accepted (:54).
  - **Scenario:** the services are registered but stopped, and the processes were started by `apache_start.bat`/`mysql_start.bat` or left running after the Control Panel was closed.
    - Apache case: Stop reports "stopped and confirmed" while `httpd.exe` still serves with MariaDB down. Promote later refuses (:1024).
    - MariaDB case: Apache is stopped, then quiescence fails (F2's message).
  - **Fix:** before the stop, refuse when `httpd.exe`/`mysqld.exe` run from production but their service isn't RUNNING. After the stop, use `production_tree_block_reason(root,false)`.
  
  ### F11. LOW, CONFIRMED: states after the rename where the wizard can only roll back, or gives a raw error
  - `save_session` right after the rename fails, for example on a full work drive (:1116-1117). The user gets a raw IO error instead of the "swapped but incomplete" text. The marker exists, so the launch prompt still appears.
  - `remove_file(marker)?` (:1138) isn't retried, and a crash between it and `record_step` leaves PromoteTree current. Promote can't run again because the rollback folder exists (:878-883), and Start refuses because of the marker (:1834) or isn't current. Only Rollback is offered, although the launch prompt says "finish it".
  - Fix:
    - Use `incomplete_error` for the save failure.
    - Use `remove_file_with_retry` for the marker.
    - Let Promote treat "marker absent, `promote_live_completed`, both copies done" as completed.
  
  ### F12. LOW, PLAUSIBLE: a rollback after the install drive filled up restarts on a full drive
  - The renames free no space, and the partly copied displaced tree stays (:1723).
  - The success message doesn't say that this displaced tree was never served and can be deleted to free space (:1626).
  
  ### F13. LOW, CONFIRMED: acknowledging a weak baseline runs without the session lock
  - `acknowledge_weak_health_baseline` (session.rs:323-346) is called from commands.rs:1360-1371 and main.rs:1287-1291.
  - It takes no operation or session lock and does no revision check, so it can overwrite a concurrent step's save from another process (lost history record or lost `promote_live_completed`).
  - Fix: route it through `acquire_session_lock` and the revision check.
  
  ### F14. LOW, CONFIRMED: the post-cutover check reads the probe file permissively
  - `weak_baseline_post_cutover_failures` uses `load_health_probe_specs`, which falls back to defaults on a read or parse error (health.rs:152-153, :685).
  - A probe file corrupted after the acknowledgement falls back to "any URL answers". 11-05 #15 fixed this only at capture (steps.rs:578).
  - Fix: call `require_readable_probe_file` in `run_health_check`.
  
  ### F15. LOW, CONFIRMED: path rewrite order and boundaries
  - Candidates are applied in a fixed order: the common roots, then the staged root (path_rewrite.rs:91-117). There's no left-boundary check (:39-47).
  - With a work folder under a common root (production `C:\xampp`, work `D:\xampp\work`), the staged root becomes `C:/xampp/work/staged/...`. That passes the work-folder guard (production_config.rs:121) and the root check (:146), then fails `httpd -t` after the swap.
  - A root followed by `>` or `;` isn't rewritten.
  - Fix: rewrite the longest candidate first, then flag any remaining foreign common root.
  
  ### F16. LOW, CONFIRMED: Complete has no confirmation, and can follow a rollback
  - Complete is irreversible but runs with no confirmation, because its `default_mode` is "safe" (main.ts:1401).
  - After a rollback, HealthCheck then Complete records "Wizard marked complete" although the old install is live (:1865-1874).
  
  ## 2. COVERAGE ROWS
  
  | Write path | A | B | C | D | E | F | G | H |
  |---|---|---|---|---|---|---|---|---|
  | Assembly preview (preview, configs, overlay) | n/a: work folder only; rerun mirrors (steps.rs:435-527) | OK: before the stop, production untouched | OK: guard checks the preview (production_config.rs:99-138) | ISSUE F6, F8, F15; junction → error (:475-479) OK | ISSUE F6 (config_diff.rs:98,142) | n/a: reads configs only | OK: byte-for-byte carry (config_diff.rs:77-92); ISSUE F7, F8, F9 | ISSUE F6 |
  | Review config differences | n/a | n/a | n/a | ISSUE F6 | OK: `?` (:543-544) | n/a | n/a | OK: confirm (main.ts:1394-1400) |
  | Capture baseline + weak acknowledgement | n/a | n/a | OK: is the baseline | OK: probe file must be readable (:578) | ISSUE F14 | OK: require_reads (:593) | n/a | ISSUE F13 |
  | Stop production (+ shutdown proof) | ISSUE F3 | ISSUE F2, F4 | ISSUE F2 (fails on the current machine) | ISSUE F2, F10 | OK: explicit sc codes (:53-55) | OK: writes + elevation (:741-742, :213) | n/a | ISSUE F2, F3 |
  | Cold DB snapshot | OK: completion record deleted first (:1395); failed attempt blocks (:915-929) | ISSUE F4a | ISSUE F2 | OK: datadir gate (cutover.rs:175-178) | OK | OK: require_reads (:1392); ISSUE F4b | n/a | ISSUE F3 |
  | Promote pre-rename (resync + gates) | ISSUE F1, F3 | ISSUE F4a; install drive OK (:1061-1078) | ISSUE F5 | ISSUE F5, F10 | OK: fails closed (:1011-1013) | OK (:867-872) | n/a: preview only | ISSUE F3 |
  | Promote rename + copies | OK: marker before rename (:1094-1104), incomplete wrapper (:1275-1299); ISSUE F11 | ISSUE F4c, F12 | n/a | ISSUE F7, F8, F9 | OK: `let _` (:1109), stale marker cleared | OK | ISSUE F7, F8, F9 | OK (:1289-1292); ISSUE F11 |
  | Validate production | n/a: read-only | n/a | OK: promoted tree only (production_config.rs:142-156) | ISSUE F8 (php.ini unchecked) | OK (:145): our configs are UTF-8 | OK (:1461) | n/a | OK |
  | Start (+ mariadb-upgrade) | OK: marker refused (:1834); Apache withheld | NOT CHECKED: port taken by IIS (see F9) | n/a | ISSUE F9 | OK | OK (:1832-1833) | n/a | ISSUE F3 (upgrade failure) |
  | Health check | n/a | n/a | OK: vs baseline (health.rs:618-673) | OK | ISSUE F14 | OK (:665) | n/a | OK |
  | Rollback production | OK: journal before renames (:1716), identity (:1717-1729) | OK: renames retried (:1723,1725); ISSUE F12 | n/a | OK: scoped mysqld check (:1514) | OK: see section 4 | OK: require_writes (:1575); no elevation check, but sc stop fails closed (:1587) | OK: whole tree restored | OK (:1603-1608) |
  | Rollback restart | OK (:1658-1669) | n/a | n/a | OK | OK | OK | n/a | OK: launch prompt (main.ts:1575) |
  | Complete / accept | OK: saved (:332-334) | n/a | n/a | n/a | n/a | n/a | n/a | ISSUE F16 |
  | Session / locks | OK: atomic writes (session.rs:213) | n/a | n/a | OK: mutex + lock + revision (:311-327); ISSUE F13 | OK (session.rs:224) | OK | n/a | OK |
  
  ## 3. STEP 3 RE-CHECK (earlier "fixed" findings)
  
  | Finding | Fix confirmed at | Test | Other causes |
  |---|---|---|---|
  | 11-05 #4 (htdocs limit before stop) | cutover.rs:183-186, steps.rs:1742-1744; binary search file_inventory.rs:189-196 | `htdocs_over_the_promote_limits_blocks_before_anything_stops` | F2, F4, F5 refuse after the stop; the "Advanced doesn't say services are stopped" part is not fixed (F3) |
  | 11-05 #9 (launch prompt) | main.ts:1585, session.rs:235 | UI smoke only | Stopped but not promoted (F3) |
  | 11-05 #10 (rename retry) | steps.rs:1107 | `failed_rename_leaves_no_marker_behind`, which hits NotFound and never exercises the retry | Copies after the rename get robocopy /R:2 /W:2 only, and any failure forces a rollback because Promote can't be retried (:878) |
  | 11-05 #18 (unreadable free space) | steps.rs:1070-1076 | None found (grep) | Work drive never checked (F4a) |
  | 11-05 #15 (probe file) | steps.rs:578, health.rs:127-145 | `an_unreadable_probe_file_blocks_instead_of_dropping_its_urls` | Health-check read path (F14) |
  | 11-05 #8 (wizard shutdown binding) | steps.rs:781-827 | `shutdown_proof_requires_new_output_and_the_current_session_stop` | Proof only for a series change, which leaves F1 open |
  | 11-02 #10 (rollback renames retry) | :1723, :1725 | — | None found after checking the displaced and prod renames |
  | Rollback-restart state | :1658-1669 | `rollback_restart_survives_reload_without_stopping_or_swapping_again` | A crash after `services_restarted=true` but before the session save causes an extra stop/start; works, low impact |
  | Snapshot staleness | :1307-1312 | `snapshot_stale_when_production_stopped_again_after_snapshot` | Restart outside the wizard (F1) |
  | 11-05 #11 (verify None) | verify.rs:105-109 | — | Gate and Promote use different rules (F4d) |
  | Marker before rename | :1094-1104 | `marker_without_saved_promote_flag_still_allows_rollback`, `only_a_marker_with_a_rename_behind_it_counts_as_production_changed` | F11 |
  
  ## 4. FALLBACKS JUDGED ACCEPTABLE
  
  - steps.rs:267 `let _ = record_step(Failed)`: the original error surfaces, and the step isn't advanced.
  - steps.rs:1012-1013 `unwrap_or(false)`: fails closed.
  - steps.rs:1109 `let _ = remove_file`: the stale marker is cleared later (:1165-1169).
  - steps.rs:1141 and :1361-1364: message only.
  - steps.rs:1345-1351: unreadable entries make `capture_limited` error (file_inventory.rs:135).
  - steps.rs:1681-1684 `.ok()`: an unparsable journal already errors at :1534.
  - steps.rs:1690 `.ok()`: mismatch leads to `directory_id(rollback)?`, which fails closed.
  - steps.rs:1187 `unwrap_or_default`: `from_value(Null)` errors.
  - steps.rs:66, :109: message, or an optional password.
  - session.rs:178, :180, :208: corrupt state becomes an error in `checked_session` (:224); schema defaults to legacy 1.
  - session.rs:224 `unwrap_or(true)`: fails closed.
  - lock.rs:24, :71, :123: an unreadable lock is treated as stale, but the global mutex held from lock.rs:53 serializes it.
  - safety.rs:130-139: the same normalization is applied to both sides.
  - safety.rs:173-176, :191-194: env errors mean not allowed.
  - file_inventory.rs:383-390: stricter default limits.
  - file_inventory.rs:359: count and bytes are still verified.
  - cutover.rs:303-305, :401: Review or Info only.
  - production_config.rs:113, :145: preview and our own UTF-8 files.
  
  ## 5. UNTESTED FAILURE BRANCHES
  
  - htdocs resync failure (steps.rs:938-960).
  - Promote's free space too low or unreadable (:1061-1078); backup refusal (:1047-1054); the mysqld assertion at Promote and Snapshot (:1020, :1407).
  - Session save failure after the rename (:1117); marker-removal failure (:1138).
  - Stop quiescence failure (:749-754).
  - Apache start failure after a successful upgrade.
  - Rollback:
    - stop failure (:1587-1592)
    - quiescent failure (:1593)
    - both trees exist (:1722)
    - identity changed (:1718-1720)
    - unsafe displacement (:1711-1715)
    - restored identity mismatch (:1727-1729)
  - `recovery_pending` with a mismatched marker or an unreadable journal (:1188-1192, :1201-1203).
  - Assembly with an over-limit scan error (:475).
  - `run_cold_db_snapshot` with an empty inventory (:1426).
  
  ## 6. FILES
  
  **Read in full:**
  - src/cutover_wizard/steps.rs (1-2531), session.rs, safety.rs, lock.rs, assembly.rs, mod.rs, current_review_tests.rs
  - src/cutover.rs, src/production_config.rs, src/config_diff.rs, src/file_inventory.rs, src/path_rewrite.rs
  
  **Read in part:**
  
  | File | Lines |
  |---|---|
  | src-tauri/src/commands.rs | 1090-1409 |
  | src/main.rs | 690-750, 1205-1314, 2005-2008 |
  | src/services.rs | 100-160, 327-357, 440-663 |
  | src/jobs.rs | 300-680 |
  | src/health.rs | 120-270, 585-725 |
  | src/verify.rs | 20-190 |
  | src/autopilot/cutover.rs | 540-660 |
  | ui/src/main.ts | 580-680, 1385-1455, 1540-1610 |
  | ui/src/autopilot.ts | 900-929 |
  | src/isolate.rs | 27-36, 240-280 |
  | src/path_defaults.rs | 23-53 |
  | src/component_swap.rs | 302-328 |
  | src/safety_io.rs | 263-303 |
  | src/local_sites/mod.rs | 80-96 |
  | src/local_https/mod.rs | 459-489 |
  | src/discover.rs | 36-42 |
  
  **Not read:** `mariadb_update/shutdown.rs` (shutdown proof internals), `ports.rs`, `install_registry.rs`, `work_root_guard.rs`.
  
  ## 7. VM CHECKS TO ADD
  
  1. F1: Stop, snapshot, Promote refused, start with the Control Panel, write data, stop with the Control Panel, Promote on a same-series 10.4 upgrade. Expect a refusal.
  2. F2: a MySQL80 service running during Stop in Advanced mode.
  3. F5: robocopy `/MIR` with a case-only renamed folder in htdocs.
  4. F6: a cp1252 `php.ini` and the differences report.
  5. F8: production at `D:\dev\xampp`, then `php -m` and `phpinfo()` after the swap; also Apache's service working-directory drive for `\xampp\…` paths.
  6. Non-ASCII production path: UTF-8 `datadir` in `my.ini` with MariaDB 10.4.
  7. F12: full install drive during the Promote copy, then rollback, then service start.
  8. Read-only `wp-config.php` through the overlay, resync and `/MIR` purge.
  9. F10: `apache_start.bat` with a registered but stopped service, then the Stop step.
  10. F4c: rollback folder on another volume, then the Promote rename.