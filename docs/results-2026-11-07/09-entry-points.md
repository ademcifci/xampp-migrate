# Entry points, shared state, authorization, launch and UI review

Reviewed a610a00. No application edits. Full inherited gates remain the baseline; the isolated Node fixture below was the only new execution for this area.

## Findings

### ENT7-1 MEDIUM CONFIRMED: Advanced GUI trims valid database passwords

`ui/src/main.ts:735-737` trims the password itself. Calls such as Backup (`:1239-1241`), Audit (`:1216`), DB import (`:1318-1321`) and WordPress configure (`:1353-1358`) send that changed credential to the backend. A database account whose actual password is `" fixture password "` therefore fails authentication through Advanced, while the same exact credential via the CLI environment works. `src-tauri/src/commands.rs:234-240` cannot recover spaces already removed by the UI. This is not just using trim to test emptiness: it sends the trimmed value. Smallest fix: preserve `.value`, use exact emptiness to distinguish no input, and preserve all-space passwords as well. Existing smoke fixtures use ordinary passwords and don't test significant boundary spaces. Earlier audits rechecked option-file escaping but missed the earlier UI transformation. No stop is needed to trigger this; subsequent backup/upgrade gates fail safe.

Reproduced from the actual function source with `.local-work/audit-2026-11-07/entry-repro.mjs`: `Advanced GUI removes credential boundary spaces: true`. The fixture uses only a fabricated string and no server.

### ENT7-2 LOW CONFIRMED: wizard dry runs are still presented and recorded as completed

`ui/src/advanced-results.ts:126-134` returns `kind: "success"` for every wizard step report, including `dry_run=true`. `ui/src/main.ts:790` persists `done` for it, and `:634-662` explicitly places `history.outcome == "dry_run"` into the Completed set. Scenario: run production Stop or Promote without authorization. Backend correctly runs a dry run; the GUI marks the action Done and labels the step Completed, although the install never changed. Raw text can mention dry run, so this is misleading progress/reporting, not evidence that the live completion gate can be bypassed. Smallest fix: represent rehearsed/dry-run separately from live completion in summaries and marks. Source fixture output: `Wizard dry run categorized as success: true`. This is the unnumbered observation in the previous entry report, which was outside the 141 numbered-finding ledger; it remains present despite that ledger being fully implemented.

## Files

Read in full (production): `src/main.rs:1-2942`; `src-tauri/src/{commands,state,settings_store,elevated_launch,lib,main,sync_util,diagnostic_commands}.rs`; `src/{elevation,install_registry,safety_io,path_defaults}.rs`; `ui/src/{main,operation-lock,advanced-results,safe-open}.ts`. Inline/external tests inspected for names and relevant failure branches, particularly job reservation, folder-change refusal, typed root, private ACLs and recovery discovery; not all test bodies reread. Component/HTTPS/autopilot/recovery-copy command modules are read by their area reviewers; no claim here that all their library implementations were read by this reviewer.

## A-H coverage

| Entry/write path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| GUI job reserve/cancel/close | OK commands.rs:126-144 releases after worker; lib.rs:41-58 refuses close | OK commands.rs:138-140 propagates worker join failure | N/A shared dispatch | OK commands.rs:182-198 serializes short settings/auth/lock edits; stale-input race limitations below | OK sync_util.rs:8-16 resets volatile grants on poison, not a production default | OK commands.rs:126-131 single in-flight slot | N/A | OK commands.rs:208-223 cancel requests do not promise immediate stop; lib.rs:50-54 explains close refusal |
| Settings/pointer/elevation | OK settings_store.rs:113 and :26 atomic files; :74-95 corrupt original preserved | OK commands.rs:344-346 settings live only after saves succeed | N/A | OK elevated_launch.rs:6-13 explicit work root survives identity switch; :59-76 correct Windows argument quoting | OK settings_store.rs:43-44 strips persisted production grants; load errors preserve original | OK commands.rs:348-352 invalidates authorization on folder change; :364-380 blocks changing away from open work | OK settings_store.rs:50-56 serializes without volatile flags | OK settings_store.rs:80-95 records unreadable settings; initial diagnostics not yet installed so startup records can be unavailable |
| CLI/GUI production authorization | OK commands.rs:1273-1279 root/settings/typed match before dispatch | OK elevation.rs:104 refuses non-elevated production controls in consuming libraries | N/A | ISSUE ENT7-1 GUI credential content | OK commands.rs:1254-1261 unresolved root applies stricter session confirmation | OK main.rs:2753-2774 CLI wizard confirms session folder; components/HTTPS/sites callers typed; library checks are area-owned | OK main.rs:983-986 credentials not CLI args; format escaping in library | ISSUE ENT7-1; OK main.rs:1538-1547 distinguishes rolled back vs needs rollback exit |
| Launch recovery | OK main.ts:1566-1572 work-folder record scan independent of saved root; :1683 storage checked separately | OK main.ts:1697 reports repair status failure and possible stopped DB | N/A read/status | OK main.ts:1574-1578 lists unmatched recovery records; wrong-folder recovery still requires operator correction | OK main.ts:1697 failure visible; :1571 record read rejection defaults empty, but individual status checks still run | OK launch only offers a screen, writes require area gates | N/A | OK main.ts:1583-1585 finalized automatic run not offered; :1604-1636 stop/rollback/promote recovery |
| Cross-process folder/registry locks | OK safety_io.rs:424 accepts abandoned mutex for recovery; drop :471 releases ownership | OK safety_io.rs:421 failure propagated; install_registry.rs:131-153 unreadable/disconnected work blocks | N/A | OK safety_io.rs:22-62 normalizes junction ancestors; install_registry.rs:42-64 machine-wide release registry | OK install_registry.rs:115-124 unreadable entry blocks; :219-230 unreadable journal is open | OK operation_lock :399; per-install scope claim in consuming libraries | OK safety_io.rs:300-330 same-dir unique temp + fsync before replace; :205-291 private key ACL | OK safety_io.rs:385-395 elevated holder explained |
| Advanced result/progress display | N/A display only | N/A | ISSUE ENT7-2 dry runs | ISSUE ENT7-1 input handling | OK main.ts:293-300 localStorage failure affects convenience marks only | N/A display only | OK main.ts:223, renderItems:216 uses textContent/text nodes | ISSUE ENT7-2 |
| URL opening/diagnostics commands | N/A | OK diagnostic_commands.rs:21 error propagated | N/A | OK safe-open.ts:4-13 requires parsed http(s) URL | OK diagnostics.ts failures do not hide actual command outcome (shared report) | N/A log/open user request | OK safe-open.ts:13 normalized URL | OK diagnostic_commands.rs:28 initialization error explicit; INF-1 from shared report applies to startup env redaction |

## Prior fixes rechecked

- ENT F1: `main.ts:1682-1699` storage status in its own try, on failure names possible stopped MariaDB. Earlier F1's swallowed-error mechanism removed. Smoke cases for unreadable storage recovery are in existing gate; real denied work-drive launch is VM.
- ENT F2: `elevated_launch.rs:6-13` carries --work-root, lib.rs:21-24 consumes it; pointer uses atomic write at settings_store.rs:26. `relaunch_keeps_the_work_folder_across_windows_argument_parsing` verifies quoting and argument extraction. Broader registry-wide boot discovery remains explicitly out of launch scope; fixed-folder flow enforced.
- ENT F3: `main.ts:1571` record discovery, `:1574-1578` fallback guidance, component_swap open-record behavior independently read by PHP reviewer; `open_records_are_found_from_the_work_folder_alone` existing test. A status function rejecting no configured install no longer silently implies no record.
- ENT F4: `main.ts:1395-1398`, `:1431-1433` saves form before resolving live step/rollback confirmation. Existing UI smoke exercises form changes. A second settings mutation between confirmation and action is still a concurrency qualification case, not treated as proven unsafe here.
- ENT F5: `main.rs:1310-1313` session start requires explicit root; `:1352-1357`, `:2747-2777` live step compares explicit and typed root to session. `live_wizard_steps_need_the_sessions_folder_typed_again`.
- ENT F6: `commands.rs:1234-1261` uses wizard authorization only for the same install; `a_wizard_session_for_another_install_doesnt_decide_component_authorization`.
- ENT F7: `commands.rs:339-357` shared settings change handles authorization/diagnostics; autopilot wrapper reviewed in its own area. `folders_stay_put_while_the_work_folder_has_unfinished_recovery`.
- ENT F8: `install_registry.rs:42-64`, `:131-153`; `the_registry_is_machine_wide_or_nothing`, registry inaccessible-other-folder tests. Debug-only override is deliberate test configuration, not a release bypass.
- ENT F9: `safety_io.rs:385-395`; `a_lock_held_by_an_elevated_process_is_named_not_raw` (synthetic error mapping test, actual cross-account mutex is VM).
- Job reservation observation: `commands.rs:182-198`, `:329-333`, `:1468-1475`, `:1494-1501`, `:1556-1566`; `a_reserved_job_slot_blocks_other_work_and_is_released_after`. Relaunch still does a check without holding the reservation, noted below.
- Dry-run reporting observation remains: ENT7-2.

## Accepted fallbacks

- `main.ts:179` optional elevated notice; :297,309,821,829 convenience progress/guide storage only.
- `settings_store.rs:29-32` last-work-root pointer missing/unreadable defaults; explicit work-root relaunch avoids alternate-identity fallback, current-folder journals still checked.
- `commands.rs:1254-1261` normalization failure chooses stricter authorization.
- `commands.rs:1087` service-backup root lookup is optional: exports service configuration, not stop/start.
- `elevation.rs:19,31` failed token query returns false, refusing privileged write paths.
- `install_registry.rs:219-230` JSON parse failure means unknown/open, not no journal.
- `safety_io.rs:327-328` failed temporary cleanup does not imply the atomic write succeeded; primary error returned.
- `main.ts:1571` failed record inventory is empty, but wizard/PHP/MariaDB/storage/HTTPS status calls remain separately checked. A denied/missing work-root combined with unset XAMPP needs the VM case below; not asserted safe for every inaccessible-path combination.

## Untested or incomplete failure qualification

- `commands.rs:1526-1529` relaunch uses require_no_background_job without reserving the job slot through UAC launch/exit. Supported frontend serializes it (`main.ts:1495`, runAction lock at :777); a webview reload/direct concurrent IPC during UAC could start a worker between check and exit. Source check-then-act gap persists; actual Tauri/UAC delivery needed before promoting to a confirmed downtime finding. Test with fake launch/exit hooks and an explicit interleaving.
- Many commands collect settings/root/authorization before acquiring run_job's slot (`commands.rs:1378-1380`, :1405-1408). The reservation prevents edits while the worker runs, not all pre-reservation snapshots. Cross-thread concurrent IPC and settings should have an interleaving test. No concrete unsupported-root mutation claimed without tracing an actual caller/guard bypass.
- MariaDB CLI test-instance start/stop (`main.rs:1667-1679`) directly invokes InstanceMariaDb, unlike PHP CLI (`:2303`) and db_control (`mariadb_update/switch.rs:185-187`), which call require_genuine. A copied/stale marker on a service-owned install is not rejected by this command. Need a non-mutating fake-service/launcher regression before a safe deployment clearance; do not run this against a real service.
- CloseRequested uses job slot, but logoff/OS shutdown/forced process kill are not intercepted; actual recovery is area-specific and critical MariaDB gaps exist.
- Settings save and last-work-root pointer are two individually atomic files, not one transaction. Pointer save failure leaves settings on disk but old in-memory state; no production write yet, subsequent restart behavior needs fault test.

## VM checks

Same-account and alternate-admin UAC with spaces/non-ASCII/trailing backslash in work root; mapped drive unavailable after elevation; real elevated vs standard process mutex contention; webview reload while worker/UAC prompt active; forced shutdown at component/wizard checkpoints; launch with no saved XAMPP root and damaged/inaccessible recovery records; read-only full work drive during pointer and journal save. Ensure user sees actual install state and an actionable recovery route. These tests were not run.

## Unfinished

All assigned production files read. Full re-execution of existing UI tests and vendor/VM qualification intentionally not performed (source unchanged); UI A-H evidence is source traced and the two new UI reproductions are isolated. No claim that every race and Windows failure combination has been tested.
