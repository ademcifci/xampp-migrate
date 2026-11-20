# Production-readiness audit, 2026-11-05 (fourth and fifth passes)

Branch `fix/independent-review-seven-issues` at `3d67bfc`, plus uncommitted changes. The fourth pass audited the tree with the third pass's uncommitted fixes and changed nothing. The fifth pass (same day) fixed every fourth-pass finding, then read the write paths the fourth pass hadn't reached. That turned up four more issues, all fixed too. No real XAMPP install, service or database was touched: every test uses temp folders and fakes. `docs/archive/REVIEW-2026-11-05.md` has uncommitted edits from the earlier passes, so this audit is a separate file.

## Verdict

**Code-complete for the VM pass, but not production ready until that pass is done.** Every finding below is fixed and has a regression test, and the gates pass. Some fixes depend on how real Windows, MariaDB and Apache behave, and only the VM checks at the end can confirm them: the untranslated InnoDB shutdown line, the log-error baseline, service-state detection after a SQL shutdown, and the new launch prompts against real state files. Files still not read in full are listed below. None of them is on a path that stops a service or changes an install without going through code read in this audit.

## Gate results (after the fixes)

| Command | Result |
|---|---|
| `cargo test --workspace` | Pass: 633 passed, 0 failed, 11 ignored (the vendor and network qualification tests). Before the fixes: 614. |
| `cargo clippy --workspace --all-targets -- -D warnings` | Clean |
| `npm run build` | Pass |
| `npm run test:ui` | Pass: 672 `ok` checks, "All UI smoke checks passed". Two scenarios were updated: the new launch prompts now open the storage-repair and Local HTTPS screens by themselves. |

## What the fifth pass changed

| # | Finding | Fix | Regression test |
|---|---|---|---|
| 1 | Storage repair left MariaDB down when another MySQL/MariaDB ran anywhere on the machine, and said it "did not stop" | `stopped()` counts only `mysqld.exe`/`mariadbd.exe` under this install, plus any whose path can't be read (`services::database_processes_under`). After a stop error, the service state decides: STOPPED means it's started again, and unknown means the message says MariaDB was asked to shut down and how to check it. | `a_shutdown_that_took_effect_but_cant_be_confirmed_starts_mariadb_again`, `an_unconfirmed_shutdown_says_so_instead_of_claiming_nothing_stopped`, `only_database_processes_of_this_install_or_of_unknown_path_count` |
| 2 | A repair failing at or after `Repairing` had no way back | New `storage_repair::recover_stopped`. It puts back every file that differs from the verified backup, starts MariaDB, checks it and closes the record as `Abandoned`. It doesn't need the phpMyAdmin preparation. It's in the app ("Put the database back and start MariaDB", `phpmyadmin_recover_storage`) and the CLI (`phpmyadmin storage-recover`). The repair tool's error messages point to it. `Abandoned` counts as closed everywhere. | `a_failed_repair_can_be_recovered_by_putting_the_backup_back_and_starting`, `recovery_of_a_database_started_by_hand_only_closes_the_record`, smoke "pending repair offers putting the database back" |
| 3 | Tablespace repair had no journal; `put_back` ignored errors and always said "everything was put back" | `mariadb-tablespace-repair.json` is saved before the stop and updated at each step (`Copied`, `FilesOut`, `Restarted`, `Complete`). It's a `Component`, so other updates and other work folders wait while it's open. `tablespaces::recover` puts the files back if MariaDB never ran without them, otherwise just makes sure it runs. It's in the app (MariaDB screen and launch prompt) and the CLI (`mariadb recover-tablespaces`). `put_back` returns its failures, and every message says whether MariaDB runs. | `a_failed_start_puts_the_files_back_and_says_whether_mariadb_runs`, `a_crash_before_the_restart_is_recovered_by_putting_the_files_back`, `after_the_restart_recovery_only_makes_sure_mariadb_runs` |
| 4 | htdocs over the Promote limits only blocked after the stop, and the check was quadratic | New `cutover::htdocs_limit_blocker`, checked in the gates, the automatic upgrade's pre-flight and `check_before_stop`. `htdocs_missing_from_preview` uses binary search on the sorted lists. | `htdocs_over_the_promote_limits_blocks_before_anything_stops` |
| 5 | MariaDB switch checked free space before the backup that uses it | `require_copy_space` runs before and again after the backup. Unreadable free space refuses. | `free_space_is_needed_and_must_be_readable` |
| 6 | A switch failing before the stop was "rolled back" by stopping and restarting MariaDB | At `Started`, rollback only removes the incoming copy. It starts MariaDB only if it's down, which covers a crash between the stop and its journal write. | `a_switch_that_failed_before_the_stop_never_stops_mariadb_to_roll_back`, `a_crash_between_the_stop_and_its_journal_write_starts_mariadb_again` |
| 7 | Log-error gates had no baseline | The rehearsal records the `[ERROR]` lines the current server writes during the baseline check (`baseline_log_errors`, normalized for time, numbers and data path). The rehearsal and the switch ignore those. `names_any_table` also matches `\schema\table'` (MyISAM "marked as crashed"). | `errors_the_current_server_also_logs_or_about_damaged_tables_are_not_new` |
| 8 | Shutdown proof needed English "Shutdown complete" | Also accepts InnoDB's untranslated `InnoDB: Shutdown completed`. | Extended `only_new_clean_shutdown_output_is_accepted_and_proof_detects_restart` |
| 9 | Launch prompt missed interrupted storage repair, wizard promote, tablespace repair and Local HTTPS/domains changes | All four are now offered on launch. The wizard case uses the session's `recovery_pending`. | Smoke: "an interrupted repair is offered on launch", "https: the interrupted change is offered on launch" |
| 10 | Promote rename not retried | `rename_with_retry`. On failure the message says production is unchanged but its services are stopped. | Existing `failed_rename_leaves_no_marker_behind` |
| 11 | `verify.rs` read a missing failed-file count as 0 | A missing count is an error, and `file_copy_ok` needs `Some(0)`. | Extended `verify_fails_when_robocopy_reported_failed_files` |
| 12 | Standalone backup silently left out deep junctions | The file backup refuses links, using the same scan as the full upgrade (`cutover::backup_link_blocker`). | Covered by `junctions_anywhere_the_upgrade_copies_are_reported` (same scan) |
| 13 | MariaDB/PHP switch libraries trusted a bare "allowed" flag | `typed_root` on both `SwitchOptions`, both `rollback`s, tablespace repair and recovery, checked in `db_control` and `apache_control_confirmed` for real installs. Local HTTPS and domains keep the unconfirmed `apache_control`, and their typed folder is checked by both callers (see the coverage map). | `a_real_install_needs_its_folder_typed_in_the_library_too`, `the_php_switch_checks_the_typed_folder_itself_for_a_real_install` |
| 14 | Unquoted service path with spaces skipped the test-instance check | Lenient parse (up to the first `.exe`) for "does a service run from this folder". Choosing which service to stop stays strict. | `an_unquoted_service_path_with_spaces_still_counts_as_running_from_the_folder` |
| 15 | Sites with an unreadable login dropped silently; commented-out `define`s read; corrupt `health-probes.json` dropped silently | `site_logins` reports unreadable sites as baseline warnings. `wp_define` matches on a copy with comments blanked (same offsets). Capture health baseline refuses an unreadable probe file. | `a_site_whose_login_cannot_be_read_is_reported_not_left_out`, `a_commented_out_define_is_not_read_instead_of_the_live_one`, `an_unreadable_probe_file_blocks_instead_of_dropping_its_urls` |
| 16 | Status errors swallowed | The MariaDB screen shows a status error. `DbControl::running_state` returns errors, and the switch's start check and rollback's dump decision use it. | Covered by the existing rollback and dump tests |

### Found and fixed in the fifth pass

| # | Severity | Finding | Fix |
|---|---|---|---|
| 17 | Low | `autopilot_start_prepare` saved new folders as the app settings before checking for a running job ([autopilot_commands.rs](../../src-tauri/src/autopilot_commands.rs)). The start was then refused, but the settings had already changed under the running job. | `require_no_background_job` first. |
| 18 | Medium | Promote skipped its free-space check when free space couldn't be read ([steps.rs](../../src/cutover_wizard/steps.rs) `run_promote_tree`). Running out after the rename leaves a half-copied production. This is the same fallback as finding 5, on another path. | Unreadable free space refuses before the rename. |
| 19 | Medium | Storage repair's new free-space check treated unreadable free space as enough, and its backup runs with MariaDB stopped. This is the same fallback, a third path. | Unreadable refuses; the test was updated (it asserted the opposite). |
| 20 | Low | `list_services_via_sc` took CIM's result even when CIM hid some services' command lines (standard user), so ownership checks could miss them. | Falls back to the service manager when any `PathName` is empty. |

### The rest of the audit (fifth pass)

The fifth pass read these, with the result:

- **Local HTTPS: apply, trust, remove** ([local_https/mod.rs:560-930](../../src/local_https/mod.rs#L560-L930)). OK.
  - Config edits run inside `local_config::Transaction`. It snapshots before writing its intent ([local_config.rs:85-114](../../src/local_config.rs#L85-L114)), and on failure it restores, tests the config and restarts Apache ([:123-130](../../src/local_config.rs#L123-L130)).
  - An interrupted change is restored under locks before any new change ([:146-191](../../src/local_config.rs#L146-L191)).
  - Trust removal keeps a pending record until the store confirms it ([local_https/mod.rs:813-822](../../src/local_https/mod.rs#L813-L822)).
- **Local domains: add, remove** ([local_sites/mod.rs:400-700](../../src/local_sites/mod.rs#L400-L700)). OK.
  - `check()` refuses unreadable state before `add` writes anything ([:260-261](../../src/local_sites/mod.rs#L260-L261)), so the permissive `sites_for` can't drop existing domains.
  - Hosts and Apache files are read before anything is written ([:562-566](../../src/local_sites/mod.rs#L562-L566)).
- **phpMyAdmin switch, rollback, recover** ([phpmyadmin_update/switch.rs:205-505](../../src/phpmyadmin_update/switch.rs#L205-L505)). OK.
  - No service is stopped. The journal is saved before the copy ([:294](../../src/phpmyadmin_update/switch.rs#L294)) and before each rename ([:310-314](../../src/phpmyadmin_update/switch.rs#L310-L314)).
  - HTTP health is compared with a baseline ([:321](../../src/phpmyadmin_update/switch.rs#L321)), and restore checks the hash inventory ([:400-428](../../src/phpmyadmin_update/switch.rs#L400-L428)).
- **Create missing tables** ([schema.rs:10-80](../../src/phpmyadmin_update/schema.rs#L10-L80)). OK.
  - Only `CREATE … IF NOT EXISTS` from the pinned release.
  - Refuses when access can't be proven ([:44-46](../../src/phpmyadmin_update/schema.rs#L44-L46)).
- **Command layer authorization.** `https_commands.rs`, `sites_commands.rs`, `recovery_copy_commands.rs` and `autopilot_commands.rs` were read in full.
  - Every write goes through `component_allow_production_writes` (typed folder plus settings/elevated confirmation) or `resolve_production_authorization`.
  - The CLI equivalents check `confirmed_root` and `production_writes_allowed(approve)` ([main.rs:2101-2258](../../src/main.rs#L2101-L2258)).
  - Recovery copy writes only inside the work folder.
  - Finding 17 was found here.
- **Install registry** ([install_registry.rs:145-180](../../src/install_registry.rs#L145-L180)). OK. It picks up the new tablespace journal through `Component::all()`, and unreadable state blocks.
- **PHP preload edit of `httpd-xampp.conf`** ([preload.rs:47-136](../../src/php_update/preload.rs#L47-L136)). OK. Existing lines are kept byte for byte, changes stay inside the marker block, line endings follow the file, paths are quoted, and non-UTF-8 refuses before anything changes.
- **Automatic-upgrade prepare and pre-flight** ([autopilot/prepare.rs:216-252](../../src/autopilot/prepare.rs#L216-L252), [preflight.rs:62-150](../../src/autopilot/preflight.rs#L62-L150), [:482-528](../../src/autopilot/preflight.rs#L482-L528)). OK. They refuse while a full upgrade or storage repair is open. Unreadable free space is only a warning here, which is acceptable because Promote now refuses it (finding 18).
- **Service listing** ([discover.rs:171-223](../../src/discover.rs#L171-L223)). Finding 20 was found here.

### Coverage map after the fifth pass

Key: OK (code read, with a reference), FIXED n (finding n is fixed), NC = NOT CHECKED (with the reason).

The columns are the Step 2 questions:

- **A** failure after the point of no return
- **B** resources that can run out or be refused
- **C** gates without a baseline
- **D** real, messy installs
- **E** fallbacks
- **F** authorization
- **G** what's written into the install
- **H** messages and the UI

The fourth-pass map further down has the detailed references for rows that didn't change.

| Write path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| PHP switch | OK | OK (before stop) | OK | OK (preload.rs:47-136) | OK | FIXED 13 | OK (preload.rs:120-136) | OK |
| PHP rollback, finalize | OK | OK | n/a | OK | OK | FIXED 13 | OK | OK |
| MariaDB prepare/rehearsal | OK | NC: rehearsal disk space and port (prepare.rs 1-380 not read; staging only) | FIXED 7, 15 | FIXED 15 | OK | n/a | n/a | OK |
| MariaDB switch | FIXED 6 | FIXED 5 | FIXED 7, 8 | FIXED 8 | FIXED 16 | FIXED 13 | OK | OK |
| MariaDB rollback, finalize | OK | OK | n/a | OK | FIXED 16 | FIXED 13 | OK | OK |
| phpMyAdmin switch/rollback/finalize | OK (switch.rs:294-339) | OK (failure before the rename restores) | OK (switch.rs:321) | NC: config.rs carry-over not read | OK (`let _ = journal.save` after the outcome, :349) | OK (:208, :470) | NC: config.rs not read | OK (:358-366) |
| Storage repair | FIXED 1, 2 | FIXED 19 | n/a | FIXED 1 | FIXED 1, 19 | OK | NC: storage_repair.php grant SQL read only for health/shutdown | FIXED 2, 9 |
| Create missing tables | n/a (no stop) | n/a | OK (schema.rs:44-46) | OK | OK | OK (:18) | OK (IF NOT EXISTS only) | OK |
| Tablespace repair | FIXED 3 | OK (tablespaces.rs:325-331) | OK | NC: partitions are left for manual repair by design | FIXED 3 | FIXED 13 | n/a | FIXED 3, 9 |
| Local HTTPS apply/remove/trust | OK (local_config.rs:123-130) | OK (no copy) | OK | OK | OK (`load_state` only after checked loads, mod.rs:599, :869) | OK (command and CLI layer; library takes the flag) | OK (apache_conf point_at/restore keep line endings) | OK (failed_change) |
| Local domains add/remove | OK | OK | n/a | OK (conf.rs:36-44) | OK (local_sites/mod.rs:260-261) | OK, as for HTTPS | OK | OK |
| Hosts edit | OK | OK | n/a | OK | OK | OK | OK | OK |
| Full-upgrade prepare | n/a (staging) | OK (preflight.rs:482-528) | n/a | FIXED 4 | OK (unreadable free space warns here; Promote refuses, FIXED 18) | OK | n/a | OK |
| Cutover (automatic) | OK | FIXED 4, 18 | OK | FIXED 4 | OK | OK | OK: configs are written to the preview only (production_config.rs:27-60), carried over byte for byte (config_diff.rs:77-92) and checked before Promote (production_config.rs:99-140, steps.rs:932) | OK |
| Wizard steps | FIXED 10 | FIXED 4, 18 | FIXED 15 (probe file) | FIXED 8 | OK | OK | OK, as for the automatic cutover | FIXED 9, 10 |
| Full rollback, finalize | OK | OK | n/a | OK | OK | OK (autopilot_commands.rs finalize) | n/a | OK |
| Recovery on launch | FIXED 9 | n/a | n/a | n/a | OK | n/a | n/a | FIXED 9 |
| Recovery copy | n/a (work folder only) | OK (recovery_copy.rs:300-309, before anything starts) | n/a | OK (refuses a running or overlapping source, :263-294) | OK | OK (never touches production) | n/a | OK |
| Backup | n/a (work folder only) | NC: dump size not estimated, but a failure leaves nothing changed | n/a | FIXED 12 | FIXED 11 | n/a | n/a | OK |

### Files still not read in full

These were read in part:

| File | Part read |
|---|---|
| `local_https/mod.rs` | 560-930 |
| `local_sites/mod.rs` | 252-266, 400-700 |
| `local_config.rs` | 1-215 |
| `phpmyadmin_update/switch.rs` | 130-505 |
| `schema.rs` | 1-80 |
| `install_registry.rs` | 145-180, 310-330 |
| `preload.rs` | 47-136 |
| `autopilot/prepare.rs` | 216-252 |
| `autopilot/preflight.rs` | 62-150, 482-528 |
| `discover.rs` | 171-232 |
| `recovery_copy.rs` | 150-330 |

These are now read in full: `src-tauri/src/https_commands.rs`, `sites_commands.rs`, `recovery_copy_commands.rs` and `autopilot_commands.rs`.

Not read, and why:

- **Staging only, never touches production or a service:** `apache_smoke.rs`, `audit.rs`, `config_pack.rs`, `isolate.rs`, `prepare.rs`, `rehearse.rs`, `stage.rs`, `test_db.rs`, `wordpress_rollout.rs`, `php_update/prepare.rs`, `mariadb_update/prepare.rs` 1-380, `phpmyadmin_update/{prepare,artifact,validate,web_check,login,inventory,release}.rs`.
- **Reads only:** `discover.rs` apart from the service listing, `release*.rs`, `support.rs`, `component_version.rs`, `diagnostics.rs`, `plan.rs`, `phase.rs`, `path_*.rs`.
- **Covered by earlier reviews, with no change since:** `owned_process.rs`, `cutover_wizard/{lock,safety,session}.rs`.

Also read in this pass: `production_config.rs` 20-160, `config_diff.rs` 60-95.

Next to read, if time allows: `phpmyadmin_update/config.rs` (how phpMyAdmin's `config.inc.php` is carried into a new release) and `cutover_wizard/assembly.rs` (the htdocs overlay).

---

# Fourth-pass findings (all fixed; see the table above)

Line numbers in this section refer to the code before the fifth pass's fixes.

## Findings, most severe first

### 1. HIGH: Storage repair shuts MariaDB down, then reports it "did not stop", and doesn't restart it, whenever any other MySQL or MariaDB server runs on the machine

- **Where:**
  - [storage_repair.rs:650-674](../../src/phpmyadmin_update/storage_repair.rs#L650-L674): `RealRuntime::stopped()` requires zero `mariadbd.exe` processes **machine-wide** and an empty `services::list_mysqld_processes()`, which is also machine-wide ([services.rs:314-316](../../src/services.rs#L314-L316)).
  - [storage_repair.rs:675-693](../../src/phpmyadmin_update/storage_repair.rs#L675-L693): `stop()` sends SQL `SHUTDOWN`, then polls `stopped()` for 45 s.
  - [storage_repair.rs:516-519](../../src/phpmyadmin_update/storage_repair.rs#L516-L519): `restart_if_untouched` restarts only when `stopped()` is `Ok(true)`.
- **Scenario:** a dev machine also runs Local (by WP Engine), Laragon, a MySQL80 service, a second XAMPP, or this app's own recovery copy (`recovery_copy.rs:429`, a `mysqld.exe` in the work folder). The user approves offline repair.
  1. Before the stop, `stopped()` is false ([:310](../../src/phpmyadmin_update/storage_repair.rs#L310)), so the grant runs and reports `privilege_table_corrupt`.
  2. `stop()` sends `SHUTDOWN` and production MariaDB exits.
  3. `stopped()` stays false because of the other server. After 45 s: "MariaDB did not stop cleanly; no backup or repair was attempted".
  4. `restart_if_untouched` sees `Ok(false)` and returns the error unchanged.
  5. Production is down, and the user has been told it didn't stop. Retrying sends `SHUTDOWN` to a dead server (`connect_failed`) and fails the same way.

  The same happens if PowerShell or CIM fails after the `SHUTDOWN` (`stopped()` returns `Err`, and the guard needs `Ok(true)`).
- **Why it was missed:** the third pass fixed one cause (a failed backup). The fake runtime's `stopped()` always tells the truth, and its `stop()` fails *before* taking effect ([storage_repair_tests.rs:22-29](../../src/phpmyadmin_update/storage_repair_tests.rs#L22-L29)). `a_failed_stop_does_not_start_anything` ([:134-140](../../src/phpmyadmin_update/storage_repair_tests.rs#L134-L140)) asserts the opposite of the safe behaviour for a stop that took effect.
- **Smallest fix:**
  - Count only processes whose executable is under `root` (`services::executable_under_root`), plus this install's service state and port.
  - Once the `SHUTDOWN` reply was `shutdown`, treat the database as stopped by us. If the stop or the later check fails, query the service: if it's STOPPED, start it; otherwise report "MariaDB was asked to shut down and its state is unknown; check the service".
  - Add a fake whose `stop()` succeeds but whose `stopped()` stays false or errors.

### 2. HIGH: A storage repair that fails at or after `Repairing` leaves MariaDB stopped, with no way to restore or abandon it in the app, and it blocks every other update

- **Where:**
  - [storage_repair.rs:406-412](../../src/phpmyadmin_update/storage_repair.rs#L406-L412): binding change or `aria_chk` failure. [:613-628](../../src/phpmyadmin_update/storage_repair.rs#L613-L628): `aria_chk` timeout. [:416-424](../../src/phpmyadmin_update/storage_repair.rs#L416-L424): startup refused.
  - Resuming goes through `repair()`, which first requires `prepare::verified_preparation` and `marker.verify_files_and_source()` for the phpMyAdmin release ([:266-303](../../src/phpmyadmin_update/storage_repair.rs#L266-L303)). The UI's run button also needs `phpmyadmin_storage_repair_plan`, which calls `preview` and so `verified_preparation` ([phpmyadmin-update.ts:571-575](../../ui/src/phpmyadmin-update.ts#L571-L575)).
- **Scenario:** `aria_chk --recover` fails on a badly damaged `mysql.db`.
  - The message is "database remains stopped and the full backup and repair-tool log are retained". It doesn't say how to get the database running.
  - Retrying repeats the same recovery and fails the same way.
  - The open journal blocks the full upgrade ([storage_repair.rs:17-29](../../src/phpmyadmin_update/storage_repair.rs#L17-L29)) and every component update ([component_swap.rs:52-77](../../src/component_swap.rs#L52-L77)). No action restores the verified backup or starts MariaDB.
  - If the prepared phpMyAdmin folder in the work folder is later changed or deleted, even the retry is impossible.
  - The launch prompt doesn't mention it (finding 9).
- **Why it was missed:** leaving the database stopped from `Repairing` on was treated as the safe end state ("stays stopped for recovery, as before"), but no recovery action exists. Earlier reviews didn't follow this state past the error.
- **Smallest fix:**
  - Add a "restore backup and start" recovery: verify `journal.inventory` against the backup, copy `data` back, start, verify health, close the journal.
  - Add "start without repairing" when `mysql/db.MA*` still match the backup inventory.
  - Resume and recover must not depend on the phpMyAdmin preparation.
  - The error text must say how to start MariaDB by hand.

### 3. HIGH: Tablespace repair stops MariaDB and removes data files with no journal, and can report "everything was put back" when it wasn't

- **Where:**
  - [tablespaces.rs:333-371](../../src/mariadb_update/tablespaces.rs#L333-L371): copy, then stop, then `remove_file` for each file, then start, with nothing journaled. `plan.json` describes the plan, not progress.
  - [tablespaces.rs:286-292](../../src/mariadb_update/tablespaces.rs#L286-L292): `put_back` ignores copy errors (`let _ = std::fs::copy`).
  - [:352-358](../../src/mariadb_update/tablespaces.rs#L352-L358): reports "everything was put back" whatever happened. [:356](../../src/mariadb_update/tablespaces.rs#L356): `let _ = control.start()`, and the message doesn't say whether MariaDB is running.
- **Scenario:** the app or PC dies after `control.stop()` and some `remove_file`s.
  - MariaDB is stopped, and re-import tables are missing their `.ibd` (copies under `work\mariadb-tablespace-repairs\…`).
  - Nothing records this state, so the launch prompt, `ensure_no_other_update` and the install registry all allow other work.
  - Separately: a `remove_file` fails, `put_back` hits "access denied" on one file, and the user is told everything was put back.
- **Why it was missed:** tablespace repair was reviewed only for its lock and full-upgrade guard (11-01 #3, 11-02). Its own failure and crash paths weren't traced.
- **Smallest fix:**
  - Save a journal (the taken list and a step) before `stop`. Recovery puts the files back and starts MariaDB, and it's listed in `Component::all()` so other updates wait.
  - `put_back` returns its errors.
  - Messages report whether MariaDB was started.

### 4. MEDIUM: The full upgrade's htdocs size and depth limit is checked only after production is stopped, and the check is quadratic

- **Where:**
  - At Assembly preview, over the limit is only a warning in the summary ([steps.rs:498-505](../../src/cutover_wizard/steps.rs#L498-L505)). The autopilot pre-flight doesn't use `scan_htdocs_for_promote` (grep: only `steps.rs:475`).
  - The blocking check is at Promote ([steps.rs:971-993](../../src/cutover_wizard/steps.rs#L971-L993)), after Stop production services.
  - `htdocs_missing_from_preview` ([file_inventory.rs:189-190](../../src/file_inventory.rs#L189-L190)) does a linear `find` for each file, so O(n²). Up to 100k files, it hashes both trees in full while the sites are down.
- **Scenario:** a dev machine with 30 WordPress sites has more than 100k files under htdocs, or a `node_modules` deeper than 12 levels.
  1. Production stops.
  2. Promote refuses, after possibly minutes of hashing.
  3. Autopilot restarts the services ([autopilot/cutover.rs:316-336](../../src/autopilot/cutover.rs#L316-L336)). In Advanced mode the services stay stopped, and the message ("re-run Assembly preview") doesn't say so.
- **Why it was missed:** fix plan 10-17 C made the limit "clear before or at promote", and "at promote" means after the stop.
- **Smallest fix:**
  - Make `over_limit` a blocker in the gates and in the autopilot pre-flight.
  - Compare by merging the two lists (`capture_limited` already sorts them, [file_inventory.rs:169](../../src/file_inventory.rs#L169)).

### 5. MEDIUM: The MariaDB switch checks free space before the SQL backup that uses that space

- **Where:**
  - [switch.rs:381-391](../../src/mariadb_update/switch.rs#L381-L391): free space for the data copy is checked first.
  - [:407](../../src/mariadb_update/switch.rs#L407): `ensure_backup` then writes dumps to the work folder.
  - [:457-459](../../src/mariadb_update/switch.rs#L457-L459): the data copy runs after the stop.
  - `disk::dir_size` skips unreadable entries ([disk.rs:52-59](../../src/disk.rs#L52-L59)), and the check is skipped when `free_space` returns `None`.
- **Scenario:** the work folder is on the install drive (for example `D:\xampp-work`). The backup consumes space counted for the data copy, and `copy_tree` fails with disk full after MariaDB was stopped. Automatic rollback restarts it, so it fails safe after the stop.
- **Smallest fix:** check again just before step 4, after the backup. Treat `None` as a blocker for a real install.

### 6. MEDIUM: A MariaDB switch that fails before it stops anything is "rolled back" by stopping and restarting production, after saying nothing was stopped

- **Where:**
  - [switch.rs:543-546](../../src/mariadb_update/switch.rs#L543-L546): any error with step < `OldMovedAside` (which includes `Started`) calls `rollback_journal`.
  - That calls `control.stop()` ([:604](../../src/mariadb_update/switch.rs#L604)) and `control.start()` ([:630](../../src/mariadb_update/switch.rs#L630)).
- **Scenario:** `UpgradeShutdown::begin` fails with "cannot record MariaDB's shutdown log …; nothing was stopped" ([shutdown.rs:46-54](../../src/mariadb_update/shutdown.rs#L46-L54)), or `tables()` fails. The rollback then stops and restarts production anyway. If the start fails, production is down because of a switch that never changed anything, and the user was told nothing was stopped.
- **Smallest fix:** in `rollback_with`, when `journal.step == Started`, only remove the incoming folder and mark `RolledBack`, without stopping or starting.

### 7. MEDIUM (plausible, needs a VM): The log-error gates have no baseline from the current server

- **Where:**
  - [prepare.rs:712-719](../../src/mariadb_update/prepare.rs#L712-L719) and [switch.rs:497-505](../../src/mariadb_update/switch.rs#L497-L505): every `[ERROR]` line blocks unless `names_any_table` matches a table the baseline found damaged.
  - `names_any_table` ([prepare.rs:576-581](../../src/mariadb_update/prepare.rs#L576-L581)) matches only `\schema\table.` or `` `schema`.`table` ``. A MyISAM "Table '.\shop\orders' is marked as crashed" line ends in `'`, so it isn't filtered.
  - The old server writes to the same log during the baseline check ([:635](../../src/mariadb_update/prepare.rs#L635)), but that output isn't used.
- **Scenario:** any `[ERROR]` the current server also logs on start or on opening a table blocks prepare until it's fixed by hand, under a misleading heading ("Errors in the upgraded server's log").
- **Smallest fix:** record the old server's log segment around the baseline check. Ignore errors whose text, with paths and numbers normalized, appears there. Also match `\s\t'` in `names_any_table`.

### 8. MEDIUM (plausible, needs a VM): The clean-shutdown proof needs the English text "Shutdown complete"

- **Where:** [shutdown.rs:67-71](../../src/mariadb_update/shutdown.rs#L67-L71).
- **Scenario:** MariaDB writes `ER_SHUTDOWN_COMPLETE` through `ER_DEFAULT`, which follows `lc_messages`. With `lc_messages=de_DE` (or another language) in `my.ini`, the proof fails after the stop. The MariaDB switch rolls back, and the full upgrade's Stop step fails and restarts. Fails safe after a stop.
- **Smallest fix:** before stopping, `SET GLOBAL lc_messages='en_US'` (it's dynamic) and read it back, or refuse before the stop when `lc_messages` isn't English.

### 9. MEDIUM: The launch prompt misses interrupted work that can leave a service down

- **Where:** [main.ts:1548-1650](../../ui/src/main.ts#L1548-L1650) checks the automatic upgrade, wizard `rollback_restart_pending`, PHP, MariaDB and phpMyAdmin. It doesn't check:
  - `phpmyadmin_storage_repair_status` (MariaDB may be stopped; findings 1 and 2)
  - a standalone wizard promote that stopped part-way (promote marker plus rollback folder: production renamed and services stopped; only `rollback_restart_pending` is checked, [:1575](../../ui/src/main.ts#L1575))
  - tablespace repair (finding 3)
  - pending Local HTTPS or Local domains configuration transactions
- **Why it was missed:** 11-02 #7 added MariaDB to the prompt. The other journals weren't revisited.
- **Smallest fix:** add those four checks.

### 10. MEDIUM: The promote rename has no retry

- **Where:** [steps.rs:1094](../../src/cutover_wizard/steps.rs#L1094) uses a plain `std::fs::rename`. 11-02 #10 moved the rollback renames to `rename_with_retry` ([steps.rs:1706-1708](../../src/cutover_wizard/steps.rs#L1706-L1708)) but not this one.
- **Scenario:** antivirus or the indexer briefly holds a handle, and the promote fails after the stop. Autopilot restarts; Advanced mode leaves the services stopped.
- **Smallest fix:** `rename_with_retry` with the same timeout.

### 11. LOW: Backup verification still reads a missing failed-file count as zero

- **Where:** [verify.rs:103](../../src/verify.rs#L103) and [:127](../../src/verify.rs#L127) use `files_failed.unwrap_or(0)`. The third pass fixed this fallback only in `require_robocopy_integrity`.
- **Effect:** new backups can't record `None`, because the copy is refused ([backup.rs:327](../../src/backup.rs#L327)). An existing backup whose summary wasn't parsed still verifies. That matters because the inventory is hashed from the copy ([backup.rs:131](../../src/backup.rs#L131)), so it can't show files that failed to copy. The promote gate ([steps.rs:1046](../../src/cutover_wizard/steps.rs#L1046)) accepts such a backup.
- **Fix:** treat `None` as not verified.

### 12. LOW: The standalone backup silently leaves out deep junctions

- **Where:** robocopy `/XJ` ([jobs.rs:401](../../src/jobs.rs#L401)), with only a 3-level scan ([jobs.rs:368-376](../../src/jobs.rs#L368-L376)).
- **Scenario:** `htdocs\site\wp-content\uploads` is a junction. It isn't backed up, and the backup reports complete.
- **Fix:** scan htdocs to the same depth as `production_links`, and list skipped junctions in the manifest.

### 13. LOW: The MariaDB and PHP switch libraries don't check the typed folder themselves

- **Where:** they take a bare `allow_production_writes` ([switch.rs:160-178](../../src/mariadb_update/switch.rs#L160-L178), [php switch.rs:135-153](../../src/php_update/switch.rs#L135-L153)). The typed folder is checked only by the callers ([mariadb_update_commands.rs:117](../../src-tauri/src/mariadb_update_commands.rs#L117), [main.rs:1383](../../src/main.rs#L1383)). phpMyAdmin and storage repair check it in the library ([phpmyadmin_update/switch.rs:141-149](../../src/phpmyadmin_update/switch.rs#L141-L149)).
- **Fix:** pass the typed path in the options and check it in the library.

### 14. LOW: The test-instance shortcut misses unquoted service paths that contain spaces

- **Where:** `require_genuine` ([test_instance.rs:49-59](../../src/php_update/test_instance.rs#L49-L59)) uses `service_executable`, which returns `None` for an unquoted image path containing spaces ([services.rs:184-193](../../src/services.rs#L184-L193)).
- **Effect:** a stray test-instance marker in a real install whose service path is unquoted (for example `D:\My Dev\xampp`) skips the production-write gate.
- **Fix:** when an unquoted path contains spaces, match the longest existing `.exe` prefix.

### 15. LOW: Some rehearsal inputs are dropped silently

- **Where:**
  - `wordpress_logins` drops a site with no readable `DB_USER` or `DB_NAME` (for example, values from constants) without reporting it ([prepare.rs:785-789](../../src/mariadb_update/prepare.rs#L785-L789)).
  - `wp_define` takes the first matching line, even inside a `/* */` block ([wp_config.rs:17-19](../../src/wp_config.rs#L17-L19)).
  - A corrupt `health-probes.json` silently drops the configured URLs ([health.rs:129-130](../../src/health.rs#L129-L130)).
- **Effect:** none of these blocks anything, but the summary lists fewer checks than the user configured, without saying so.

### 16. LOW: Status reads fail quietly

- **Where:**
  - `mariadb-update.ts` swallows `mariadb_status` errors and shows a blank screen ([mariadb-update.ts:452-459](../../ui/src/mariadb-update.ts#L452-L459)).
  - `ServiceMariaDb::is_running` reads a failed service listing as "not running" ([control.rs:268-273](../../src/mariadb_update/control.rs#L268-L273)). With a journal at `NewInPlace`, `plan_dump` can then skip a wanted dump ([switch.rs:672-676](../../src/mariadb_update/switch.rs#L672-L676)).

## Re-check of earlier fixes (Step 3)

Each line gives the fix, where it is, and whether the same problem has other causes.

**Third 11-05 pass**

- **Site-login baseline:** in the code ([prepare.rs:638-640](../../src/mariadb_update/prepare.rs#L638-L640), [switch.rs:413-416](../../src/mariadb_update/switch.rs#L413-L416)), tested (`only_logins_that_work_on_the_current_server_…`, `site_logins_come_from_wp_config_…`). Other gates without a baseline: the log gate (finding 7). The table, HTTP and version gates compare against a baseline or a target ([switch.rs:450/493](../../src/mariadb_update/switch.rs#L450), [:511](../../src/mariadb_update/switch.rs#L511), [:489](../../src/mariadb_update/switch.rs#L489)).
- **Storage-repair restart and disk space:** in the code ([storage_repair.rs:354-356](../../src/phpmyadmin_update/storage_repair.rs#L354-L356), [:403-405](../../src/phpmyadmin_update/storage_repair.rs#L403-L405), [:516-542](../../src/phpmyadmin_update/storage_repair.rs#L516-L542)), tested (`a_failed_backup_starts_the_untouched_database_again_and_can_be_retried`, `a_failed_restart_after_a_failed_backup_says_so`). The same problem has other causes: findings 1, 2 and 3.
- **Unreadable robocopy summary:** in the code ([jobs.rs:317-323](../../src/jobs.rs#L317-L323)), tested ([jobs.rs:1064](../../src/jobs.rs#L1064)). The same fallback remains in `verify.rs` (finding 11). Other robocopy callers that never check integrity: the test-site copies in `autopilot/executor.rs:335,421` (staging only) and `test_db.rs:88` (staging).

**Second 11-05 pass**

- `plan_dump`: in the code ([switch.rs:659-684](../../src/mariadb_update/switch.rs#L659-L684)). Residual case: finding 16.
- Dump for the old version: in the code ([switch.rs:779-803](../../src/mariadb_update/switch.rs#L779-L803)).
- Dump completeness: `require_complete_dump` ([switch.rs:769](../../src/mariadb_update/switch.rs#L769)).
- PHP incoming-copy cleanup: in the code ([php switch.rs:224-273](../../src/php_update/switch.rs#L224-L273)), still untested, as the earlier pass said.
- Service-manager fallback and finalize prefix: NOT CHECKED in `discover.rs`.

**First 11-05 pass**

- Service with no `--defaults-file` is a blocker: in the code ([inventory.rs:212](../../src/mariadb_update/inventory.rs#L212)).
- Autopilot finalize authorization: NOT CHECKED (I didn't read `autopilot_commands.rs`).

**11-02 reviews**

- Hosts marker check ([hosts.rs:112-127](../../src/local_sites/hosts.rs#L112-L127)) and owner blocks ([:172-201](../../src/local_sites/hosts.rs#L172-L201)): in the code.
- Storage-repair elevation ([storage_repair.rs:337](../../src/phpmyadmin_update/storage_repair.rs#L337)) and removal of the `--standalone` fallback ([:332-336](../../src/phpmyadmin_update/storage_repair.rs#L332-L336)): in the code.
- MariaDB rollback locks before reading its journal ([switch.rs:733-734](../../src/mariadb_update/switch.rs#L733-L734)): in the code.
- MariaDB in the launch prompt ([main.ts:1610-1629](../../ui/src/main.ts#L1610-L1629)): in the code. Other journals are still missing (finding 9).
- Rollback renames retry ([steps.rs:1706-1708](../../src/cutover_wizard/steps.rs#L1706-L1708)): in the code. The promote rename still doesn't (finding 10).
- Shutdown proof for the full upgrade ([steps.rs:780-826](../../src/cutover_wizard/steps.rs#L780-L826)): in the code. It has the language issue in finding 8.
- Separate rollback-restart state ([steps.rs:1593-1601](../../src/cutover_wizard/steps.rs#L1593-L1601), [:1641-1652](../../src/cutover_wizard/steps.rs#L1641-L1652)): in the code.
- Component and full-upgrade guards ([component_swap.rs:39-139](../../src/component_swap.rs#L39-L139)): in the code.
- PHP and MariaDB journal loaders return `Result` ([php switch.rs:120-131](../../src/php_update/switch.rs#L120-L131), [switch.rs:145-156](../../src/mariadb_update/switch.rs#L145-L156)), and the PHP status reports an unreadable journal ([php switch.rs:473-479](../../src/php_update/switch.rs#L473-L479), [main.ts:1593](../../ui/src/main.ts#L1593)): in the code.
- Everything else in the 11-02, 11-01, 10-31 and 10-17 lists: NOT CHECKED in this pass.

**Areas earlier reviews said they didn't look at:** the failure paths of storage repair and tablespace repair (findings 1–3) and the launch prompt beyond MariaDB (finding 9). Vendor and VM behaviour is still untested by anyone.

## Tests (Step 4)

Why the tests didn't catch each finding:

| Finding | Why no test caught it |
|---|---|
| 1 | The fake runtime is too truthful: `stopped()` always reflects `stop()`, and `stop()` fails before taking effect. |
| 2 | No test follows a `repair` failure to a working database. `failed_repair_preserves_backup_and_resumes_without_copying_it_again` checks only that a retry doesn't copy the backup again. |
| 3 | No test injects a failure into `repair()` after `stop`. |
| 4 | The fixtures have tiny htdocs. Nothing checks that the limit is enforced before the stop. |
| 5 | The free space reported by the mock never changes during a run. |
| 6 | No test covers a failure at step `Started`. |
| 7, 8 | Vendor behaviour: needs real MariaDB logs. |
| 9 | The UI smoke tests only exercise the prompts that exist. |
| 10 | No test where the promote rename hits a locked file. |
| 11 | No legacy-manifest test with `files_failed: None`. |

Failure branches on the write paths with no test:

- MariaDB switch: a failure in `copy_tree` or `snapshot.verify` after the stop; `mariadb-upgrade` failing; the second `control.start()` failing; a `rollback_with` rename failing after the stop.
- PHP switch: the `before_stop` cleanup (already noted by the second pass); `config_test` failing after the swap.
- The wizard's `htdocs resync` failing after the stop.
- `finalize_with` with delete: `save_run` failing after the rename to `xampp-toolbox-deleting-*`.
- Tablespace `reimport` with DISCARD failing.
- Storage repair `health()` timing out after a successful start.

## Coverage map (Step 1)

Key: OK (with the code read), ISSUE n (finding number), NC = NOT CHECKED (with the reason).

The columns are the Step 2 questions:

- **A** failure after the point of no return
- **B** resources that can run out or be refused
- **C** gates without a baseline
- **D** real, messy installs
- **E** fallbacks
- **F** authorization
- **G** what's written into the install
- **H** messages and the UI

| Write path | Files read | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|---|
| PHP switch | php_update/switch.rs 1-375, php_update_commands.rs (full), component_swap.rs (full), test_instance.rs 400-497 | OK: journal saved before each step [switch.rs:264-301](../../src/php_update/switch.rs#L264-L301); rollback from any step [:597-656](../../src/php_update/switch.rs#L597-L656) | NC: no free-space check for the incoming copy (it happens before the stop, so safe); service pending states are handled by `wait_for_service_state`, which I didn't read | OK: HTTP compared with a baseline [:317](../../src/php_update/switch.rs#L317); version check skipped when there's no baseline [:305](../../src/php_update/switch.rs#L305) | NC: preload/`httpd-xampp.conf` encoding (preload.rs not read) | OK: `let _ = control.stop()` in rollback is acceptable [:625](../../src/php_update/switch.rs#L625) | ISSUE 13 | NC: preload.rs not read | OK: outcome and reason returned [:327-375](../../src/php_update/switch.rs#L327-L375) |
| PHP rollback | switch.rs 593-677 | OK: identity checked before the stop [:600-622](../../src/php_update/switch.rs#L600-L622) | OK: renames retried [:633-638](../../src/php_update/switch.rs#L633-L638) | n/a | OK: config edited after the switch is detected [:568-589](../../src/php_update/switch.rs#L568-L589) | OK | ISSUE 13 | OK: config restored from the backup [:641-643](../../src/php_update/switch.rs#L641-L643) | OK |
| PHP finalize | switch.rs 689-750 | OK: set aside, then delete [:731-744](../../src/php_update/switch.rs#L731-L744) | OK | n/a | OK | OK: `let _ = remove_dir_all(BACKUP_DIR)` is housekeeping | OK [:700-702](../../src/php_update/switch.rs#L700-L702) | n/a | OK |
| MariaDB prepare/rehearsal | prepare.rs 380-870 (lines 1-380 and 870-999 not read) | OK: work folder only; rehearsal cleanup [:723-731](../../src/mariadb_update/prepare.rs#L723-L731) | NC: rehearsal disk space and port (lines 1-380 not read) | ISSUE 7; logins OK [:638](../../src/mariadb_update/prepare.rs#L638); tables OK [:698-702](../../src/mariadb_update/prepare.rs#L698-L702); mysqlcheck exit code on a damaged table needs a VM | ISSUE 15 | OK: password fallback to empty is reported as a warning [:788](../../src/mariadb_update/prepare.rs#L788) | n/a (writes nothing to the install) | n/a | OK: findings levels [:733-744](../../src/mariadb_update/prepare.rs#L733-L744) |
| MariaDB switch | switch.rs (full), shutdown.rs (full), control.rs 230-331, disk.rs (full) | OK: journal before each step [:438-483](../../src/mariadb_update/switch.rs#L438-L483); crash between rename and journal handled [:606-614](../../src/mariadb_update/switch.rs#L606-L614); ISSUE 6 | ISSUE 5 | ISSUE 7, ISSUE 8; tables and HTTP OK | ISSUE 8 (lc_messages); non-default datadir blocked [inventory.rs:262-270](../../src/mariadb_update/inventory.rs#L262-L270) | log_since "" on a read error is fail-open but narrow [:252-255](../../src/mariadb_update/switch.rs#L252-L255); ISSUE 16 | ISSUE 13; elevation enforced [:174](../../src/mariadb_update/switch.rs#L174) | OK: `my.ini` comes from prepare and its hash is checked [:289](../../src/mariadb_update/switch.rs#L289) | OK: SwitchOutcome |
| MariaDB rollback | switch.rs 565-803 | OK: source checked before the stop [:575-594](../../src/mariadb_update/switch.rs#L575-L594) | OK: renames retried | n/a | OK: dump refused when the server isn't running [:677-682](../../src/mariadb_update/switch.rs#L677-L682) | ISSUE 16 | OK: lock before reading the journal [:733](../../src/mariadb_update/switch.rs#L733) | OK: dump for the old version [:779-803](../../src/mariadb_update/switch.rs#L779-L803) | OK: no_dump_reason |
| MariaDB finalize | switch.rs 930-993 | OK | OK | n/a | OK | OK | OK [:954-956](../../src/mariadb_update/switch.rs#L954-L956) | n/a | OK |
| phpMyAdmin switch/rollback/finalize | phpmyadmin_update/switch.rs 130-175 only | NC: not read | NC | NC | NC | NC | OK `authorize` [:141-149](../../src/phpmyadmin_update/switch.rs#L141-L149) | NC | NC |
| Storage repair | storage_repair.rs (full), storage_repair_tests.rs 1-160, phpmyadmin_update_commands.rs 200-250, phpmyadmin-update.ts 370-640 | ISSUE 1, ISSUE 2 | OK: space checked before the stop [:354-356](../../src/phpmyadmin_update/storage_repair.rs#L354-L356); ISSUE 1 (process count) | n/a | ISSUE 1 (another MySQL on the machine) | ISSUE 1 (`matches!(stopped(), Ok(true))`) | OK: typed folder, approval and elevation [:250](../../src/phpmyadmin_update/storage_repair.rs#L250), [:337](../../src/phpmyadmin_update/storage_repair.rs#L337) | NC: storage_repair.php not read | ISSUE 1, ISSUE 2, ISSUE 9 |
| Create missing tables | not read (schema.rs) | NC | NC | NC | NC | NC | NC: authorization in phpmyadmin_update_commands.rs:210-218 only | NC | NC |
| Tablespace repair | tablespaces.rs 240-430 | ISSUE 3 | OK: space [:325-331](../../src/mariadb_update/tablespaces.rs#L325-L331) | OK: plan compared with what was shown [:316](../../src/mariadb_update/tablespaces.rs#L316) | NC | ISSUE 3 (`let _` in put_back and start) | OK: db_control [:322](../../src/mariadb_update/tablespaces.rs#L322) | n/a | ISSUE 3 |
| Local HTTPS apply/remove/trust | apache_conf.rs (grep only) | NC: mod.rs not read in this pass | NC | NC | NC | NC: 14 fallbacks counted, not judged | NC | NC | NC |
| Local domains add/remove | conf.rs 1-100 | NC: mod.rs not read | NC | n/a | OK: paths quoted, `"` refused [conf.rs:36-44](../../src/local_sites/conf.rs#L36-L44) | NC | NC | OK: owned conf file and include marker [conf.rs:9-11](../../src/local_sites/conf.rs#L9-L11) | NC |
| Hosts edit | hosts.rs 1-240 | OK: atomic write [safety_io.rs:185-213](../../src/safety_io.rs#L185-L213) | NC: a read-only hosts file fails safely through atomic_write's rename, not tested | n/a | OK: UTF-8 and UTF-16, line endings kept [hosts.rs:43-61](../../src/local_sites/hosts.rs#L43-L61), [:137](../../src/local_sites/hosts.rs#L137) | OK | NC: caller (local_sites/mod.rs:441) | OK: owner blocks, markers checked [:112-201](../../src/local_sites/hosts.rs#L112-L201) | NC |
| Full-upgrade prepare (autopilot) | not read (autopilot/prepare.rs, preflight.rs, executor.rs 315-445 only) | n/a (staging) | NC | NC | ISSUE 4 (no pre-flight limit) | NC | NC | NC | NC |
| Cutover (autopilot) | autopilot/cutover.rs 1-720 | OK: restart before the point of no return [:314-336](../../src/autopilot/cutover.rs#L314-L336); recovery decided from the disk [:709-718](../../src/autopilot/cutover.rs#L709-L718) | ISSUE 4 | OK: health compared with a baseline (health.rs not read in full) | ISSUE 4 | OK: `rollback_restart_pending().unwrap_or(true)` fails closed [:716](../../src/autopilot/cutover.rs#L716) | OK: elevation and session [:693-702](../../src/autopilot/cutover.rs#L693-L702) | n/a | OK: recovery errors joined [:366-369](../../src/autopilot/cutover.rs#L366-L369) |
| Wizard steps (stop, snapshot, promote, start) | steps.rs 719-1135, 1258-1282, 1481-1850 | OK: marker before rename [:1083-1100](../../src/cutover_wizard/steps.rs#L1083-L1100); ISSUE 4, ISSUE 10 | OK: space [:1056-1067](../../src/cutover_wizard/steps.rs#L1056-L1067); ISSUE 4 | OK: shutdown proof [:803-826](../../src/cutover_wizard/steps.rs#L803-L826) | ISSUE 8 | OK | OK: require_writes and elevation [:740-741](../../src/cutover_wizard/steps.rs#L740-L741), [:1811-1812](../../src/cutover_wizard/steps.rs#L1811-L1812) | NC: assembly configs (assembly.rs not read) | ISSUE 4 (Advanced mode doesn't say services are stopped) |
| Full rollback | steps.rs 1481-1716 | OK: restore journal and directory identity [:1662-1716](../../src/cutover_wizard/steps.rs#L1662-L1716) | OK: renames retried | n/a | OK | `.ok()` on the previous journal [:1664-1666](../../src/cutover_wizard/steps.rs#L1664-L1666): fails closed later at directory_id | OK | n/a | OK [:1584-1592](../../src/cutover_wizard/steps.rs#L1584-L1592) |
| Full finalize | autopilot/cutover.rs 544-650 | OK: accepted before deleting [:617](../../src/autopilot/cutover.rs#L617) | OK | n/a | OK | OK | NC: authorization in autopilot_commands.rs not read | n/a | OK |
| Recovery on launch | main.ts 1548-1650 | ISSUE 9 | n/a | n/a | n/a | OK: get_settings catch only hides the first-run case | n/a | n/a | ISSUE 9 |
| Recovery copy | recovery_copy.rs (grep only) | NC | NC | n/a | NC | NC | NC | n/a (work folder) | NC |
| Backup | backup.rs 120-135, 300-340, verify.rs 90-190 | n/a (writes to the work folder) | NC | n/a | ISSUE 12 | ISSUE 11 | n/a | n/a | NC |

## Files not read in full, and why

I ran out of review time and context before reading the rest. All 150 source files are listed below.

**Read in full:**

- `src/mariadb_update/switch.rs`
- `src/phpmyadmin_update/storage_repair.rs`
- `src/component_swap.rs`
- `src/mariadb_update/shutdown.rs`
- `src/disk.rs`
- `src-tauri/src/mariadb_update_commands.rs`
- `src-tauri/src/php_update_commands.rs`

**Read in part:**

| File | Part read |
|---|---|
| `src/php_update/switch.rs` | 1-760 (tests not read) |
| `src/mariadb_update/prepare.rs` | 380-870 |
| `src/cutover_wizard/steps.rs` | 719-1135, 1258-1282, 1481-1850 |
| `src/autopilot/cutover.rs` | 1-720 |
| `src/jobs.rs` | 300-660 |
| `src/mariadb_update/tablespaces.rs` | 240-430 |
| `src/local_sites/hosts.rs` | 1-240 |
| `src/local_sites/conf.rs` | 1-100 |
| `src/safety_io.rs` | 19-50, 185-225 |
| `src/services.rs` | 169-194, 314-359 |
| `src/mariadb_update/control.rs` | 148-170, 230-331 |
| `src/php_update/test_instance.rs` | 41-60, 400-497 |
| `src/php_update/prepare.rs` | 470-520 |
| `src/file_inventory.rs` | 131-230, 379-391 |
| `src/verify.rs` | 90-190 |
| `src/backup.rs` | 120-135, 300-340 |
| `src/wp_config.rs` | 1-96 |
| `src/cutover.rs` | 540-565 |
| `src/autopilot/executor.rs` | 315-445 |
| `src/phpmyadmin_update/switch.rs` | 130-175 |
| `src/mariadb_update/inventory.rs` | grep of the blockers |
| `src/recovery_copy.rs` | grep |
| `src/local_https/apache_conf.rs` | grep |
| `src/production_endpoints.rs`, `src/health.rs`, `src/main.rs` | grep of fallbacks, and of authorization in main.rs |
| `src/phpmyadmin_update/storage_repair_tests.rs` | 1-160 |
| `src-tauri/src/commands.rs` | 41-340, 1094-1424 |
| `src-tauri/src/phpmyadmin_update_commands.rs` | 200-250 |
| `ui/src/main.ts` | 1548-1665, plus the catch sites |
| `ui/src/phpmyadmin-update.ts` | 370-640 |
| `ui/src/mariadb-update.ts` | 450-460 |

**Not read:**

- **`src/`:** `apache_smoke.rs`, `audit.rs`, `autopilot/{mod,preflight,prepare,run}.rs`, `component_version.rs`, `config_diff.rs`, `config_pack.rs`, `cutover_wizard/{assembly,current_review_tests,lock,mod,safety,session}.rs`, `diagnostics.rs`, `discover.rs`, `elevation.rs`, `error.rs`, `hash.rs`, `install_registry.rs`, `isolate.rs`, `lib.rs`, `local_config.rs`, `local_https/{cert,mod,store}.rs`, `local_sites/mod.rs`, `manifest.rs`, `mariadb_update/{ini,ini_tests,inventory_tests,mod,release,release_tests,support,switch_tests}.rs`, `owned_process.rs`, `path_defaults.rs`, `path_rewrite.rs`, `phase.rs`, `php_update/{inventory,mod,phpmyadmin_compat,preload,release,support}.rs` and `phpmyadmin-version.json`, `phpmyadmin_update/*` apart from what's listed above (artifact, config, inventory, login, prepare, release, schema, storage, the `.php` helpers, test_instance, validate, web_check and their tests), `plan.rs`, `platform.rs`, `ports.rs`, `prepare.rs`, `production_backup.rs`, `production_config.rs`, `rehearse.rs`, `release.rs`, `release_discovery.rs`, `stage.rs`, `test_db.rs`, `test_secret.rs`, `update_check.rs`, `wordpress.rs`, `wordpress_rollout.rs` and its catalog JSON, `work_root_guard.rs`
- **`src-tauri/src/`:** `autopilot_commands.rs`, `diagnostic_commands.rs`, `elevated_launch.rs`, `https_commands.rs`, `lib.rs`, `main.rs`, `recovery_copy_commands.rs`, `settings_store.rs`, `sites_commands.rs`, `state.rs`, `sync_util.rs`
- **`ui/src/`:** `advanced-results.ts`, `autopilot.ts`, `diagnostics.ts`, `https.ts`, `operation-lock.ts`, `php-update.ts`, `recovery-copy.ts`, `safe-open.ts`, `sites.ts`, `styles.css`, assets

Most important next, in order:

1. `local_https/mod.rs` and `local_sites/mod.rs`, which cover the HTTPS and domains rows
2. `autopilot_commands.rs`, `https_commands.rs` and `sites_commands.rs` (authorization)
3. `phpmyadmin_update/{switch,schema}.rs`
4. `discover.rs` (the service-manager fallback)
5. `install_registry.rs`
6. `autopilot/preflight.rs`
7. `php_update/preload.rs`

## Fallbacks judged acceptable (Step 2E)

| Fallback | Why it's acceptable |
|---|---|
| `let _ = control.stop()` before a rollback's renames ([mariadb switch.rs:604](../../src/mariadb_update/switch.rs#L604), [php switch.rs:625](../../src/php_update/switch.rs#L625)) | A rename of a running install fails on locked files, so this fails safe. See finding 6 for the `Started` case. |
| `let _ = remove_dir_all(incoming)` in cleanup ([switch.rs:401](../../src/mariadb_update/switch.rs#L401), [:616](../../src/mariadb_update/switch.rs#L616); [php switch.rs:270](../../src/php_update/switch.rs#L270), [:645](../../src/php_update/switch.rs#L645)) | Only a scratch copy is left behind. |
| `let _ = journal.save()` after the outcome is decided ([switch.rs:534](../../src/mariadb_update/switch.rs#L534), [:541](../../src/mariadb_update/switch.rs#L541); [php switch.rs:344](../../src/php_update/switch.rs#L344), [:351](../../src/php_update/switch.rs#L351)) | The step was already saved. Only the message is lost. |
| `log_len().unwrap_or(0)` ([switch.rs:239](../../src/mariadb_update/switch.rs#L239)) | Reading from 0 sees more errors, so it fails closed. |
| `previous_dirs().unwrap_or_default()` in status ([switch.rs:1043](../../src/mariadb_update/switch.rs#L1043)) | Display only. `run_switch` uses the checked version ([:368](../../src/mariadb_update/switch.rs#L368)). |
| `get_elevation_status().catch(() => false)` ([https.ts:462](../../ui/src/https.ts#L462), [php-update.ts:742](../../ui/src/php-update.ts#L742), [sites.ts:334](../../ui/src/sites.ts#L334)) | It asks for elevation when unsure. |
| `storage?.storage_passed ?? false` ([phpmyadmin-update.ts:595](../../ui/src/phpmyadmin-update.ts#L595)) | Fails closed. |
| `rollback_restart_pending(..).unwrap_or(true)` ([autopilot/cutover.rs:716](../../src/autopilot/cutover.rs#L716)) | Fails closed. |
| `normalized().ok() == normalized().ok()` in finalize's "inside" test ([switch.rs:976](../../src/mariadb_update/switch.rs#L976)) | Two `None`s compare equal, but deletion also needs the prefix and the typed confirmation. Low risk. |
| `bounded_body_contains(..).unwrap_or(false)` ([health.rs:402](../../src/health.rs#L402)) | A body read error counts as a failed probe, so it fails closed. |

Not judged (no time): the remaining fallbacks counted in `src/main.rs` (35), `php_update/prepare.rs` (26), `production_endpoints.rs` (16), `recovery_copy.rs` (14), `local_sites/mod.rs` (14), `local_https/mod.rs` (14) and `jobs.rs` (12).

## VM checks to add to the end-to-end plan

1. **Storage repair with a second server running** (finding 1): run it while a second `mysqld.exe` runs (the recovery copy, or a portable MariaDB on another port). Expected after the fix: refused before the stop, or MariaDB restarted with a correct message.
2. **Failed storage repair** (finding 2): force `aria_chk --recover` to fail (a copy of a `db.MAD` damaged beyond repair, on a throwaway datadir). Check for a working route back to a running MariaDB.
3. **Tablespace repair interrupted** (finding 3): kill the app between Stop and Start. On relaunch, recovery should be offered and the files put back.
4. **Large htdocs** (finding 4): 120k files, or depth 13, under htdocs. The full upgrade should refuse before Stop production services.
5. **Small shared drive** (finding 5): work folder on the install drive, with free space just above data + incoming but below data + incoming + dump. The switch should refuse before the stop.
6. **Shutdown log not where `my.ini` says** (finding 6): `my.ini` `log_error` names a file that doesn't exist. The MariaDB switch should refuse without stopping MariaDB.
7. **Crashed MyISAM table** (finding 7): an install with a crashed MyISAM table, and one with an orphaned InnoDB table. Record the exact log lines, prepare's result, and `mysqlcheck`'s exit code.
8. **Non-English messages** (finding 8): `lc_messages=de_DE` in `my.ini`, then the MariaDB switch and the full upgrade with a series change.
9. **Launch prompt** (finding 9): kill the app during storage repair, during a wizard promote copy, and during a Local HTTPS apply. The launch prompt should appear for each.
10. **Locked folder at promote** (finding 10): hold a handle in the production tree (Explorer preview pane or antivirus scan) during the promote rename.
11. **Deep junction** (finding 12): a junction at `htdocs\site\wp-content\uploads`, then a backup. It should be reported.
12. **Unquoted service path** (finding 14): a MariaDB service with an unquoted `ImagePath` in a path with spaces, plus a test-instance marker. It should be refused.

### VM checks for the fifth pass's fixes

These are on top of the twelve above, which still apply.

13. **Storage repair recovery** (finding 2): after a failed repair, "Put the database back and start MariaDB" restores the backup's `mysql\db.MA*`. MariaDB starts, the repair record closes, and the phpMyAdmin and MariaDB updates are offered again.
14. **Tablespace repair recovery** (finding 3): kill the app at each of `Copied`, `FilesOut` and `Restarted`. On launch the recovery is offered. Before `Restarted` it puts the files back. At `Restarted` it only makes sure MariaDB runs.
15. **Translated MariaDB messages** (finding 8): with `lc_messages=de_DE`, check the real log contains `InnoDB: Shutdown completed`, so the MariaDB switch and a full upgrade with a series change both pass the shutdown proof.
16. **Log baseline** (finding 7): an install whose current server logs an `[ERROR]` on every start. Prepare reports it as already present and doesn't block.
17. **CIM fallback** (finding 20): as a standard user, list services through the app. The service manager fallback is used when CIM hides a command line.
