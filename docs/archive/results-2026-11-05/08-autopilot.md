# 08: Automatic full upgrade (autopilot) — reviewer report

Read-only review against `97baaa9`. No tests were run.

## Findings

### #1 MEDIUM (CONFIRMED): rolling back in Advanced mode leaves the automatic run "Completed" and locks up the install

**Where:**
- The autopilot sends users to the wizard: `autopilot.ts:1278-1282`, `:1148-1150` and `:1304`.
- The wizard rollback only updates the session (`steps.rs:1631-1632`). No file in `cutover_wizard/` refers to autopilot.
- `open_full_upgrade` treats a Completed, non-finalized run as open (`component_swap.rs:125-130`).
- `finalize_with` needs `promote_live_completed` (`cutover.rs:559-565`).
- `recover_with` refuses for Completed (`:456-467`).
- `start_cutover_with` reports "already done" (`:163`).
- Prepare and resume refuse (`prepare.rs:227`, `244-247`).

**Scenarios:**
- **A.** The finish page still says the new version is running.
  - Finalize fails.
  - Every component update, Local HTTPS/domains change and new preparation is blocked, including from other work folders via the registry (`install_registry.rs:178-183`).
  - The only way out is deleting `autopilot-run.json` by hand.
- **B.** The user rolls back from `SiteRegressions`, then clicks "Keep".
  - `accept_site_regressions_with` (`:511-514`) checks only the run state, so it records Completed for a version that isn't installed.
- **C.** The user rolls back from `NeedsRollback`, then clicks Recover.
  - The restart path sets Failed, and the UI says "Your XAMPP wasn't changed" (`autopilot.ts:1290`).
  - The same happens if the app dies after an automatic rollback but before `RolledBack` is saved (`cutover.rs:404-421`).

**Fix:** reconcile the run with the session and `rolled_back_displaced(work)` before recover, accept and finalize, and in `open_full_upgrade`. Accept should require `point_of_no_return_passed`. Allow recover on Completed when not finalized.

### #2 MEDIUM (CONFIRMED): a weak site baseline is found only after production stops, and the autopilot can't acknowledge it

**Where:**
- The step order runs CaptureHealthBaseline, then Stop, then Snapshot, then Promote (`cutover.rs:51-64`).
- The capture resets the acknowledgement (`steps.rs:598-600`).
- Promote refuses an unacknowledged weak baseline, or one taken while the database was down (`:898-913`), after the stop and the data copy.
- The autopilot has no way to acknowledge, and `check_before_stop` doesn't check for this (`:1737-1746`).
- The pre-flight only warns (`preflight.rs:210-221`).

**Scenario:** all probes return 401/403/404/5xx, or Apache is stopped or HTTPS-only. Every attempt then costs a stop, a data copy, a refusal and a restart.

**Fix:** after the capture, fail before Stop when the baseline is weak and either the database wasn't answering or the user hasn't acknowledged. Add an acknowledgement to the autopilot UI.

### #3 MEDIUM (CONFIRMED; trigger PLAUSIBLE): restart and rollback require both services running, whatever state they were in before

**Where:**
- `restart_production` (`cutover.rs:721-735`, used at `:317-336` and `:482-491`).
- The Start step (`steps.rs:1838-1843`) and the rollback start (`:1599-1614`).
- Services already stopped count as stopped (`:53-55`).
- The pre-flight treats any process holding the port as Apache (`preflight.rs:208-233`).

**Scenario:** Apache is disabled, or IIS holds port 80. The restart fails, and the run stays Interrupted (open) forever. After the swap it stays NeedsRollback forever.

**Fix:** record each service's state and start type before the stop, and restart only what was running. The pre-flight should fail on a disabled service or a port held by another program.

### #4 MEDIUM (CONFIRMED): free space, links and data-folder layout are rechecked only after the stop

**Where:**
- `check_before_stop` (`steps.rs:1737-1746`).
- The snapshot copy has no space check (`:1368-1415`).
- Promote checks space after the stop (`:1058-1077`).
- Links and datadir are checked only in the gates during prepare (`cutover.rs:175-185`).
- The pre-flight only warns when free space is unreadable (`preflight.rs:497-502`) and isn't enforced in the library.

**Fix:** add these checks to `check_before_stop`.

### #5 MEDIUM (CONFIRMED in code; frequency PLAUSIBLE): production changes made between prepare and upgrade are silently dropped

**Where:**
- Configs, carry-over and Local HTTPS/domains are captured at Assembly preview (`steps.rs:455-470`).
- `check_ready` only checks that the preview exists (`cutover.rs:661-691`).
- During the test pause, nothing counts as open (`component_swap.rs:116-136`), so PHP-only updates and domain changes are allowed.
- The pause is on by default (`autopilot_commands.rs:99`).

**Effect:** the edits are lost, and the results page says "Nothing … will be lost".

**Fix:** hash the carried-over files and record versions at preview. Refuse in `check_ready`, or block those changes while the run is paused.

### #6 MEDIUM (PLAUSIBLE): any redirect counts as healthy, and HTTPS is never probed

**Where:** `health.rs:395`, `:98-100` and `:255-297`. Quoted `Include` paths aren't unquoted (`production_endpoints.rs:89-104`).

**Scenario:** an HTTP→HTTPS `.htaccess` redirect, or a 302 to a login page, means a broken PHP extension or SSL vhost reports no regressions and Completed.

### #7 LOW (CONFIRMED): starting the upgrade replaces a corrupt `health-probes.json` before the readable-file check

**Where:** `cutover.rs:198` calls the lenient `save_extra_health_urls` (`health.rs:147-152`, `224`, `244-250`) before `require_readable_probe_file` (`steps.rs:578`). Another cause of #15.

### #8 LOW (CONFIRMED): prepare ignores an open upgrade of the same install in another work folder, and the settings change first

**Where:** `prepare.rs:227` (own folder only); `autopilot_commands.rs:385-389` calls `remember_inputs` before any library refusal; `main.ts:1555`. The rest of pass-5 #17.

### #9 LOW (CONFIRMED): finalize authorization is only partly in the library

**Where:**
- The library checks only the typed folder for a delete (`cutover.rs:567-574`).
- Elevation and authorization are checked only in the command layer (`autopilot_commands.rs:324-326`).
- Finalize without delete ends the rollback window with no confirmation (`cutover.rs:617`).
- There is no CLI.

### #10 LOW (CONFIRMED): status and launch messages

- **(a)** The launch prompt says "has not finished" for any run file (`main.ts:1555-1565`).
- **(b)** `autopilot_get_run` failing after an error leads `.catch(() => run)` to keep the placeholder `running` state: "still running in another window" (`autopilot.ts:1080`, `1094`, `1103`, `1109`, `1337-1339`).
- **(c)** See #1C.
- **(d)** Commands act on the current settings' work folder, not on the run shown (`autopilot_commands.rs:264`, `289`, `305`, `320`).

### #11 LOW (CONFIRMED): the WordPress scan writes the catalog outside `run_job`, to a work folder from the UI that isn't validated

**Where:** `autopilot_commands.rs:163-187`. A corrupt catalog is rewritten (`wordpress_rollout.rs:46-61`, `150`, `174-176`).

### #12 LOW (CONFIRMED): resume and input checks

- `still_valid(BackupFiles)` treats a missing failed count as 0 (`executor.rs:558`), so VerifyBackup fails on every resume.
- `staged_version` is only checked for being non-empty (`prepare.rs:209-211`) but builds a `remove_dir_all` path (`executor.rs:74-80`, `494-495`). It's safe only because of the order (`stage.rs:41-49`).

## Coverage rows

| Path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| Input validation | n/a | n/a | n/a | OK: nesting (`prepare.rs:173-208`); NOT CHECKED: non-ASCII and long paths | OK | OK (`:221`) | n/a | OK |
| Pre-flight | n/a | ISSUE #4 | OK (warns), see #2 | ISSUE #3 | OK (`preflight.rs:90`) | ISSUE: UI-only (`autopilot.ts:684-699`) | n/a | OK |
| Prepare/executor | OK (`prepare.rs:349-356`, `run.rs:420-426`); no production writes (`executor.rs:84-94`) | OK (staging) | OK | OK | ISSUE #12 | ISSUE #8 | OK (`jobs.rs:395`) | OK |
| Test site | OK (`apache_smoke.rs:193-228`) | OK (`:200-204`) | n/a | NOT CHECKED (`test_db.rs`) | OK | OK (`prepare.rs:257`) | n/a | OK |
| Rehearse cutover | OK: writes impossible (`cutover.rs:182-187`) | n/a | n/a | n/a | ISSUE #7 | OK | n/a | OK |
| Upgrade | OK (`cutover.rs:314-336`, `243-245`, `709-718`); ISSUE #3 | ISSUE #4 | ISSUE #2, #6 | ISSUE #3, #5 | OK (`:716`); ISSUE #7 | OK (`:189`, `693-702`) | ISSUE #5 | ISSUE #10b |
| Recover | OK (`:475-491`); ISSUE #1C | ISSUE #3 | OK (`:737-758`) | ISSUE #3 | OK | OK | n/a | ISSUE #1C |
| Accept regressions | OK: no production change | n/a | ISSUE #1B | n/a | n/a | OK | n/a | ISSUE #1B |
| Finalize | OK (`:617-647`) | OK (`:631`) | n/a | OK (`:579-611`) | OK (`:595`) | ISSUE #9 | n/a | ISSUE #1A |
| Resume/launch | OK (`run.rs:397-444`) | n/a | n/a | NOT CHECKED (two windows) | OK (`run.rs:402-409`) | OK | n/a | ISSUE #10a |
| WordPress scan | ISSUE #11 | n/a | n/a | n/a | ISSUE #11 | ISSUE #11 | n/a | OK |

## Step 3

| Earlier finding | Status at the time of this review | Other causes found |
|---|---|---|
| 11-05 #3 | Fixed in the command layer only; no test | #9 |
| Pass 5 #17 | No test | #8, #10d |
| Pass 4 #4 | Test `htdocs_over_the_promote_limits_blocks_before_anything_stops` | #2, #4 |
| #18 | — | Snapshot space check, #4 |
| #15 | — | #7 |
| 11-02 #9 | Test `only_site_check_failures_can_skip_the_automatic_rollback` | None |
| 11-02 component/full exclusion | — | #1, #5 |
| 11-02 #3 | — | Its text leads to #1 |
| Launch prompt | — | #10a |
| 10-17 nesting | — | #12 |

## Acceptable fallbacks

- `cutover.rs:716`, `725`, `595`, `625`, `407-410`
- `prepare.rs:369`
- `executor.rs:62`, `105`, `190`, `197`, `369`, `377`, `530`
- `run.rs:353-388`, `405`
- `preflight.rs:90`, `448`
- `production_endpoints.rs:55`, `66`, `77`, `112-115`, `423` (probes only; `configure_client` blocks the risky forms at `:358-388`), `185`, `199-200`
- `autopilot_commands.rs:35`
- `autopilot.ts:1048`, `861`, `1453`

Not acceptable: `.catch(() => run)` at `autopilot.ts:766`, `1094` and `1136` (#10b).

## Untested branches

- Real executor `point_of_no_return_passed`, `restart_production` and `health_after_rollback`
- Weak baseline in a live run
- Free space before the stop
- `save_extra_health_urls` with a corrupt file
- Accept, finalize or recover after a wizard rollback
- Finalize failures: rename after accept, crash between rename and save, `remove_dir_all`
- Command-layer finalize authorization; order of start-prepare
- Executor: all copies failing, skipped sites, smoke continuing, Rehearse NO_GO shown as "Done"
- UI: `get_run` failing after an error
- `continue_after_tests` when not paused

## Files

**Read in full:**
- `autopilot/{cutover,executor,preflight,prepare,run,mod}.rs`
- `autopilot_commands.rs`
- `autopilot.ts`
- `production_endpoints.rs`

**Read in part:**
- `steps.rs`: 50-348, 368-396, 435-528, 560-1250, 1368-1445, 1498-1680, 1737-1877
- `health.rs`: 90-450, 561-735
- Supporting files

## VM checks

1. Apache disabled, or IIS on port 80; then Recover (#3).
2. All probes return 401/403, or Apache is stopped; count the stops (#2).
3. HTTPS-redirect site with `mysqli` removed (#6).
4. Finished autopilot run, then wizard rollback, then finalize, a PHP update and a new prepare (#1).
5. Edit `php.ini` or add a domain during the pause, then upgrade (#5).
6. Work drive smaller than `mysql\data` (#4).
7. Quoted `Include` paths in stock `httpd.conf` (#6).
