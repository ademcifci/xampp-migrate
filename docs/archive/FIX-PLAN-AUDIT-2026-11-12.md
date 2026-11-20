# Fix plan for the 2026-11-12 production-readiness audit

Source: [PRODUCTION-READINESS-AUDIT-2026-11-12.md](PRODUCTION-READINESS-AUDIT-2026-11-12.md) (31 findings: 1 High, 10 Medium, 20 Low). Every finding is covered below. Batches group findings that share a cause so one change and one test set closes several at once. Work the batches in order; the status table at the end is the checklist to update as each lands.

## Rules for every batch

- Verify the audit's claim against the source before changing anything (the audit cites `file:line`; confirm the line still says that).
- One batch per commit on `feature/gui-htdocs-reconcile-limits`, with the regression test(s) named in the batch. A fix without its test is not done.
- Never touch `D:\xampp` or any real install; fixtures only. No hard-coded paths.
- Do not run `cargo fmt` repo-wide. Run the whole workspace (`scripts\check.ps1`), not `--lib` only.
- After the last code batch: `scripts\check.ps1 -IncludeUiSmoke`, then a release build only via `scripts\build-gui-release.ps1`, then the VM matrix on the MSI (batch 11).
- Update the status table here and the audit document's status block when a batch lands.

## Batch 1 — Rehearsal isolation (A2-01 High, A3-02 Medium)

Shared cause: the "test stack may not reach live resources" allowlist exists once (`src/php_update/test_instance.rs:245-421`, `isolation_problems` and `PHP_PATH_SETTINGS`) and is applied only to the PHP-only test instance.

1. Extract `isolation_problems` and the `php.ini` key checks into a module both callers can use (for example `src/isolation_check.rs`), parameterised by the allowed `Listen` addresses and the root the copy must stay inside.
2. Call it from `src/isolate.rs` `run_validate` and before `start_test_apache` / `apache_smoke_test` (`src/apache_smoke.rs`) with `allowed = ["127.0.0.1:8080"]`, and check `PHP_PATH_SETTINGS` in the overlaid `php.ini` (`isolate.rs:320-337`). Refuse before any process spawns. (A2-01)
3. Widen the lists for both callers (A3-02):
   - `php.ini` keys forced into the copy or emptied in `prepare::test_ini`: `sendmail_path`, `opcache.file_cache`, `xdebug.log`, `xdebug.output_dir`, `mail.log`, `soap.wsdl_cache_dir`, `include_path`.
   - Apache directives refused when they point outside the copy: `RewriteMap … prg:`, `ProxyPass`, `ProxyPassMatch`, `Action`, `ScriptInterpreterSource`, `FcgidWrapper`, `php_value`/`php_admin_value include_path` and `sendmail_path`.

Tests: stage fixture with `Alias /x "<outside>/live"` in `httpd-xampp.conf` and `session.save_path="<outside>/sess"` in `php.ini`, `run_validate` fails naming both and `start_test_apache` refuses before spawning; extend `external_aliases_roots_logs_and_modules_refuse_the_instance` and `the_copys_php_ini_runs_no_bootstrap_and_writes_only_inside_the_copy` with each new key pointing at a sibling sentinel folder.

Done when: both callers share one allowlist and the four tests pass. Docs: README test-instance row and `docs/AUTOMATED_MODE_PLAN.md` isolation note.

## Batch 2 — Extension repair: journaled, atomic, serialized (A3-01 Medium, A5-01 Medium)

Shared cause: the post-switch "Repair and enable extensions" path writes the live PHP folder, `php.ini` and `httpd-xampp.conf` outside every guard the rest of the app has.

1. Library (`src/php_update/extensions.rs:180-243`, `extension_repair.rs:197-331`):
   - Take `safety_io::operation_lock(root)` and `operation_lock(work)` and call `component_swap::ensure_no_other_update(work, Php)` before any write.
   - Back up `php.ini` and `httpd-xampp.conf` into the PHP journal (or a `ProductionBackup` snapshot) before editing; write with `atomic_write`; keep the original line endings (`uncomment_extension` currently joins with `\n`).
   - Refuse while the journal is `Switched` but not finalized unless the result is re-verified; run `httpd -t` and `php -v` on the result before reporting success; record the step in the journal.
2. Desktop (`src-tauri/src/php_update_commands.rs:316-360`): route `php_extension_apply` and `php_extension_repair` through `run_job` so they take the job slot, honour Cancel, are covered by the window-close guard and write `job_started/job_failed` records.

Tests: `apply_extensions` on a CRLF `php.ini` keeps CRLF and leaves the original intact on a simulated write failure; repair on a `Switched` journal refuses or re-verifies with the fixture `httpd -t`; command-layer test that `php_extension_apply` refuses while `current_job` is set (model: `a_reserved_job_slot_blocks_other_work_and_is_released_after`).

Done when: no production write in `src-tauri` bypasses `run_job` (grep `spawn_blocking` in command files shows reads only).

## Batch 3 — Bind HTTPS and local-domain changes to the recorded install (A4-01 Medium, A4-02 Low, A4-03 Low)

1. Call `reject_stale_work_root_install(work_root, &root, "Local HTTPS")` at the top of `local_https::apply` (`src/local_https/mod.rs:848`) and the sites equivalent (`local_sites::resolve_install_root`) in `local_sites::add` (`src/local_sites/mod.rs:661`) and `local_sites::remove` (`:985`), right after `resolve_root`. The desktop calls stay. (A4-01)
2. Give `apache_control` an action name so refusals for HTTPS and domains stop saying "Changing its PHP" / "Updating PHP" (`src/php_update/switch.rs:162-173`). (A4-02)
3. Delete `rollback_after_apply` (`src/local_https/mod.rs:725-760`); it has no caller and would restore the whole hosts file. (A4-03)

Tests: with `local-https.json` recording install A, `apply` for B refuses before `cert::issue`; with `local-sites.json` recording sites for A, `add` for B refuses and A's record is untouched; a message test asserting the HTTPS refusal names HTTPS.

## Batch 4 — Stage completion marker and work-root overlap at settings time (A1-01 Medium, A1-07 Low)

1. `src/stage.rs`: write a completion marker (archive SHA-256 plus entry count) at the end of `replace_stage`; have every `staged_xampp_root` consumer require it (cutover gates `src/cutover.rs:249-260, 397-410`, assembly preview `cutover_wizard/steps.rs:557`, autopilot `still_valid` `executor.rs:704`); let `run_stage` replace an unmarked tree without `--force`. (A1-01)
2. Validate work-root / XAMPP-root overlap once when settings are saved (`src-tauri/src/commands.rs` `apply_settings`, via `safety_io::separate`) and in `run_stage` when a production root is known. (A1-07)

Tests: `staged/xampp-9.9.9/xampp/php/php.exe` with no marker: `run_gates_scoped` reports a Blocker, `run_assembly_preview` refuses, `run_stage` without `force` re-extracts; settings command with the work root under the XAMPP root is refused.

## Batch 5 — Automatic-mode and wizard gates before downtime (A2-02, A2-03 Medium; A2-04, A2-05 Low)

1. `src/autopilot/cutover.rs:759-845` `check_ready`: also refuse when `files_only_in_current` is non-empty or any `files[]` entry has `only_in_current`/`changed` ("use Advanced mode" wording); make `vhost_server_names` (`src/health.rs:522`) follow `Include` lines so sites in custom confs are probed. (A2-02)
2. `src/cutover_wizard/steps.rs:2276` `check_before_stop` and `check_ready`: compare `DATA_FORMAT_OPTIONS` (reuse the list in `src/recovery_copy.rs:30-37`) between production `my.ini` and the preview `my.ini`; refuse on mismatch, or carry those options into the preview `[mysqld]` in `production_config.rs`. (A2-03)
3. `weak_baseline_blocker` (`steps.rs:2421`): treat `!db.responding` at baseline as a blocker needing acknowledgement, like a weak HTTP baseline. (A2-04)
4. `ui/src/main.ts:2085-2100` `confirmStepRun`: prompt for `Complete` in Advanced mode and state that rollback is refused afterwards. (A2-05)

Tests: extend `tests/autopilot_cutover_integration.rs` with a production-only `apache/conf/extra/httpd-mysites.conf` plus an `Include` line, `start_cutover` refuses with "Nothing was stopped"; fixture with `innodb_page_size=32K` in production `my.ini`, live `StopProductionServices` refuses; session with `health_baseline_db_ok=false, health_baseline_weak=false`, `check_before_stop` refuses; Playwright: running Complete shows the confirmation naming the rollback window.

## Batch 6 — Backup truthfulness (A1-02, A1-03 Medium; A1-04, A1-05, A1-06, A1-08 Low)

1. `src/backup.rs:339-421` `export_databases`: before listing, `SELECT @@datadir, @@port` through the same endpoint and refuse unless `@@datadir` resolves to the install's `mysql\data` (reuse the repair step's helper in `cutover_wizard/repair.rs:270`); record the reported datadir in the manifest. (A1-02)
2. `backup_bytes_needed` (`backup.rs:172-220`): estimate per database from `information_schema.TABLES` (double for blob columns or ×2 overall) and re-check `free_space` before each `mysqldump`, as `recovery_copy.rs:328-332` does, refusing with "exports so far are kept". (A1-03)
3. `src/verify.rs:485-535`: push the quick-check and inventory error strings into `errors` instead of the generic text. (A1-04)
4. `src/backup.rs:599-624`: treat an unreadable manifest under `backups/` as a resolution error naming the folder, never skip it. (A1-05)
5. `src/cutover_wizard/steps.rs:2175-2181` and `src/recovery_copy.rs:91-108`: make `rolled_back_displaced` tri-state (none / damaged / recorded) and show "the rollback record is damaged; name the moved-aside folder" in the overview. (A1-06)
6. Manifest note and verify-summary line: "exports taken while the server ran; non-InnoDB tables are not point-in-time consistent" (`src/manifest.rs:534-539`, `src/verify.rs:538-552`, README verify row). (A1-08)

Tests: datadir comparison helper with the install's datadir, a sibling's, and slash/trailing-slash variants; per-database estimator and the per-step check refusing when free space drops after the first export; truncate one backed-up file after a full verify and assert `errors` names the path; two backup folders, newest with truncated JSON and no pointer, `latest_backup_dir` returns `Err`; invalid JSON in `rollback-recovery.json` makes `overview` name the damaged record; `build_manifest` includes the hot-backup note.

## Batch 7 — Component-mode polish (A3-03, A3-04, A3-05, A3-06 Low)

1. Apply `with_server_state` to every non-`Switched` outcome and print it in the CLI (`src/mariadb_update/switch.rs:797-806`, `src/main.rs:1645, 2286`, `ui/src/mariadb-update.ts:445, 588`). Test `needs_rollback_outcomes_say_whether_the_server_is_running`. (A3-03)
2. One sentence in the XAMPP pin prompt/output: the SHA-256 is taken from this download and only guards later re-downloads; SourceForge's MD5 is a same-host cross-check (`ui/src/main.ts:658-679`, `autopilot.ts:1600-1612`, `src/main.rs:2457-2479`). (A3-04)
3. Reuse the `checked_pinned` pattern from `src/release.rs:52-78` in `php_update/release.rs` `load_pinned`/`save_pin` and `mariadb_update/release.rs:338-357`; add `a_damaged_pin_file_is_never_replaced_by_a_new_pin` for both. (A3-05)
4. Retry the post-switch website/HTTP comparison for a few seconds before declaring a regression (`src/php_update/switch.rs:345-372`, `src/health.rs:553-600`), as phpMyAdmin's switch already does (`phpmyadmin_update/switch.rs:410-428`). Confirm the timing on the VM (batch 11). (A3-06)

## Batch 8 — HTTPS and local-domain lows (A4-04, A4-05, A4-06, A4-07)

1. `ensure_no_unmarked_certificate_references` (`src/local_https/mod.rs:1382-1446`): say in the message that the file blocks removal whether or not Apache loads it, or restrict the scan to files `httpd -S` reports as loaded. (A4-04)
2. `src/local_sites/mod.rs:198`: surface a damaged `local-https.json` in `SitesStatus.error` instead of reading it as "no certificate". (A4-05)
3. `src/local_sites/conf.rs:112-131` `with_include`: keep the Include line where it is when present; append only when absent. (A4-06)
4. A4-07: status line explains when `trusted_now` was read from another account's store (elevated with different credentials); document that the Apache service must run as LocalSystem or an administrator to read `server.key`; verify both on the VM (batch 11).

Tests: removal message test; sites status with a damaged HTTPS record carries `error`; `include_is_added_once_and_removed` extended with a moved Include line that stays put.

## Batch 9 — Desktop lows (A5-02, A5-03)

1. `src-tauri/src/settings_store.rs:10-17` `pointer_path`: without `APPDATA`, do not read or write a relative file; fall back to the default work root. (A5-02)
2. `src/cutover_wizard/lock.rs:121-128`: a lock whose PID is alive but whose executable is not this tool counts as stale (use `owned_process::executable_path_for_pid`, already shown in the lock panel). (A5-03)

Tests: `pointer_path` with `APPDATA` unset returns `None`/default; lock file naming PID 4 (System) is reported stale and breakable.

## Batch 10 — Release provenance and documentation (A6-02, A6-03, A6-04 Low)

1. `scripts/build-gui-release.ps1`: refuse a dirty working tree unless `-AllowDirty`; write `commit` and `dirty` into `release-hashes.json` from the same `git rev-parse` as `build.rs`. (A6-02)
2. README "Production access (CLI vs GUI)" table (`README.md:295-302`): wizard uses `--allow-production-cutover`; every component, HTTPS and domain command uses `--approve --confirm-root <folder>` plus `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`. (A6-03)
3. `docs/FEATURE_MATRIX.md:21`: retitle "v0.7.3 (current)" to the current version. (A6-04)
4. Update the audit document's status block and this plan's table.

Test: `tests/packaging_regression.ps1` extended so a dirty fixture tree is refused and the manifest carries `commit`.

## Batch 11 — Qualification on the VM (A6-01 Medium, closes PR-07)

Not code. After batches 1 to 10 and a clean `scripts\check.ps1 -IncludeUiSmoke`, build via `scripts\build-gui-release.ps1`, install the **MSI** on the disposable VM and run the PR-07 matrix from the 2026-11-11 audit: full and component upgrades, interrupted recovery, rollback after new writes, restore including accounts/grants, custom drive/folder, low space, locked files, competing local servers. Add the VM items named in this audit: A2-01 live-write effect, A3-06 probe timing, A4-07 service-account and alternate-credential status, real `httpd -S` on a service registered with non-default `-f`/`-d`, Defender's reaction to the hosts-file rename, the 1.0.3 open items (cutover checklist `NO_GO`, four skipped WordPress sites). Bring back `vm-logs/session-*.jsonl` and `reports\CutoverRehearsal-*\rehearsal-report.json`; record the artifact hashes they were produced with next to `release-hashes.json`. Consider wiring `-RealStackVendorRoot` into the release script on the machine that holds a vendor copy.

Done when: the matrix has run on a build that contains batches 1 to 10 with no new Blocker, and the evidence is in the repo or linked from the audit document.

## Order and estimate

| Order | Batch | Findings | Size |
| --- | --- | --- | --- |
| 1 | Rehearsal isolation | A2-01, A3-02 | 1 day |
| 2 | Extension repair journaled and serialized | A3-01, A5-01 | 1 day |
| 3 | Install binding for HTTPS/domains | A4-01, A4-02, A4-03 | half day |
| 4 | Stage marker, settings overlap | A1-01, A1-07 | half day |
| 5 | Pre-downtime gates | A2-02, A2-03, A2-04, A2-05 | 1 to 2 days |
| 6 | Backup truthfulness | A1-02, A1-03, A1-04, A1-05, A1-06, A1-08 | 1 to 2 days |
| 7 | Component polish | A3-03, A3-04, A3-05, A3-06 | half day |
| 8 | HTTPS/domain lows | A4-04, A4-05, A4-06, A4-07 | half day |
| 9 | Desktop lows | A5-02, A5-03 | quarter day |
| 10 | Release provenance and docs | A6-02, A6-03, A6-04 | quarter day |
| 11 | VM matrix | A6-01 (PR-07) | 1 day on the VM |

Batches 1 to 5 are the release blockers and the High/Medium core; 6 to 10 can ship in the same release if time allows, otherwise in the next one. Batch 11 gates the release either way.

## Status

Batches 1 to 10 were implemented on 2026-11-13 with regression tests (uncommitted in the working tree). Remaining: batch 11, the VM
matrix on the MSI, which can't be done from source. Verification notes and caveats are in "Implementation notes" below.

| ID | Severity | Batch | Status |
| --- | --- | --- | --- |
| A2-01 | HIGH | 1 | fixed, tested (2026-11-13) |
| A3-02 | MEDIUM | 1 | fixed, tested (2026-11-13) |
| A3-01 | MEDIUM | 2 | fixed, tested (2026-11-13) |
| A5-01 | MEDIUM | 2 | fixed, tested (2026-11-13) |
| A4-01 | MEDIUM | 3 | fixed, tested (2026-11-13) |
| A4-02 | LOW | 3 | fixed, tested (2026-11-13) |
| A4-03 | LOW | 3 | fixed, tested (2026-11-13) |
| A1-01 | MEDIUM | 4 | fixed, tested (2026-11-13) |
| A1-07 | LOW | 4 | fixed, tested (2026-11-13) |
| A2-02 | MEDIUM | 5 | fixed, tested (2026-11-13) |
| A2-03 | MEDIUM | 5 | fixed, tested (2026-11-13) |
| A2-04 | LOW | 5 | fixed, tested (2026-11-13) |
| A2-05 | LOW | 5 | fixed, tested (2026-11-13) |
| A1-02 | MEDIUM | 6 | fixed, tested (2026-11-13) |
| A1-03 | MEDIUM | 6 | fixed, tested (2026-11-13) |
| A1-04 | LOW | 6 | fixed, tested (2026-11-13) |
| A1-05 | LOW | 6 | fixed, tested (2026-11-13) |
| A1-06 | LOW | 6 | fixed, tested (2026-11-13) |
| A1-08 | LOW | 6 | fixed, tested (2026-11-13) |
| A3-03 | LOW | 7 | fixed, tested (2026-11-13) |
| A3-04 | LOW | 7 | fixed, tested (2026-11-13) |
| A3-05 | LOW | 7 | fixed, tested (2026-11-13) |
| A3-06 | LOW | 7 | fixed, tested (2026-11-13) |
| A4-04 | LOW | 8 | fixed, tested (2026-11-13) |
| A4-05 | LOW | 8 | fixed, tested (2026-11-13) |
| A4-06 | LOW | 8 | fixed, tested (2026-11-13) |
| A4-07 | LOW | 8 | fixed, tested (2026-11-13) |
| A5-02 | LOW | 9 | fixed, tested (2026-11-13) |
| A5-03 | LOW | 9 | fixed, tested (2026-11-13) |
| A6-02 | LOW | 10 | fixed, tested (2026-11-13) |
| A6-03 | LOW | 10 | fixed, tested (2026-11-13) |
| A6-04 | LOW | 10 | fixed, tested (2026-11-13) |
| A6-01 | MEDIUM | 11 | open (needs the VM) |

## Implementation notes (2026-11-13)

Deviations from the plan above, and what to know before the VM run:

- **A2-05** the Complete confirmation already existed in the app but said the opposite of the truth ("Rollback stays
  possible"); it now states that Rollback production is refused afterwards. Playwright test added.
- **A1-07** the settings store already refused an XAMPP folder overlapping the work folder on save, so the GUI settings path was
  covered. The gap was `run_stage` (and the CLI `stage`), which now take the production root and refuse before writing.
- **A1-03** the per-database estimate is twice the size of the database's folder in the data directory (not an
  `information_schema` query), checked before each export; a database that doesn't fit is recorded as a failed export, so
  the backup is partial and exports made so far are kept.
- **A1-01** a stage made by an older build has no completion marker and is treated as unfinished: stage again (the CLI
  replaces it without `--force`). An existing automatic-mode run re-stages on resume.
- **A2-02** automatic mode now also refuses settings in `php.ini`/`my.ini` that the new install's file lacks or spells
  differently, not only whole files. Expect it to refuse more often than before; Advanced mode is the route.
- **A2-03** data-format options that differ between production's `my.ini` and the new install's are refused before the stop
  (not carried over); update MariaDB on its own, or align the settings, to proceed.
- **A2-04** a database that didn't answer at baseline needs the same acknowledgement as a weak HTTP baseline (Advanced mode only).
- **A3-01** the safety copies of `php.ini`/`httpd-xampp.conf` are production snapshots (`production-snapshots\php-extensions-*`),
  not journal fields, and are kept after a successful change; the report names the folder.
- **A3-06** the post-switch website check retries up to 6 times, 2 seconds apart; a real regression now takes about 10 seconds
  longer to roll back.
- **A5-03** a lock whose PID now belongs to a program whose name doesn't start with `xampp-toolbox` is treated as stale; an
  unidentifiable live holder (a protected process) still counts as the holder.
- **A6-02** `build-gui-release.ps1` now refuses a dirty tree (any uncommitted or untracked file) unless `-AllowDirty`; commit the
  documentation and code changes first, then build. `release-hashes.json` records `commit` and `dirty`.
- **Environment.** The Playwright smoke suite must be started from a path with an uppercase drive letter (`D:\...`). From `d:\...`
  Vite serves modules under `/@fs/...`, the smoke test's second module instance doesn't share the operation lock, and the HTTPS
  "another mode's operation blocks Set up HTTPS" check fails with or without these changes.
- **Not verifiable from source** (VM batch): A2-01's live effect, A3-06 timing, A4-07 service account and alternate
  credentials, Defender and the hosts-file rename, real `httpd -S` with a non-default `-f`/`-d`.

## Follow-up: no more mode-hopping for what an upgrade would drop (2026-11-13)

Prompted by a VM run where the automatic upgrade refused with 5 files and 19 settings that the new install would drop.
Built as `src/carry_forward.rs` (plan, apply, decisions), a shared screen panel (`ui/src/carry.ts`) used by the automatic
upgrade and the wizard, and an upgrade-page option for sites that can't be checked automatically. See
[CUTOVER_WIZARD.md](../CUTOVER_WIZARD.md#carrying-settings-and-files-forward) for how it behaves and what is never carried.

- The comparison no longer lists `SSLSessionCache "shmcb:/xampp/..."` as a difference (the stock-root form after a
  `shmcb:` prefix wasn't folded).
- Automatic mode's refusals for dropped files and settings became decisions; its refusals for unreadable configs, the
  `my.ini` data-format options and a baseline nothing answered still stand.
- **Built in 1.0.11 (was "not built"):** failed database exports are decided on in automatic mode, where the preparation stopped (and on the Resume page). Every failed export is listed with its error; one that failed with table corruption can be repaired (administrator rights and the typed XAMPP folder, the server checked first) or left out of the backup (confirmed, recorded as a confirmed exclusion); anything else has to be fixed at its cause. Applying sets the export and the backup check to run again and resumes. `src/autopilot/failed_exports.rs`, `ui/src/failed-exports.ts`.
- **Known limit:** the downtime estimate is measured when the preview is first built and isn't re-measured after choices
  add content to it (a large carried folder makes it low).
- **Verify on the VM:** carry the 19 settings and 5 files from the VM's own report, promote, and confirm `httpd -t`
  passes, Apache starts, the carried alias and the extensions work. Directives that depend on a module the new `httpd.conf` doesn't
  load (a `Header` line without `mod_headers`) are not caught before the swap; the promote's `httpd -t` check rolls back.
- **Re-check (2026-11-13, after the feature landed):** the full gate passed (852 library tests, workspace clippy with
  warnings denied, UI typecheck, both audits, packaging regression, UI smoke). One gap in the new code was found and
  closed: a carried file or folder left the differences report, so the pre-downtime drift check could not see it change
  in production afterwards and the promote would have brought the stale copy. `carry_forward::stale_carried_content`
  now compares each carried item against production and the pre-stop check refuses with "(changed since it was
  carried)"; tested in `carry_forward` and `cutover_wizard::steps`. Also made the review page truthful for an item
  marked "leave" that was carried anyway because a virtual host needed it: it shows as carried.
