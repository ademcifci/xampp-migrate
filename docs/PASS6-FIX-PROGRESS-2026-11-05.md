# Sixth audit: review and implementation progress

Source: the six reviewer reports in [results-2026-11-05](results-2026-11-05), against `97baaa9`. The audit brief describes a read-only review; the user's subsequent request authorizes continuing implementation. The reports are evidence to check, not proof that every proposed fix is sufficient. Report IDs below are local to each report.

The first batch, prioritizing data loss and recovery, was committed and pushed as `27c6612`. A second local batch follows below. **The audit is not closed and the app is not release-qualified.** No real XAMPP installation, database, service, hosts file or trusted-root store was changed. Tests use disposable fixtures and the existing private test certificate store.

## Implemented in this batch

| Report / finding | Checked behavior and change | Regression evidence |
| --- | --- | --- |
| Storage S1 | Recovery checks the entire live file inventory before copying. Only existing `mysql/db.MAD`, `mysql/db.MAI` and Aria log files may differ; changed/missing unrelated files or any extra file refuse without overwriting. Changed repair files are preserved under the backup's `recovery-displaced` directory. Resume refuses a server started after the backup before stopping it, and checks unrelated data before reusing a backup. | `recovery_refuses_newer_database_writes_before_restoring_any_file`, `recovery_preserves_the_partial_repair_before_restoring_the_privilege_table`, `resuming_a_repair_never_stops_a_database_started_since_the_backup` |
| Wizard F1 | New cold snapshots record full file hashes. Snapshot creation verifies the source still matches after the copy; promotion verifies both the retained copy and current production data. Older tiered inventories require a fresh snapshot. This catches same-sized writes to user tables too, rather than relying on counts or wizard history. | Extended `snapshot_completion_is_bound_to_the_session_and_stop` |
| MariaDB F1 | Rollback saves `failed_dir` before the first rename. A failed save leaves the live `mysql` folder present. Retry after displacement retains the new server's data and finishes restoration without demanding that the displaced server be started for a dump. | `rollback_journal_write_failure_cannot_remove_the_live_mysql_folder`, `rollback_after_displacing_the_new_server_does_not_require_starting_it_for_a_dump` |
| MariaDB F2 | Tablespace copies are written to a unique temporary file, hash-verified and flushed before publication. An existing destination must match its backup; a partial or different file never counts as successful restoration. | `a_partial_existing_file_never_closes_recovery_as_successful`, existing interrupted-repair tests |
| MariaDB F6 | `.isl` external InnoDB tablespaces block inventory/preparation, switching, full-upgrade gates and cold snapshots. The tool cannot safely copy and roll back their external data. | `external_innodb_tablespace_links_block_both_upgrade_modes` |
| Storage S5 | Storage recovery uses the same uncancellable section as offline repair. | Existing recovery behavior; cancellation primitive already has dedicated tests |
| Storage S6 | If saving the intent to repair fails, the in-memory step is restored so the untouched-database restart path remains available. | Existing restart regressions; dedicated journal-save injection still needed |
| PHP F5 | Rollback saves its failed-folder destination before renaming PHP. | Existing rollback/recovery tests |
| PHP F7 | Test-instance creation propagates directory-walk and config read/decoding errors before writing a usable instance marker. | Workspace tests; explicit invalid-encoding fixture added in this batch |
| PHP F8 | CLI test-instance start/stop verifies that the folder is a genuine test instance before using the process controller. | Existing genuine-instance authorization regression |
| Plumbing F11 | Process ownership uses normalized path-component comparison, including drive roots, rather than concatenating another trailing separator. | Extended process ownership test |
| Wizard F13 | Weak-baseline acknowledgement takes the session lock and checks the persisted revision before saving; it also requires readable probe configuration. | Existing acknowledgement/session tests; stale-revision regression added in this batch |
| Wizard F14 | Post-cutover health requires readable probe configuration, matching baseline capture. | Existing unreadable-probe regression and workspace health tests |

An additional bug found while implementing Wizard F1: the default schema-2 inventory has an empty `files` list by design, so the snapshot's empty-file check rejected valid snapshots. The emptiness check now accounts for `total_file_count`; the wizard also requires the full schema-1 inventory described above for safe promotion.

## Second batch: rehearsal isolation and pre-stop checks

| Report / finding | Implemented behavior | Regression evidence |
| --- | --- | --- |
| Plumbing F1 | The old rehearsal server supplies the baseline schema/table names through `information_schema.tables`. Final inventory uses the same parser; no filename decoding or blanket exemption for `@` names remains. Malformed metadata refuses instead of being silently skipped. | `table_inventory_uses_sql_names_and_skips_server_schemas`, including `my-shop`, `order-items` and literal `@` identifiers |
| Plumbing F2 | Both servers get one explicit scratch `mysql_error.log`, including when production omits the option, uses a bare flag or defines it repeatedly. Baseline/final reads require readable, newly appended output; missing, empty and shorter logs refuse. Reads are bounded, and final verification includes shutdown output. | `absent_empty_bare_and_duplicate_error_logs_get_one_known_path`, `log_verification_requires_readable_new_output_from_the_rehearsal` |
| Plumbing F3 | Retargeting pins configured general/slow/error logs, binary/relay logs and indexes, replication metadata, PID, buffer-pool and engine-home paths into the scratch datadir; tmp/socket paths are isolated too. Unrecognized path settings, external compound InnoDB filenames, includes/version groups, startup SQL, `log-basename` and wsrep providers refuse before launching a server. Read-only program/plugin/certificate paths remain separate. Rehearsal replication autostart and scheduled events are disabled. Only generated scratch configs change. | `both_rehearsal_engines_pin_every_configured_output_outside_the_install` exercises both old/new program folders and production/external/relative output paths; `unisolatable_paths_and_override_groups_are_refused_before_any_server_runs` |
| Plumbing F4 | Preparation checks work-drive capacity before extraction/building, again after extraction and before the data backup. Estimates include the full data copy, 10% growth, program/carry-over bytes and a 1 GiB margin. ZIP extraction separately checks declared uncompressed size plus 256 MiB. Tree sizing propagates read/walk errors; unreadable free space refuses. | `disk_space_gates_refuse_unknown_and_insufficient_capacity`, `a_missing_tree_cannot_silently_count_as_zero_bytes`, existing release extraction/copy regressions |
| Plumbing F5 | Saved DB probes retain the address actually probed, and recheck uses it. Legacy baselines use the recorded endpoint note before falling back to IPv4 loopback. A healthy IPv6-bound server no longer triggers a false DB regression and automatic rollback. | `database_rechecks_keep_the_baselines_ipv6_endpoint_after_reload`, using an actual disposable IPv6 handshake listener and both new/legacy serialized baselines |
| PHP F9 | The current Apache configuration is tested before creating the incoming PHP copy or stopping Apache. A broken existing config refuses with an explicit untouched-state message. The post-swap config test is still required. | `invalid_current_apache_configuration_refuses_before_copying_or_stopping`, with unchanged-file inventory verification |
| PHP F11, capacity portion | The incoming PHP copy requires install-drive space for its complete checked size plus 256 MiB before any copy begins. | Shared strict size/capacity regressions |

Older MariaDB preparations have no `rehearsal_safety_version` and are refused by switch/status: **prepare MariaDB again** to obtain the new isolation and log checks. The existing status regression covers legacy-marker rejection. Failed rehearsals retain their scratch data/logs after child cleanup and report the location, rather than deleting evidence after a verification error (part of Plumbing F15).

Final re-check found the same output-isolation symptom through additional server groups. The shared parser now covers `[client-server]` and `[galera]` as well as the original groups, and recognizes comments after group headers. Inventory checks, generated configs and production endpoint parsing share those rules, so a hidden data path or port does not evade one layer. The group list follows [MariaDB's option-file documentation](https://mariadb.com/docs/server/server-management/install-and-upgrade-mariadb/configuring-mariadb/configuring-mariadb-with-option-files). `shared_server_groups_and_header_comments_cannot_override_rehearsal_paths` and `shared_server_groups_are_checked_for_external_data_and_cluster_settings` cover the additional causes.

This batch does not claim to solve crash-time child ownership, backup lock contention, command timeouts/cancellation, GUI rehearsal-port selection, or pre-stop process/service consistency. PHP F11's incoming-folder cleanup/reporting portion also remains open. Actual vendor compatibility of generated configs and resource-failure behavior remain VM qualification items.

Second-batch validation passed:

- Full `scripts/check.ps1 -IncludeUiSmoke`: workspace tests, Clippy, UI typecheck/build, packaging failure regression and all UI smoke checks.
- After the final shared-group fix, `cargo test --workspace`: 590 library tests and 20 desktop-library tests passed, plus CLI/integration suites; 11 existing opt-in tests ignored, no exclusions.
- Final workspace/all-target Clippy with warnings denied and `git diff --check`: passed.
- Targeted tests also cover the IPv6 endpoint after serialization/reload, all five disk checks, pre-stop Apache refusal, shared config groups and existing production endpoint behavior.

Logs: `.local-work/pass6-batch2-full-gate.log`, `.local-work/pass6-batch2-final-rust.log`, `.local-work/pass6-batch2-final-clippy.log`, `.local-work/pass6-batch2-mariadb.log`. The final Rust parsing change did not alter frontend or packaging files; the earlier complete UI/build/packaging gate remains applicable. VM checks still needed: real 10.4/new-engine generated configs, custom logs/binary logging, non-ASCII identifiers, unreadable/missing logs, low disk, invalid existing Apache config, pending services, crash-time child cleanup and backup contention.

## Partly addressed; keep open

| Report / finding | Implemented | Remaining |
| --- | --- | --- |
| Storage S2 | Unknown extra files, including `db.TMD`, refuse before copying any backup file. | Explicit, verified handling of known temporary files; automatic cleanup is deliberately not inferred from a filename. |
| Storage S10 / Entry F1, F3 | Storage recovery discovery uses the journal's install, independently of saved XAMPP settings and phpMyAdmin pins. Unreadable evidence produces a visible launch error. Backup-parent comparison is normalized. | Other components still depend on saved settings; moving a work folder still requires recovery-path reconciliation. |
| Storage S11 | Recovery rechecks that MariaDB is stopped before each changed file is restored. | A separately launched server can race any offline operation; VM qualification remains necessary. |
| MariaDB F10 / Plumbing F10 | Service state distinguishes RUNNING, STOPPED, pending, missing and unknown. Tablespace planning and recovery use the checked state instead of defaulting unreadable state to stopped. | Audit remaining boolean `is_running` callers and real pending-state behavior. |
| Wizard F2 | Unrelated database servers no longer block production quiescence. Production/work-folder servers and unreadable paths still block. | Improve timeout diagnostics and pre-stop process/service consistency checks (also Wizard F10). |
| Entry F2 | Elevated relaunch explicitly carries the work folder; Windows argument quoting is tested. The last-work-folder pointer is written atomically. | Registry-based launch discovery, pointer-read diagnostics, changed-settings guards, cross-account filesystem access and CurrentUser certificate-store semantics. |

## Remaining implementation queue

The reports are narrower than the whole app: filenames 04 and 06–09 are absent from this results folder. This batch makes no new audit-coverage claim for those missing scopes.

1. **Production downtime and process ownership:** Plumbing F8–F10 (child lifetime/backup-lock behavior and remaining unchecked service-state callers); Wizard F3–F4, F9–F11 (durable pre-promote downtime recovery, pre-stop checks, ports, service/process consistency and promotion checkpoints); PHP F1 and the remaining incoming-copy cleanup/reporting in F11. Storage S3 and S8–S9 need shutdown/restart responsibility and intentional-stopped-state handling.
2. **Other correctness and preservation:** PHP F2–F4, F6, F10, F12; MariaDB F3–F5, F7–F9, F11–F16; Plumbing F6–F7, F12–F15 (F15 partly addressed as above); Wizard F5–F8, F12, F15–F16. These include GUI rehearsal ports, redirect regressions, unexpected content/config loss and uncompleted tablespace reimports.
3. **Remaining storage behavior:** S4, S7, S12–S14, plus the partial items above. Preserve explicit recovery guidance and test real server/Aria error responses.
4. **Entry points and concurrency:** Entry F2–F9 and the additional job-reservation/skipped-result observations, beyond the specific partial fixes above.
5. Add remaining persistence-failure and interrupted-operation regressions, then run the full local gate again. Qualify actual services, crashes, disk exhaustion, locks/antivirus and alternate Windows identities in the VM before release.

## Validation

| Check | Result |
| --- | --- |
| `scripts/check.ps1 -IncludeUiSmoke`, with normal Windows access | Passed: workspace tests, Clippy, TypeScript/Vite build, packaging failure regression and all UI smoke assertions |
| Final `cargo test --workspace` after the final tablespace guard and added tests | Passed: 580 library tests, 20 desktop-library tests, CLI and integration suites; 11 existing opt-in tests ignored, no exclusions |
| Final storage-recovery preservation and same-sized user-table drift checks | 22 storage-repair tests plus the snapshot-completion regression passed after the last narrow change |
| Final `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `git diff --check` | Passed |

Initial sandbox library run: 571 passed, 3 failed, 9 ignored. All three failures were access restrictions in existing private certificate-store / service-enumeration / process-enumeration tests; they passed with normal Windows access. No antivirus settings were changed. The full UI smoke run includes unreadable phpMyAdmin state, cleared settings and unreadable storage recovery evidence on launch.

Logs: `.local-work/pass6-full-gate.log`, `.local-work/pass6-final-rust.log`, `.local-work/pass6-final-recovery.log`, `.local-work/pass6-final-clippy.log`. Actual service transitions, cross-account UAC relaunch and real vendor database/crash qualification still require the VM. The new full snapshot hashing adds I/O and maintenance-window time; it is required to detect same-sized changes to every user table.

The first batch is committed/pushed; the second batch is local and uncommitted. The audit reports remain unchanged.
