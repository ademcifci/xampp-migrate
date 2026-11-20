# MariaDB switch, rollback, finalize and tablespaces: resumed audit

Reviewed implementation at `a610a00`; application files unchanged. Two source-confirmed crash/retry defects remain. Neither was reproduced against a vendor server: no services, real installs or databases were touched. `cargo test --workspace mariadb_update::switch::tests:: -- --nocapture` passed all 28 selected tests; this is a focused rerun, not a rerun of the gates.

## Findings

### MDB-N1 — CRITICAL, CONFIRMED: recovering an already successful pending reimport discards newer writes

Locations: `src/mariadb_update/tablespaces.rs:595-600`, `:770-778`, `:830-838`, `:897-914`.

The repair persists a filename in `pending_reimports` before calling `reimport`, then clears it only after that call returns. `reimport` executes `ALTER TABLE ... DISCARD TABLESPACE`, copies the saved pre-repair `.ibd` into place, imports it and checks it. Recovery invokes that same destructive operation unconditionally for every persisted pending filename.

Concrete sequence: a previously broken table is successfully imported; the process dies after IMPORT/CHECK but before removal of its pending filename is persisted (or that journal write fails). MariaDB remains available. The site writes a new row into the now healthy table. On launch the user chooses tablespace recovery. Recovery reaches `reimport` again, DISCARD deletes the current `.ibd` containing the new row, and the older backup replaces it. Recovery can report success while the new row is lost. The operation locks serialize Toolbox operations but do not block websites from writing SQL. There is no live-table health/identity check or preservation of current data before the retry. The code itself documents DISCARD deleting the file at `:873-874`; the vendor integration test covers successful import but not reimport-after-success.

Why earlier reviews missed it: MDB F11/M4 added a pending list to cover a crash before IMPORT. `an_interrupted_reimport_keeps_the_repair_open_until_it_is_finished` supplies a fake retry closure; it never models the other half of that crash window, where IMPORT already succeeded.

Smallest safe change: before retrying DISCARD, verify whether the current table is already successfully imported and usable; treat that case as completed without mutation. If its state cannot be proved, preserve the current file/data and refuse destructive retry. Model IMPORT completed + checkpoint failed/reload + intervening SQL write. A disposable-vendor regression should verify the new row survives recovery. Source control flow is confirmed; actual real-server DISCARD/IMPORT and write timing still need VM qualification.

### MDB-N2 — CRITICAL, CONFIRMED: first-start journal gap permits skipping a requested dump and deleting the only newer copy without discard confirmation

Locations: `src/mariadb_update/switch.rs:632`, `:679-686`, `:142-143`, `:978-1000`, `:1381-1394`; GUI deletion prompt `ui/src/mariadb-update.ts:646-661`.

`new_server_ran = Some(false)` is persisted at NewInPlace, `control.start()` is invoked, and only after it returns is `Some(true)` persisted. A process/power failure once the new server has started but before that checkpoint leaves the durable journal at NewInPlace/false. The server can accept site writes after the Toolbox process dies. If it is subsequently stopped (including the same machine's shutdown), recovery with `--dump-first` treats NewInPlace + stopped as proof that the new server never started and skips the explicitly requested dump (`:993-995`). Rollback preserves the data temporarily in `failed_dir`, but it preserves the false flag too. Finalize with delete-old then bypasses the newer-writes authorization, because `failed_copy_may_hold_newer_writes` returns false. The GUI asks the extra discard question only in response to the error that this predicate suppresses. Deletion destroys the only copy of those newer writes; the pre-switch SQL backup cannot contain them.

This can also reach deletion without a stopped-server condition: crash after start, rollback while it is running with dump-first disabled, then finalize-delete without the separate discard acknowledgement. A start method returning an error after the server has become available could produce the same false flag; that extra Windows-service timing case is not required for the confirmed crash scenario.

Why missed: MDB F14/M3 added `new_server_ran` but wrote it after the side effect. Tests `a_requested_dump_that_cannot_be_made_refuses_the_rollback` explicitly accept NewInPlace/stopped as Skip (`switch_tests.rs:163-173`), while `a_rolled_back_copy_the_new_server_ran_in_needs_an_explicit_discard_to_delete` explicitly allows deleting false (`:365-376`). They never derive that false journal by interrupting the first start.

Smallest safe change: persist an uncertain/may-have-run intent before invoking the first start, and use that conservative state in both dump planning and deletion authorization. With dump-first and uncertain + stopped, refuse rather than assert no writes. Test start-side-effect followed by checkpoint failure/reload and both recovery/deletion paths. Source proof is confirmed; first-start power-loss behavior remains VM qualification.

## Files

Production read in full:

- `src/mariadb_update/switch.rs` (1-1492; tests external).
- `src/mariadb_update/tablespaces.rs` (1-960; inline tests also read).
- `src/mariadb_update/control.rs` (1-387; inline tests also read).
- `src/mariadb_update/shutdown.rs` (all, including tests).
- `src/mariadb_update/support.rs` (all, including tests).
- `src/mariadb_update/mod.rs` (all, including tests).
- `src-tauri/src/mariadb_update_commands.rs` (all 299 lines).
- `ui/src/mariadb-update.ts` (all 805 lines).

Dependencies read in part: CLI `src/main.rs:323-430,1515-1690`; `src/services.rs:126-213,460-565,664-781` (test-name inventory also inspected); `src/mariadb_update/inventory.rs:201-338,578-620,702-721`; `src/component_swap.rs:1-94,169-252,357-494`; launch prompt `ui/src/main.ts:1657-1678`; `src/mariadb_update/switch_tests.rs` test-name inventory plus 140-181,194-419,636-691,779-867; `tests/tablespace_repair.rs:1-220`. Dependencies are not claimed read in full. MariaDB prepare/release/ini are the separate prepare-review scope, except call interfaces and prior-fix references.

## A-H coverage rows

OK means source traced, not VM-qualified. N/A cases cite why they have no corresponding mutation/gate. References omit `src/mariadb_update/` where unambiguous.

| Write path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| Switch + automatic rollback | ISSUE MDB-N2 | OK switch.rs:576-604 (space), :653-660/:787-797 (failure recovery) | OK switch.rs:649-650,:716-757 (tables/log/login/HTTP comparisons) | OK switch.rs:550-574 (prepared/install/process gates); real vendor edge cases NOT CHECKED | OK switch.rs:162-171,:554,:831-839 (checked journals/state); ISSUE MDB-N2 | OK switch.rs:179-202,:518-528 | OK switch.rs:664-679 (verified cold data copy, original retained); no direct text edits | ISSUE MDB-N2; OK UI :583-607 reports outcome |
| Manual rollback / interrupted-switch recovery | ISSUE MDB-N2 | OK switch.rs:883-934 (source verification before stop, journal failed destination before rename, retained copy); actual Windows locks NOT CHECKED | OK switch.rs:854-868,:924-930 (version gate); ISSUE MDB-N2 dump decision | OK switch.rs:1053-1065 (locked journal/root match); CLI/UI :1008/:252 route same library | OK switch.rs:831-839,:891,:1023 (unknown state propagated); :899 stop error caught by renames/final state, runtime NOT CHECKED | OK switch.rs:1021 (same library db_control) | OK switch.rs:907-934 retains displaced new copy and restores original; ISSUE MDB-N2 subsequent deletion | ISSUE MDB-N2; OK switch.rs:830-839 and UI :620-631 |
| Finalize | ISSUE MDB-N2 | OK switch.rs:1393-1413 (set-aside, close-then-delete); sharing failures VM NOT CHECKED | OK switch.rs:1348-1360 finished-step/live-version gate | OK switch.rs:1342-1346,:1369-1377 root/retained-name confinement | ISSUE MDB-N2 false may-have-run assumption | OK switch.rs:1337-1338 library retained-delete authorization | ISSUE MDB-N2; otherwise switch.rs:1393-1413 closes journal before deletion | ISSUE MDB-N2; UI :635-672 reports kept/deleted and prompts on refusal |
| Tablespace repair (move-out + reimport) | ISSUE MDB-N1 | OK tablespaces.rs:541-569 copies before stop; :681-727 retry/restore; NOT CHECKED real resource refusal matrix | OK tablespaces.rs:501-504 plan rechecked; :913-919 CHECK gate | OK tablespaces.rs:260-270 partition/manual handling,:313-322 quoting | OK tablespaces.rs:580-585,:632-649 strict completion; read-only scan limitations below | OK tablespaces.rs:511-516 db_control, :472-494 locks/claim | ISSUE MDB-N1; OK tablespaces.rs:342-365 atomic verified original backups | ISSUE MDB-N1; UI :713-725 distinguishes outcomes; raw checkpoint errors noted below |
| Tablespace recovery | ISSUE MDB-N1 | OK tablespaces.rs:426-445 compares existing originals; :808-824 checked stop/start | ISSUE MDB-N1 (no already-imported baseline/state check) | OK tablespaces.rs:759-767 recorded root + authorization | OK tablespaces.rs:808,:822 strict state; :840-849 unresolved remains pending | OK tablespaces.rs:766-767 library auth | ISSUE MDB-N1 destructive replay | ISSUE MDB-N1; OK UI :695-705 preserves result after panel closes |
| MariaDB test-instance start/stop/add | OK control.rs:218-262 startup child ownership, :266-300 controlled stop; incomplete add leaves no marker :79-104 | OK control.rs:212-216 busy-port check; disk estimate absent but copy before marker :79-104 | OK control.rs:255-260 own-port check | NOT CHECKED custom template my.ini options beyond rewriting at control.rs:110-153 | OK control.rs:283-300 shutdown result/timeout; stale/unreadable owned record semantics need shared-process review | NOT CHECKED CLI main.rs:1667-1679 bypasses `require_genuine`, unlike switch.rs:185-187; coordinator notified for entry review | OK control.rs:64-104 source programs/template only, output isolation limited to :110-153 | OK main.rs:1681-1688 start/stop label; real vendor custom layouts NOT CHECKED |
| Status and launch recovery prompt | OK commands.rs(mariadb_update_commands):36-46 and UI main.ts:1659-1673 offers both switch/repair | OK read-only, mariadb_update_commands.rs:28-48 | OK switch.rs:1457-1474 reflects errors/readiness | OK mariadb_update_commands.rs:36-44 lone repair resolves own root | OK switch.rs:1457-1467 errors retained; display-only fallbacks below | OK actual recovery uses library gates, tablespaces.rs:766-767/switch.rs:1021 | OK read-only, switch.rs:1440-1490 | OK UI mariadb-update.ts:780-783 surfaces status error; raw follow-up refresh errors need UI runtime qualification |

## Earlier fixes re-checked

The original report `docs/archive/results-2026-11-05/02-mariadb-switch.md` was read in full; current fix ledger and release-readiness sections were read. This checks the changed symptom and direct tests, not every dependency of the 141-ID backlog.

| Prior ID | Current evidence | Test / other-cause result |
|---|---|---|
| MDB F1 | switch.rs:907-912 saves failed destination before displacement; :966-969 handles a displaced server without impossible dump | `rollback_journal_write_failure_cannot_remove_the_live_mysql_folder`, `rollback_after_displacing_the_new_server_does_not_require_starting_it_for_a_dump`; related distinct start checkpoint failure MDB-N2 |
| MDB F2 | tablespaces.rs:342-365 verified temporary publication; :429-444 compares existing originals | `a_partial_existing_file_never_closes_recovery_as_successful`; retry after successful IMPORT has separate MDB-N1 |
| MDB F3 | tablespaces.rs:699-712 puts files back/restarts on FilesOut write failure | `a_failed_record_update_after_the_stop_puts_the_files_back_and_restarts`; later reimport checkpoint failure MDB-N1 |
| MDB F4 | tablespaces.rs:347-351,:681-684,:906-910 retry copy/delete | shared `copy_and_remove_wait_out_a_scanner_holding_the_file` named in ledger; shared test body not re-read here; real AV still VM |
| MDB F5 | switch.rs:563-574 process blocker before stop; component_swap.rs:421-438 retries and names holders | services `only_programs_the_services_stop_are_left_out_before_the_stop` test name/source inventory; exact executable allowed-list path traced; interactive cwd/AV remains VM |
| MDB F6 | switch.rs:551; inventory.rs:588-619 refuses .isl, .sym, links, traversal errors | `external_innodb_tablespace_links_block_both_upgrade_modes`, `symbolic_database_links_block_both_upgrade_modes`, `a_junctioned_database_folder_blocks_the_upgrade`; test names inspected, full dependency review belongs prepare area |
| MDB F7 | switch.rs:825,:830-839 attaches running/stopped/unknown to rollback failures | `a_failed_rollback_says_whether_mariadb_is_running` (selected run passed) |
| MDB F8 | tablespaces.rs:929-943 preserves failed undo, :632-649 refuses unresolved/down | `an_interrupted_reimport_keeps_the_repair_open_until_it_is_finished`; successful prior IMPORT replay not covered: MDB-N1 |
| MDB F9 | shutdown.rs:34-48,:110-113 records/restores previous mode; switch.rs:653-656 invokes restore on pre-stop failure while running | `a_stop_that_doesnt_happen_puts_the_shutdown_mode_back`; restore is best effort, process-crash before stop still VM/unpersisted transient setting |
| MDB F10 | tablespaces.rs:808,:822 uses running_state; control.rs:348-375 rejects missing/pending states | `a_pending_missing_or_unknown_service_is_never_treated_as_stopped`; unknown-state control in recovery not exercised in tablespace fakes |
| MDB F11 | tablespaces.rs:595-600 pending intent; :830-846 recovery retry stays open until resolved | `an_interrupted_reimport_keeps_the_repair_open_until_it_is_finished`; incomplete closure due MDB-N1 |
| MDB F12 | UI :622-624 only claims failed folder when provided; :699-705 keeps recovery result visible | smoke names at ui-tests/smoke.mjs:1764,1980 inspected, not rerun |
| MDB F13 | mariadb_update_commands.rs:36-44 lone repair's install root; UI main.ts:1665 includes repair | shared `open_records_are_found_from_the_work_folder_alone`; unreadable record may require manual restoration, not reported as absent by status |
| MDB F14 | switch.rs:142-143,:1381-1394 failed-copy newer writes authorization | `a_rolled_back_copy_the_new_server_ran_in_needs_an_explicit_discard_to_delete`; incomplete for first-start gap MDB-N2 |
| MDB F15 | tablespaces.rs:472-478 obtains both locks before :479-498 open checks | existing `another_components_open_journal_blocks_tablespace_repair_lock` read; interprocess Windows race remains VM |
| MDB F16 | inventory.rs:702-715 explicit UTF-8/ANSI error; shutdown.rs:69 uses that reader | `a_my_ini_that_isnt_utf8_is_named_as_such` name inspected; actual legacy config refusal runtime belongs prepare review |
| Release audit unreadable error log | switch.rs:338-346 pre-stop check; :313-333 log read rejects missing/truncated/empty append | `the_log_is_read_from_the_restart_offset` selected run passed; 16 MiB cap's truncation is a limitation below |

## Fallbacks judged acceptable and limits

- switch.rs:295-305 missing config/metadata defaults select default log/from=0, but prepared config hash (:409) and strict shutdown my.ini/log readers plus log_since refusal (:313-333) prevent an unreadable log silently passing. A transient metadata failure can still cause an overly broad historical-log comparison; not established as a production defect.
- switch.rs:400-407,:862-868,:924-930 version defaults become mismatch/refusal, not authorization or success.
- switch.rs:435-443 work-space unknown is tolerated only while backups run before stop; backup/verification failures propagate (:446-465), install copy capacity is checked strictly again (:604).
- switch.rs:471-489 reuse normalization/load failure means make a new backup; no unchecked backup is accepted.
- switch.rs:587-589,:889,:915,:1148 discarded scratch/incoming cleanup failures may leave extra files, not erase originals. Subsequent incoming copy/start paths inspect actual state. Cleanup disk/lock failures remain VM conditions.
- switch.rs:767-779 final success checkpoint failures produce journal warning and leave recovery record open; service is already verified. Its GUI presentation after a fully unreadable work drive is not runtime-tested.
- switch.rs:786 best-effort error checkpoint is followed by actual rollback; stale steps before rename are resolved from filesystem presence (:900-912).
- switch.rs:899 stop errors are not proof of stopped state; subsequent filesystem renames can fail and `with_server_state` reports actual/unknown state. No claim is made here that Windows permits no rename while a process is running; runtime pending-service/file-handle qualification is required.
- switch.rs:1371 normalization .ok comparison is inside a real root-resolved operation. :1376 empty filename cannot match own prefixes. :1484 previous-folder read error is display-only; run_switch uses strict previous_dirs (:541).
- tablespaces.rs:207,:529 missing file size -> zero is used for display/space estimate, but every chosen file must copy and verify before journal/stop (:547-569); a missing chosen file refuses before mutation.
- tablespaces.rs:233-237 malformed dictionary rows are silently omitted, and :145-166 walk/read errors are skipped. Vendor SQL normally yields numeric IDs, but malformed/truncated metadata or unreadable scan files is not explicitly diagnosed. This remains an untested limitation, not a confirmed destructive scenario (repair re-plans and copies identified files before mutation).
- tablespaces.rs:533 unknown work free-space still copies and verifies all source files before stopping; capacity failure there leaves production running.
- tablespaces.rs:956 blank fields cannot satisfy both required CHECK status predicates; malformed CHECK output fails.
- control.rs:39 marker unreadability is not treated as a genuine instance by db_control; real-install branch then requires production authorization. Other direct InstanceMariaDb callers have separate review note above.
- control.rs:268,:292,:299 cleanup of stale tracking records follows absence/exit of matching owned PID. `OwnedProcess` implementation is shared-infrastructure scope.
- control.rs:345 default false is overridden by the checked running_state for production write paths (:348-375); status-only or genuine test process reads use is_running.
- support.rs:73-76 unreadable support override uses dated bundled support table; advisory/release-selection metadata, not the authority to write production.
- UI default fields are display labels/empty selections; operation jobs use global tryBeginOperation and finally release (:208-231). Online-release fetch failure is surfaced (:505); offline fetch may retain empty metadata but cannot fabricate a prepared release.

## Untested failure branches / limitations

- `run_switch` has no injected controller/persistence integration test for death at every checkpoint. The 28 selected switch tests exercise helpers and rollback/finalize fixtures; they do not prove the whole orchestration, SQL/vendor commands or Windows service behavior.
- MDB-N1: successful IMPORT + failed journal checkpoint, app death during CHECK, successful retry with intervening website writes, DISCARD refusal when a healthy target already exists.
- MDB-N2: start side effect before checkpoint; stopped/running server after reload; dump-first refusal and finalized failed-copy deletion under that stale journal.
- Tablespace :596/:600/:651 post-restart checkpoint errors propagate raw I/O errors rather than wrapping the current database state in every case. Durable record permits later discovery, but UI :723-725 does not immediately refresh status. Actual disk-loss/sharing cases remain untested.
- Error log reads stop at 16 MiB (:315-325) without explicitly refusing that cap. Very verbose startup and a later ERROR beyond the cap have not been exercised; the shutdown verifier, by contrast, refuses oversized output.
- Graceful slow stop beyond one hour, unresolved pending state, process-list failures, antivirus locks, drive disconnect and full drive at each rename/checkpoint require disposable Windows qualification.
- Lost/forged/copied test markers and unusual template output paths require entry/process/prepare review. No broad assurance for those dependencies is claimed by this report.

## VM checks to add

1. Kill the Toolbox immediately after the new MariaDB accepts writes and before DbStarted is persisted. Write a uniquely identified row, then stop/reboot the server. Request rollback with dump-first and verify it refuses until a dump is possible; verify failed-copy deletion demands explicit discard.
2. Successfully import a repaired table but prevent the pending-list-clear checkpoint (sharing violation or kill). Add a unique row after Toolbox exits. Recover and verify the row is retained and healthy data is never discarded for replay.
3. Retain existing VM cases: nearly full/disconnected work/install volumes, AV-held `.ibd` and folder rename handles, pending service > ordinary timeout, Control Panel/console processes, alternate service name, .isl/.sym/junction refusal and non-English shutdown log.
4. Exercise actual IMPORT mismatch/undo failure, recovery with a healthy already-imported target, and Windows crash during temporary-file restoration; confirm messages accurately report running/stopped/unknown state and pending evidence remains.

## Unfinished

All requested production files were read in full. External dependency modules, test files outside the selected portions and full CLI/main/launch code were not read in full; other area reviewers own those. No vendor/VM reproduction was run. No new tests or application fixes were authored because this is the read-only audit.
