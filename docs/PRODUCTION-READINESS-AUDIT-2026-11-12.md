# Production readiness audit — 12 November 2026

Reviewed application: **XAMPP Toolbox 1.0.4**, repository HEAD **b214224** (`feature/gui-htdocs-reconcile-limits`), clean worktree at start.

## Use case and severity scale

The operator has unrestricted administrator access to their own Windows machine and is deliberately updating part or all of their XAMPP stack. Running tools, stopping services, elevating, editing hosts, installing certificates and replacing software are legitimate. This audit does not demand a multi-user permission model, resistance to a hostile local administrator, code signing (decided against on 2026-11-06), or support for portable/custom layouts.

The safety boundary that matters: an authorized action must operate on the intended install, preserve recoverable data, keep rehearsals away from live resources, and report what it actually verified.

- **CRITICAL:** plausible ordinary-use loss of the only recoverable copy of production data or configuration, or an unrecoverable broken stack, with no meaningful safeguard.
- **HIGH:** wrong-target mutation, unsafe rehearsal touching live resources, broken backup/rollback assurance, or a substantial outage risk in an advertised workflow. A retained copy or an unusual trigger keeps it below Critical.
- **MEDIUM:** bounded correctness, preservation, or truthfulness gaps whose impact needs extra conditions or operator action; missing qualification evidence.
- **LOW:** process, hardening, and polish items with no established immediate production failure.

## Method

Sequential single-area reviewers (never in parallel), each reporting into this file before the next started. Prior audits (`PRODUCTION-READINESS-AUDIT-2026-11-11.md`, `PASS6-FINDINGS-2026-11-05.md`, `PRODUCTION-LAUNCH-GATE.md`) were used as leads only; every finding below was re-verified against 1.0.4 source. The local gate (`scripts\check.ps1 -IncludeUiSmoke`) was run on this HEAD; its result is in the Validation section.

Areas, in order:

1. Backup, verification, staging, recovery copies and work-root safety
2. Full upgrade: cutover wizard, automatic mode, production config assembly, test stack isolation, services
3. Component modes: PHP-only, MariaDB-only, phpMyAdmin-only, release download/pinning
4. Local HTTPS, local domains, hosts file, Apache config transactions, elevation
5. Desktop (Tauri) and CLI entry points, job serialization, settings, diagnostics/secrets
6. Build, release, packaging, dependencies, test gate and documentation accuracy

---

## Audit status (Areas 1 to 3 written 2026-11-12; Areas 4 to 6 and the verdict written 2026-11-13)

**Done:** all six areas. Validation record (full local gate passed on b214224; dependency audits re-run on 2026-11-13, clean), Area 1 (backup/verify/stage/recovery copy), Area 2 (full upgrade path), Area 3 (component modes and release pinning), Area 4 (local HTTPS, local domains, hosts, config transactions, elevation), Area 5 (desktop and CLI entry points, jobs, settings, diagnostics), Area 6 (build, release, dependencies, gate, documentation). The consolidated ranked table and the release verdict are at the end of this document.

**Findings:** 0 Critical, 1 High, 10 Medium, 20 Low.

| ID | Severity | Title |
| --- | --- | --- |
| A2-01 | HIGH | Full-upgrade test stack keeps production `Alias`/log/PHP path settings pointing outside the XAMPP root (the PR-04 isolation checks were applied only to the PHP-only test instance) |
| A1-01 | MEDIUM | A stage interrupted by a crash or kill is accepted as a finished staged tree |
| A2-02 | MEDIUM | Automatic mode's refusal gate ignores apache/conf files and setting lines that exist only in production |
| A2-03 | MEDIUM | Vendor `my.ini` replaces production's; datadir-binding InnoDB options are not checked before downtime |
| A3-01 | MEDIUM | Post-switch "Repair and enable extensions" edits the live PHP folder, `php.ini` and `httpd-xampp.conf` outside the journal, non-atomically, with no `httpd -t` |
| A3-02 | MEDIUM | PHP test instance can still reach live resources through php.ini/Apache settings outside PR-04's lists |
| A1-02 | MEDIUM | Backup never confirms the dumped server belongs to the install it labels |
| A1-03 | MEDIUM | SQL-export space estimate ignores `--hex-blob` growth and is not rechecked between databases |
| A4-01 | MEDIUM | Library HTTPS apply and local-domain add/remove don't bind to the recorded install; the CLI can retarget a work folder at a second install |
| A5-01 | MEDIUM | PHP extension apply/repair run outside the app's job slot (no serialization, cancel, close guard or job log) |
| A6-01 | MEDIUM | The release gate never runs Apache, MariaDB or PHP; the VM matrix (PR-07) is still open |
| A1-04..08, A2-04..05, A3-03..06, A4-02..07, A5-02..03, A6-02..04 | LOW | See the area sections |

**Method used for Areas 4 to 6 (2026-11-13):** same brief as above, one area at a time in order, read-only, no vendor binaries run, no production folder touched; prior-audit fixes re-verified first (HTTPS #1-#22 and M6 for Area 4), then new issues; each area ends with `Confirmed sound` and `Not covered` lists.

**Fix plan:** [FIX-PLAN-AUDIT-2026-11-12.md](FIX-PLAN-AUDIT-2026-11-12.md) (eleven batches, status table). **Remediation status (2026-11-13):** all 31 code findings are fixed with regression tests in the working tree; only A6-01 (the VM matrix, PR-07) is open.

**Verdict:** see "Release verdict" at the end. In short: not releasable until A2-01 is fixed and the PR-07 VM matrix has been run on a build that includes the fixes; nothing found loses data or leaves a stack without a recovery path.

---

## Validation record (run on HEAD b214224, 2026-11-12)

`scripts\check.ps1 -IncludeUiSmoke` with `CARGO_TARGET_DIR=<repo>\target`, exit 0:

| Check | Result |
| --- | --- |
| Core-library tests | 806 passed, 0 failed, 10 ignored |
| Desktop-library tests | 31 passed |
| Integration/CLI suites | all passed (real-vendor `real_stack` remains opt-in, not run) |
| Clippy, all targets, warnings denied | passed |
| TypeScript/Vite build | passed |
| `npm audit --audit-level=moderate` | 0 vulnerabilities |
| `cargo audit` (windows x86_64) | 0 vulnerabilities; 6 allowed warnings (unmaintained `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`; unsound `glib` iterator; `rustix` xattr) — none on a Windows runtime path |
| Packaging regression | passed |
| Playwright UI smoke | all passed |

Not run in this audit: any vendor binary (Apache/MariaDB/PHP), any VM install of the MSI, the PHP protocol fixture. All findings below are source-traced unless marked otherwise.

---

### Area 1 — Backup, verification, staging, recovery copies, work-root safety

Reviewed `src/backup.rs`, `verify.rs`, `file_inventory.rs`, `hash.rs`, `stage.rs`, `release.rs`, `production_backup.rs`, `recovery_copy.rs`, `safety_io.rs`, `work_root_guard.rs`, `disk.rs`, `manifest.rs`, `discover.rs` (database listing), `install_registry.rs`, `test_db.rs`, the relevant parts of `jobs.rs` (mysqldump, robocopy, download), the consumers in `main.rs`, `src-tauri/src/commands.rs`, `recovery_copy_commands.rs`, `autopilot/executor.rs`, `cutover.rs`, `cutover_wizard/steps.rs`, `prepare.rs`, and the three integration test files. Overall this area is in good shape: the PR-01 remediation holds end to end (quick check compares path/size/mtime and rehashes anything changed, cache version bumped, CLI and GUI explicit Verify hash everything, test-DB import hashes the stream it feeds the client, site copies are checked against the inventory), PR-05 holds (regex-anchored error code in `repair.rs:45`), the recovery copy cannot be pointed at production by its own configuration, and no error path deletes a copy it did not create. The remaining findings are bounded: a crash-interrupted stage is indistinguishable from a finished one, the backup never confirms which server it dumped, and the SQL-export space estimate has no mid-run re-check. No Critical or High issues found.

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A1-01 | MEDIUM | A stage interrupted by a crash or kill is accepted as a finished staged tree | Traced |
| A1-02 | MEDIUM | Backup never confirms the dumped server belongs to the install it labels | Suspected |
| A1-03 | MEDIUM | SQL-export space estimate ignores `--hex-blob` growth and is never re-checked between databases | Suspected |
| A1-04 | LOW | Quick-check refusal reason is discarded from the verify report | Traced |
| A1-05 | LOW | PreferPointer fallback silently skips unreadable manifests and can name an older backup "latest" | Traced |
| A1-06 | LOW | A damaged `rollback-recovery.json` reads as "no rollback recorded" | Traced |
| A1-07 | LOW | Work root inside the XAMPP root is only refused per operation; Stage has no production root to check against | Traced (core) / Suspected (GUI settings) |
| A1-08 | LOW | "COMPLETE BACKUP VERIFIED" does not disclose that exports and the file copy are taken hot | Traced |

#### A1-01 — MEDIUM: a stage interrupted by a crash or kill is accepted as a finished staged tree

**Code:** `src/stage.rs:65-70` (refuse when `stage_parent` exists unless `--force`), `src/stage.rs:240-246` (partial tree removed only when `extract_zip` returns `Err`), `src/stage.rs:464-475` (stage report written only on success, consulted nowhere), `src/cutover.rs:249-260` and `:397-410` (gates check `staged.is_dir()` and `php/php.exe` only), `src/cutover_wizard/steps.rs:557-560` (assembly preview requires only `is_dir()`), `src/autopilot/executor.rs:704-706`.

**What happens:** Cancel and extraction errors clean up, but a process kill, GUI close, AV termination or reboot during the one-to-two-minute extraction leaves `staged/xampp-<ver>/xampp` half-populated. Nothing marks completion. `stage` then refuses with "already exists (pass --force)", which reads as "already staged"; the gates pass once `php/php.exe` exists (entries after `php/` in the archive, such as `phpMyAdmin`, `sendmail`, `tomcat`, `xampp-control.exe`, may be absent); the assembly preview copies the truncated tree and promote would install it.

**Why MEDIUM:** rollback keeps the old install and the trigger is unusual, but an advertised workflow can carry an incomplete vendor tree into production with every gate green.

**Fix:** write a completion marker (archive SHA-256 plus entry count) at the end of `replace_stage`; have `staged_xampp_root` consumers (gates, assembly preview, autopilot `still_valid`) require it; let `run_stage` replace an unmarked tree without `--force`.

**Regression test:** create `staged/xampp-9.9.9/xampp/php/php.exe` with no marker; assert `run_gates_scoped` reports a Blocker, `run_assembly_preview` refuses, and `run_stage` without `force` re-extracts.

#### A1-02 — MEDIUM: backup never confirms the dumped server belongs to the install it labels

**Code:** `src/backup.rs:339-421` (`export_databases`), `src/jobs.rs:804-841` (`mysqldump_database_from` via `configure_client`), `src/production_endpoints.rs:340` (endpoint from the install's `my.ini`). Contrast `src/cutover_wizard/repair.rs:270` and `src/recovery_copy.rs:229-241`, which check `@@datadir` before trusting a listener.

**What happens:** the backup connects to whatever answers the port in `mysql\bin\my.ini`. If the install's MariaDB is stopped and another server with the same root credentials listens there (a second XAMPP copy started by hand with the stock empty root password is the realistic case), `SHOW DATABASES` and every dump come from that server, yet the manifest records `xampp_root: D:\xampp` and verify reports "COMPLETE BACKUP VERIFIED". A promote still uses the cold datadir snapshot, so production is not harmed, but the SQL "recoverable copy" is of the wrong data.

**Why MEDIUM:** needs a colliding server with matching credentials; bounded by the cold snapshot path; still a truthfulness gap in the artifact the operator keeps.

**Fix:** before listing, run `SELECT @@datadir, @@port` through the same endpoint and refuse unless `@@datadir` resolves to the install's `mysql\data` (or the `my.ini` datadir), reusing the repair step's helper; record the reported datadir in the manifest.

**Regression test:** unit test of the comparison helper with the install's datadir, a sibling install's datadir and a forward-slash/trailing-slash variant.

#### A1-03 — MEDIUM: SQL-export space estimate ignores `--hex-blob` growth and is never re-checked between databases

**Code:** `src/backup.rs:172-190` (`backup_bytes_needed`: exports estimated as `mysql\data` size), `:195-220` (one check before anything is written), `src/jobs.rs:837` (`--hex-blob`). Contrast `src/recovery_copy.rs:328-332`, which re-checks free space before each database.

**What happens:** text dumps of blob-heavy tables are about twice the on-disk size under `--hex-blob`, and the datadir estimate carries little slack (XAMPP's redo log is 5 MB). On a work folder sharing the live install's drive, a multi-GB blob database can push the drive past the 1 GiB margin mid-run. mysqldump then fails and its `.partial` is removed, but while it runs the live MariaDB and Apache on the same drive can hit write failures; no check runs between databases, so a nearly full drive is held for the whole export.

**Why MEDIUM:** needs a large blob database plus a tight shared drive; the dump itself fails safe.

**Fix:** estimate per database from `information_schema.TABLES` (`DATA_LENGTH`, doubling blob columns or simply ×2), and re-check `free_space` before each `mysqldump` as the recovery copy's export does, refusing with "exports so far are kept".

**Regression test:** unit test of a per-database estimator and of the per-step check refusing when free space drops below estimate plus margin after the first export.

#### A1-04 — LOW: quick-check refusal reason is discarded from the verify report

**Code:** `src/verify.rs:485-497` (`quick_files_check(...).is_err()` returns `false`), `:531-535` (generic error text).

**What happens:** the quick check produces precise messages ("backup content changed: htdocs\x (size)", "3 file(s) missing since the last full verification") that the report replaces with "file-copy integrity could not be established: missing inventory (legacy backup), unreadable/changed files, missing log, or failed copy". The refusal is correct; the operator cannot see which file, and may take a new backup instead of investigating storage.

**Fix:** push the quick-check (and full inventory) error string into `errors`.

**Regression test:** truncate one backed-up file after a full verify; assert `verify_backup(...).errors` names that path.

#### A1-05 — LOW: PreferPointer fallback silently skips unreadable manifests and can name an older backup "latest"

**Code:** `src/backup.rs:599-624` (`BackupManifest::load(p).is_ok_and(...)` filter), used by CLI `verify` (`src/main.rs:1060-1064`), GUI "latest backup path" (`src-tauri/src/commands.rs:742`) and the compare report (`src/prepare.rs:177-181`).

**What happens:** with the pointer missing or stale and two backup folders where the newest manifest is damaged, the older complete one is returned as the latest with no mention of the damaged one. Stage, gates and promote use `PointerOnly` and are unaffected.

**Fix:** treat an unreadable manifest under `backups/` as a resolution error ("`<dir>` has a damaged manifest; name a backup explicitly").

**Regression test:** two folders, newest with truncated JSON, no pointer; assert `latest_backup_dir` returns `Err`, not the older folder.

#### A1-06 — LOW: a damaged `rollback-recovery.json` reads as "no rollback recorded"

**Code:** `src/cutover_wizard/steps.rs:2175-2181` (`.ok()?` on read and parse), surfaced by `src/recovery_copy.rs:91-108` (`recorded_from: None`) and `resolve_source` (`:447-462`, "no rollback is recorded ... name the moved-aside folder with --from").

**What happens:** the recovery-copy page, the feature that exists to get data back after a rollback, shows nothing to recover when the journal is corrupt, although the displaced folder is still on disk. The recovery copy's own `source.json` (`:183-208`) handles the same case properly by refusing with a message.

**Fix:** return a tri-state from `rolled_back_displaced` (none / damaged / recorded) and show "the rollback record is damaged; name the moved-aside folder" in the overview.

**Regression test:** write invalid JSON to `cutover-wizard/rollback-recovery.json`; assert `overview(...).unusable` or an equivalent field names the damaged record.

#### A1-07 — LOW: work root inside the XAMPP root is only refused per operation; Stage has no production root to check against

**Code:** `src/safety_io.rs:113-120` (`separate`) is called by backup (`src/backup.rs:45`), audit, isolate and the wizard, but `run_stage` (`src/stage.rs:39-62`) and `pin_release` know no production root; no `separate`/`paths_must_not_overlap` call exists under `src-tauri/src` at settings time (the autopilot validates in `src/autopilot/prepare.rs:204-217`).

**What happens:** a work folder chosen under `D:\xampp` (including under `htdocs`) gets `staged\`, `reports\` and a 200 MB vendor tree written into the live install; the next file backup then refuses with the overlap message, so nothing proceeds, but the live tree has been polluted and, under `htdocs`, served by Apache.

**Fix:** validate overlap once when the work root or XAMPP root setting is saved (GUI) and in `run_stage` when a production root is known.

**Regression test:** settings command with work root under the XAMPP root is refused.

#### A1-08 — LOW: "COMPLETE BACKUP VERIFIED" does not disclose that exports and the file copy are taken hot

**Code:** `src/jobs.rs:829-841` (`--single-transaction`, no lock), `src/backup.rs:423-457` (robocopy of a running install), `src/verify.rs:538-552` (summary strings), `src/manifest.rs:534-539` (notes).

**What happens:** `--single-transaction` gives a consistent snapshot for InnoDB only; MyISAM/Aria tables (and the `mysql` schema itself) are dumped while writes continue, and `htdocs` is copied while Apache serves it. The inventory proves the copy is self-consistent, not that it equals the source at one instant. The full upgrade covers data with the cold snapshot, so this only affects the standalone backup as a restore artifact.

**Fix:** add a manifest note and a line in the verify summary/docs ("exports taken while the server ran; non-InnoDB tables are not point-in-time consistent"), or offer a stop-services variant for the standalone backup.

**Regression test:** none needed beyond asserting the note is present in `build_manifest`.

#### Confirmed sound
- PR-01: `quick_files_check` refuses missing, new, resized or unreadable files and rehashes any whose mtime changed; `VERIFY_CACHE_VERSION` 2 invalidates old caches; the cache is written only after a full pass and never on the quick path; CLI `verify` defaults to full (`--quick` opts out) and the GUI Verify button calls `verify_backup_full`; routine checks (`backup_still_verified`, stage, gates, wizard, autopilot resume) quick-check and also re-hash every SQL export.
- Consumption: `import_backup_sql` hashes the stream fed to the client and drops the partial database on mismatch; `verify_site_copy` is reachable only after `VerifyBackup`, which requires a schema-1 inventory, so the "tiered/absent inventory" gap is unreachable for backups (tiered inventories exist only for cold snapshots).
- PR-05: `repair.rs:45` anchors on `error ... 1932`, with negative tests for byte counts, hashes and paths.
- mysqldump: `--routines --triggers --events --hex-blob`, `mysql` schema included and its absence from the listing refused, dump to `.partial`, "-- Dump completed" trailer required, a failed retry never removes an earlier good export, unsafe names recorded as failed exports (not dropped).
- Robocopy: unreadable summary and any failed file block; full-depth junction scan and non-default in-install datadir refuse the file copy.
- Capacity: backup, stage, recovery copy and its export all refuse when free space is unreadable; stage never removes the old tree or isolate backup before the capacity check passes.
- Stage: SHA-256 pinned (built-in seed or `known-releases.json`) and checked before any removal or extraction, also for a user-supplied archive; path traversal and zip-bomb limits; download via `.part` with a size cap; a damaged pin file is never overwritten.
- Recovery copy: `my.ini` generated from scratch with every path checked inside the copy, loopback bind, `--defaults-file` first, clients bound to the recorded port and never the ini, `@@datadir` confirmed before export and stop, source must be stopped and non-overlapping, `.isl`/`.sym`/links refused on copy and every start, built in `.partial` and published by rename, an unrecorded copy refused until removed.
- Integrity of records: manifests, pointers, inventories, caches, snapshots and pins are written atomically; a damaged manifest, recovery `source.json`, snapshot manifest (per-file SHA-256) or pin file refuses; a damaged pointer is treated as absent (PointerOnly consumers then refuse); a damaged verify cache forces a full verification.
- Latest pointer: written only for full-scope backups, for partial ones only with explicit `allow_partial`; `run_backup` deletes only the folder it just created and clears only a pointer naming it.
- Locks: production and work mutexes, autopilot/wizard lock cross-check, foreign-PID refusal on break.

#### Not covered
- Real mysqldump behaviour (dump size versus datadir, trailer presence when an option file disables comments) and real robocopy on a live tree.
- Whether MariaDB starts the recovery copy with every carried data-format option (needs vendor binaries).
- Behaviour of a Windows process kill mid-extraction (A1-01 trigger) and GUI settings validation at runtime.
- Quick-check runtime on very large inventories (the inventory JSON is re-read whole on each routine check).

---

### Area 2 — Full upgrade: cutover wizard, automatic mode, assembly, test-stack isolation, services

I traced the full-upgrade path end to end at HEAD b214224: wizard dispatch and gates (`src/cutover_wizard/steps.rs`, `session.rs`, `maintenance.rs`, `lock.rs`), the stop → cold snapshot → rename → mirror promote sequence and its marker/journal recovery, rollback and finalize, the automatic mode driver (`src/autopilot/cutover.rs`, `executor.rs`, `prepare.rs`, `preflight.rs`), production config rewriting and the differences gate (`production_config.rs`, `path_rewrite.rs`, `config_diff.rs`), the isolated test stack (`isolate.rs`, `apache_smoke.rs`, `test_db.rs`), WordPress rehearsal writes, health baseline/recheck, service identification, and the Tauri password plumbing; I ran the unit suites behind those modules (73 pass). The swap itself is well engineered: rename-based with the old tree retained, a durable incomplete marker written before the rename, idempotent rollback journal, services resolved by executable path with pending states failing closed, and the 1.0.3/PR-02/PR-03/PR-06 fixes hold. The real gaps are at the edges: the full-upgrade test stack never got the PR-04 class of isolation checks (production `httpd-xampp.conf`/`php.ini` are overlaid onto it with only known roots rewritten), the automatic mode's "refuse what would be lost" gate skips whole classes of config it displays, and datadir-binding `my.ini` options are dropped without a pre-stop check.

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A2-01 | HIGH | Full-upgrade test stack keeps production `Alias`/log/PHP path settings that point outside the XAMPP root (PR-04 not applied here) | Traced |
| A2-02 | MEDIUM | Automatic mode's refusal gate ignores apache/conf files and directive/setting lines that exist only in production | Traced |
| A2-03 | MEDIUM | Vendor `my.ini` replaces production's; datadir-binding InnoDB options are neither carried nor checked before downtime | Suspected |
| A2-04 | LOW | A baseline with MariaDB not responding but HTTP fine makes the post-cutover DB check vacuous | Traced |
| A2-05 | LOW | Advanced-mode `Complete` closes the rollback window with no confirmation dialog | Traced |

#### A2-01 — HIGH: full-upgrade test stack keeps production `Alias`/log/PHP path settings that point outside the XAMPP root

**Code:** `src/isolate.rs:320` (`overlay_production_apache_php_configs` copies production `php\php.ini` and `apache\conf\extra\httpd-xampp.conf` into the stage), `:337` (`rewrite_xampp_paths` rewrites only known roots), `:208`–`:250` (`run_validate` checks only `foreign_root_references`), `src/apache_smoke.rs:26` (`staged_apache` checks only the Listen line before `start_test_apache` :212 / `apache_smoke_test` :95). Compare the PR-04 fix in `src/php_update/test_instance.rs:245` (`isolation_problems`) and `:413` (`PHP_PATH_SETTINGS`), which `isolate.rs` never calls.

**What happens:** An operator whose production `httpd-xampp.conf` has `Alias /projects "E:/projects"` (or `ErrorLog`/`CustomLog`/`LoadFile`/`PHPIniDir` outside XAMPP), or whose `php.ini` sets `session.save_path`, `error_log`, `upload_tmp_dir`, `sys_temp_dir` or `auto_prepend_file` to a folder outside any known root, runs preparation. Isolate rewrites nothing for those values, validate passes, and the "try your sites" test Apache/PHP on 8080 serves and writes to the live folder, shares production's session store, appends to production's log, or executes production's prepend file. The DocumentRoot check only covers DocumentRoot.

**Why it matters:** This is the "unsafe rehearsal touching live resources" boundary; the prior audit rated the identical defect HIGH for the PHP test instance and fixed it there only. Trigger needs an operator customization, which keeps it below Critical.

**Fix:** Reuse `test_instance::isolation_problems` (or extract it) in `run_isolate`/`run_validate` against the stage with `allowed = ["127.0.0.1:8080"]`, and check `PHP_PATH_SETTINGS` in the overlaid `php.ini`; refuse before `start_test_apache`/smoke spawn.

**Regression test:** stage fixture with `Alias /x "<temp-outside>/live"` in `httpd-xampp.conf` and `session.save_path="<temp-outside>/sess"` in `php.ini`; `run_validate` must fail naming both; `start_test_apache` must refuse before spawning.

#### A2-02 — MEDIUM: automatic mode's refusal gate ignores apache/conf files and directive/setting lines that exist only in production

**Code:** `src/autopilot/cutover.rs:759`–`:845` (`check_ready` refuses only `files_not_compared`, `content_only_in_current`, `files_differing`); `src/config_diff.rs:195`–`:260` (`files_only_in_current` and `files[].only_in_current` are separate lists; `apache\conf` is excluded from content scanning by `COVERED_FOLDERS` :367); `src/health.rs:522` (`apache_config_files_to_scan` reads only `httpd.conf` and `httpd-vhosts.conf`).

**What happens:** Production has `apache/conf/extra/httpd-mysites.conf` included from `httpd.conf` (or `LoadModule`/`Include` lines added to `httpd.conf`, `extension=intl`/`memory_limit` in `php.ini`, `max_allowed_packet` in `my.ini`). The report lists them, the UI shows them under "Settings in your current files…", but `check_ready` lets the automatic upgrade proceed. After the swap the vendor `httpd.conf` has no Include and the file is gone; sites defined there stop answering, and because health probes derive vhost names only from `httpd.conf`/`httpd-vhosts.conf` they may not be probed, so HealthCheck passes and the run reports Completed.

**Why it matters:** The mode's own contract (comment at :785) is that nobody reviews differences, so anything left only in the rollback folder refuses; this class is exactly that and is a plausible ordinary customization. The old tree is retained until finalize, so recoverable → MEDIUM.

**Fix:** In `check_ready`, also refuse when `files_only_in_current` is non-empty or any `files[]` entry has `only_in_current`/`changed` (same "use Advanced mode" wording); have `vhost_server_names` follow `Include` lines so sites in custom confs are probed.

**Regression test:** extend `tests/autopilot_cutover_integration.rs`: production-only `apache/conf/extra/httpd-mysites.conf` plus an `Include` line in `httpd.conf`; `start_cutover` must refuse with "Nothing was stopped".

#### A2-03 — MEDIUM: vendor `my.ini` replaces production's; datadir-binding InnoDB options are neither carried nor checked before downtime

**Code:** `src/production_config.rs:27`–`:62` (`write_production_configs` writes the pristine vendor `my.ini`, only paths/ports rewritten); `src/config_diff.rs:20` (`CARRIED_OVER` is vhosts + phpMyAdmin only); `src/cutover_wizard/steps.rs:2276` (`check_before_stop` has no data-format check); contrast `src/recovery_copy.rs:30`–`:37` (`DATA_FORMAT_OPTIONS`: `innodb_page_size`, `innodb_data_file_path`, `innodb_undo_tablespaces`, `lower_case_table_names`, …) which the recovery copy carries because "a server started without them can refuse the data".

**What happens:** Production `my.ini` sets e.g. `innodb_page_size=32K` or a multi-file `innodb_data_file_path`. The preview's `my.ini` is vendor default; the differences report lists it as a changed setting (not refused in automatic mode, see A2-02). After the swap the cold snapshot is restored and `StartProductionServices` fails (MariaDB refuses the data files) → NeedsRollback → automatic rollback (or manual in Advanced). Downtime plus a failed window; no data loss.

**Why it matters:** Substantial outage risk discovered after the point of no return rather than before stopping, when the tool already knows which options bind the data files. Suspected: the vendor refusal was not exercised here.

**Fix:** In `check_before_stop` (and autopilot `check_ready`), compare `DATA_FORMAT_OPTIONS` between production `my.ini` and the preview `my.ini`; refuse on mismatch, or carry those options into the preview `[mysqld]`.

**Regression test:** fixture with `innodb_page_size=32K` in production `my.ini`; `StopProductionServices` (live) must refuse with "Nothing was stopped".

#### A2-04 — LOW: a baseline with MariaDB not responding but HTTP fine makes the post-cutover DB check vacuous

**Code:** `src/cutover_wizard/steps.rs:2421` (`weak_baseline_blocker` returns `None` unless `health_baseline_weak`), `src/health.rs:1004` (`regressions_db` only when baseline responded), `:889` (`capture_with`).

**What happens:** The baseline TCP probe to MariaDB fails (bind-address on a non-loopback interface, firewall, probe timeout under load) while site URLs answer. `health_baseline_db_ok=false`, `health_baseline_weak=false`, nothing blocks. After the swap, a MariaDB that comes up but refuses connections is not a regression; the only guard is `sc query` RUNNING in Start. Health reports "MariaDB not responding (was not responding before either)" and Complete accepts.

**Fix:** Treat `!db.responding` at baseline as a blocker needing acknowledgement, like a weak HTTP baseline.

**Regression test:** session with `health_baseline_db_ok=false, health_baseline_weak=false`; `check_before_stop` must refuse.

#### A2-05 — LOW: Advanced-mode `Complete` closes the rollback window with no confirmation dialog

**Code:** `ui/src/main.ts:2085`–`:2100` (`confirmStepRun` only prompts for `touches_production` steps; `Complete` is not one), `src/cutover_wizard/steps.rs:364`–`:372` (sets `accepted_at`), `:2011` (rollback then refused). The step title (`session.rs:99`) does say "no rollback afterwards".

**What happens:** The operator clicking "Run current step" through the sequence hits Complete right after HealthCheck; `accepted_at` is set and `Rollback production` is refused thereafter, with "restore from a backup" as the only path. The automatic mode, by contrast, keeps rollback open until an explicit Finalize with a typed path.

**Fix:** Prompt for Complete in Advanced mode (same `confirmApply` wording as production steps) and show the acceptance consequence in the dialog.

**Regression test:** Playwright: running Complete shows a confirmation naming the rollback window.

#### Confirmed sound

- Promote: `rename(prod→rollback)` is all-or-nothing; the incomplete marker is written before the rename and removed only after both mirrors; a crash at any point leaves marker or `promote_live_completed` and `recovery_pending`/`point_of_no_return_passed` detect it from disk; `promote_finished_unrecorded` closes the gap after the marker is removed. The old tree is never deleted before `finalize`, which needs Completed state, a matching session with `promote_live_completed`, a typed production path, `is_probable_xampp`, and renames to `DELETING_` before `remove_dir_all`.
- Rollback: journal records the displaced destination and the rollback tree's directory id before any rename; retry after a crash between the two renames resumes correctly; identity re-verified after restore; displaced new tree kept; `accepted_at` blocks rollback over later writes; wizard rollback is reconciled into the automatic run.
- Cold snapshot: taken only after a verified STOPPED service, port free and no mysqld from production/work root; completion record binds session, stop timestamp and a file inventory re-verified against production at promote (refuses newer writes); series change requires a verified clean-shutdown proof.
- Services: resolved by exact normalized image path (`find_owned_service`), ambiguity/zero fail closed; pending/paused states refuse in `capture` and `programs_not_stopped_by_services`; `sc` exit accepted only with `wait_for_service_state` confirming the numeric STATE field; start types are never changed so none need restoring; previously stopped services stay stopped on rollback.
- Test stack: MariaDB uses a generated `my-test.ini` with datadir under the work root, 3307, loopback, owned-process identity checked before any SQL; phpMyAdmin wrapper forces 127.0.0.1:3307; smoke test refuses an outside DocumentRoot before spawning; WordPress rehearsal writes only to `stage/htdocs/<site>` with `confined_path_defines` and the test DB; production htdocs resync `/MIR` at promote purges any test-site copy from the preview.
- Production config: stock `/xampp` quoted forms, drive-relative `\xampp` forms, `${SRVROOT}` via `Define`, isolate Listen/ServerName/bind-address/3307 leftovers are all reversed and re-checked by `ensure_production_configs` at preview and promote and by `production_root_config_problems` at Validate; ports mismatch refused before stop; folder fingerprints (PR-06) invalidate review; `ensure_production_matches_preview` runs before stop and in `check_ready`.
- Automatic mode: every mutation goes through the same `run_step_locked` as the wizard, so wizard gates apply; rehearsal runs with no authorization and cannot claim the install; lock is a PID file with stale detection; cancel ignored past the point of no return; failure before the swap restarts only the originally running services.
- db_password: `cutover_wizard_run_current`, `run_step_forced`, `rollback_production`, `check_repair_target` all resolve it; the password-less `wizard_ctx` is used only by `list_steps`; autopilot prepare/recover/accept paths that pass `None` run no step that needs it.

#### Not covered

- Real `httpd -t`, Apache/MariaDB start on a promoted tree, `mariadb-upgrade`, and the A2-03 refusal are vendor-binary/VM checks (`tests/real_stack.rs` covers only export/import on a copied MariaDB, not the swap).
- `sc.exe` behaviour (1061/1062 edge codes, slow STOP_PENDING) and robocopy `/MIR` ACL preservation need a VM.
- A2-01's live-write effect (session sharing, log append) requires running the staged Apache with such a config.

---

### Area 3 — Component modes: PHP-only, MariaDB-only, phpMyAdmin-only, release download and pinning

I traced the three component switch paths end to end (prepare → switch → verify → rollback/finalize, plus the journals, Tauri wrappers and CLI exits), the PHP test-instance isolation added for PR-04, MariaDB rehearsal/`my.ini` retargeting/tablespace repair, the phpMyAdmin storage PHP helpers, and the four release feeds/pinning paths (`release.rs`/`release_discovery.rs`, `php_update::release`, `mariadb_update::release`, `phpmyadmin_update::artifact`), `update_check.rs` and `jobs::download_file`. I ran `cargo test -p xampp-toolbox --lib php_update::` (91 passed). Overall the component modes are in good shape: every swap keeps the previous folder until an authorized finalize, MariaDB never upgrades the original datadir in place, rollback paths verify binary identity and restore the exact config, rehearsals are isolated by retargeted configs and server-identity checks, and component release hashes come from vendor-published values cross-checked against a second vendor file. No Critical or High finding. The notable gap is the post-switch "Repair and enable extensions" action, which edits the live PHP folder, `php.ini` and `httpd-xampp.conf` outside the journal, non-atomically, with line-ending rewriting and no config test; plus a residual set of test-instance paths that PR-04's allowlists do not cover.

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A3-01 | MEDIUM | Post-switch extension repair rewrites the live PHP folder, `php.ini` (CRLF→LF, non-atomic, no backup) and `httpd-xampp.conf` outside the journal and without `httpd -t` | Traced |
| A3-02 | MEDIUM | PHP test instance still reaches outside the copy through php.ini/Apache settings not in PR-04's lists (`include_path`, `sendmail_path`, `opcache.file_cache`, xdebug/mail/soap paths; `RewriteMap prg:`, `ProxyPass`, `Action`) | Traced (lists); effect not exercised |
| A3-03 | LOW | "Failed and NOT rolled back" outcomes (CLI for PHP and MariaDB; MariaDB GUI) do not say whether the service is stopped | Traced |
| A3-04 | LOW | Full-XAMPP release pin is trust-on-first-download; the GUI prompt and CLI output do not say so plainly | Traced |
| A3-05 | LOW | PHP/MariaDB pin files are silently replaced when damaged (`load_pinned` swallows parse errors) | Traced |
| A3-06 | LOW | PHP/MariaDB post-switch HTTP checks run once with no retry; a slow listener bind triggers a needless auto-rollback (second outage) | Suspected |

#### A3-01 — MEDIUM: post-switch extension repair mutates the live install outside the journal

Code: `src/php_update/extensions.rs:180-209` (`apply_extensions`: `std::fs::write` of the live `php.ini`, always, no backup), `:211-243` (`uncomment_extension` rebuilds the file with `lines().join("\n")`, so a CRLF `php.ini` becomes LF), `src/php_update/extension_repair.rs:197-331` (copies ext DLLs and "runtime" DLLs into `new_php`, then `apply_extensions`, then `apache_php_preload::apply(xampp_root)` on the live `httpd-xampp.conf`), `src-tauri/src/php_update_commands.rs:316-333, 336-360` (`new_php_root` = live `<root>\php`), `ui/src/php-update.ts:917-932` (offered on the finish page once `step == switched`).

What happens: after a successful switch the operator ticks extensions and types the folder. The tool copies DLLs into the folder Apache is currently running from (a copy over a loaded DLL fails with a sharing violation part-way), rewrites production `php.ini` with a truncate-and-write and changed line endings, edits `httpd-xampp.conf`, and reports "Enabled: …" with only a "Restart Apache when done" note. Nothing runs `httpd -t` or `php -v` on the result, nothing is recorded in the switch journal, and `finalize` still verifies only `php.exe`'s hash before deleting `php-previous-*`.

Why MEDIUM: a crash mid-write or a bad extension line leaves the live install unable to start cleanly on the next restart; recovery exists (the retained previous PHP via `php rollback`, until finalize), so not High.

Fix: route this through the PHP preparation (edit the prepared copy, re-run the CLI/Apache tests, then switch), or at minimum back up `php.ini`/`httpd-xampp.conf` into the journal, write atomically preserving line endings, refuse while the journal is `Switched`-but-unfinalized unless re-verified, and run `httpd -t` plus `php -v` before reporting success.

Regression test: `apply_extensions` on a CRLF `php.ini` keeps CRLF and leaves the original intact on a simulated write failure; repair on a journal in `Switched` either re-verifies with `httpd -t` or refuses.

#### A3-02 — MEDIUM: PR-04 holds for its lists, but the test instance can still reach live resources through settings outside them

Code: `src/php_update/test_instance.rs:245-410` (`isolation_problems` checks DocumentRoot/Alias*/logs/LoadModule/LoadFile/PHPIniDir/Listen/Include and `php_value`/`php_admin_value` for `PHP_PATH_SETTINGS` only, `:413-421`), `src/php_update/prepare.rs:695-764` (`test_ini` overrides only `extension_dir`, `error_log`, `session.save_path`, `upload_tmp_dir`, `sys_temp_dir` and empties prepend/append; everything else is only rewritten when it names the source install).

What happens: an absolute path outside the install survives into the copy's `php.ini` or Apache config: `include_path` to a shared library folder (live code executed), `sendmail_path` to an external relay (real mail sent from a "test"), `opcache.file_cache`, `xdebug.log`/`xdebug.output_dir`, `mail.log`, `soap.wsdl_cache_dir` (live files written); in Apache, `RewriteMap x prg:…`, `Action`/`ScriptInterpreterSource`, and `ProxyPass … fcgi://127.0.0.1:9000` (requests handed to a live PHP-FPM/php-cgi) are not inspected. `<VirtualHost>` DocumentRoot/Alias and Include globs are covered (directive walk is per line; wildcard folders refuse). The rewrite only moves references to the source install.

Why MEDIUM: needs a non-stock configuration; stock XAMPP paths are all rewritten or overridden.

Fix: add the php.ini write/execute keys to `test_ini` overrides (force `sendmail_path`, `opcache.file_cache`, xdebug/mail/soap paths into the copy or empty) and make `isolation_problems` refuse `RewriteMap prg:`, `ProxyPass`/`ProxyPassMatch`, `Action`, `ScriptInterpreterSource`, `FcgidWrapper`, and `php_value include_path`/`sendmail_path` outside the copy.

Regression test: extend `external_aliases_roots_logs_and_modules_refuse_the_instance` and `the_copys_php_ini_runs_no_bootstrap_and_writes_only_inside_the_copy` with each of these keys pointing at a sibling sentinel folder.

#### A3-03 — LOW: "not rolled back" outcomes omit the service state

Code: `src/main.rs:1645-1648, 2286-2290` (prints the reason only), `src/mariadb_update/switch.rs:797-806` (`NeedsRollback { reason }` without `with_server_state` when auto-rollback is off), `ui/src/mariadb-update.ts:588-590, 445`.

What happens: with `--no-auto-rollback` (or the GUI toggle) a failure after the stop ends with "Failed and NOT rolled back: …" while MariaDB/Apache is down; only a *failed* rollback appends "MariaDB is stopped, so sites are down". The PHP GUI finish page states Apache is stopped; the PHP/MariaDB CLI and the MariaDB GUI do not.

Fix: apply `with_server_state` to every non-`Switched` outcome and print it in the CLI. Test: `needs_rollback_outcomes_say_whether_the_server_is_running`.

#### A3-04 — LOW: XAMPP full-release pin is TOFU and only half-disclosed

Code: `src/release_discovery.rs:160-223` (SHA-256 computed from the download; cross-check is SourceForge's MD5 from the same host), `ui/src/main.ts:658-679`, `ui/src/autopilot.ts:1600-1612` ("pin its hash so Stage will trust it"), `src/main.rs:2457-2479`. Component pins are different and sound: PHP cross-checks `releases.json` against `sha256sum.txt` (`src/php_update/release.rs`), MariaDB the REST API against `sha256sums.txt`, phpMyAdmin the `.sha256` file against the files page `data-sha256`.

Fix: one sentence in the pin prompt/output: "the SHA-256 is taken from this download and only guards later re-downloads; SourceForge's MD5 is a same-host cross-check". Documented today only in `docs/PASS6-FIX-PROGRESS-2026-11-05.md:319`.

#### A3-05 — LOW: damaged component pin files are overwritten

Code: `src/php_update/release.rs` `load_pinned` (`.ok()…unwrap_or_default()`) and `save_pin`; same in `src/mariadb_update/release.rs:338-357`. `src/release.rs:52-78` already refuses this case for XAMPP pins (`checked_pinned`, test `a_damaged_pin_file_is_never_replaced_by_a_new_pin`).

Fix: reuse the `checked_pinned` pattern; add the same regression for both files.

#### A3-06 — LOW (Suspected): single-shot post-switch probes

Code: `src/php_update/switch.rs:345-372` (website PHP and `probe_http` right after `control.start()`), `src/health.rs:553-600` (no retry), `src/php_update/test_instance.rs:818-823` (service start waits for RUNNING only). phpMyAdmin's switch retries 4× (`src/phpmyadmin_update/switch.rs:410-428`). A refused connection in that window reads as a regression and auto-rolls back, doubling the outage; data is not at risk. Confirm on a VM; fix by retrying the comparison for a few seconds before declaring a regression.

#### Confirmed sound

- PHP swap order and retention: `php` → `php-previous-<ver>[-n]` (never reused name), `php-incoming-<ver>` → `php`; both renames journaled, 30 s lock wait with holder hints; previous folder kept until `finalize --delete-old` with typed folder; finalize verifies `php.exe` SHA-256 against the journal first (`switch.rs:313-333, 854-945`).
- PHP rollback restores `httpd-xampp.conf` from a backup taken before any live edit; if the file was edited since, only the managed preload block is put back; unreconcilable edits refuse before stopping Apache (`config_to_restore`, `preload::restore_managed`). Identity of the folder put back is hash-verified before and after.
- PHP php.ini carry-over: production ini copied verbatim into the prepared build (same `\xampp\php\…` paths remain valid after the rename); enabled extensions whose DLL is absent, startup messages, lost modules, Apache `-t` failure, and an untested real-install preparation are blockers; deprecated keys are commented out in the prepared copy only.
- PHP verification: `Switched` is reported only after `httpd -t`, service RUNNING, website version compared when headers expose it, and zero HTTP regressions; the report and CLI state `website_version_checked`/`pages_compared` honestly.
- MariaDB: original datadir is never upgraded in place; data is copied only after `innodb_fast_shutdown=0` and a "Shutdown complete"/"InnoDB: Shutdown completed" proof from the live log; the copy is inventory-verified; `mariadb-upgrade` runs against the production endpoint with the new server at the same path/port; service binary and ini paths are unchanged by design; `mysql-previous-<ver>` retained; rolled-back copies that may hold newer writes need `--discard-newer-writes`/GUI confirmation (`new_server_ran` saved before first start).
- MariaDB rehearsal: mariabackup copy, both servers on retargeted `my.ini` (datadir/tmpdir/socket/logs/binlog/relay/undo/aria dirs forced into the copy; includes, version-specific groups, `init-file`, wsrep, external `innodb_data_file_path` refuse), loopback-only on a free non-production port; `--help --verbose` checks use a scratch datadir.
- Tablespace repair: verified copies before any move, journaled, closes only with MariaDB running and no pending re-imports; interrupted re-imports stay open for `recover`.
- phpMyAdmin: `config.inc.php` carried verbatim (blowfish secret, auth type, controluser/controlpass) unless an explicit fix is chosen, with the original saved; config→cookie switch tries the password first; storage helpers verify `CURRENT_USER()/@@datadir/@@port` on the same connection, only `CREATE TABLE IF NOT EXISTS \`pma__…\`` / `GRANT` on the named database, never echo credentials or SQL errors; offline repair backs up the whole datadir and touches only `mysql/db.MAI` with `aria_chk`; finalize refuses to delete a retained copy whose `tmp` holds anything but the Twig cache.
- phpMyAdmin web check: a logged-in main page (`#maincontainer`, version span, server version, no login form) is required for `login_checked`; a skipped login is recorded and warned, not counted as working; test copy runs with `pmadb/controluser` cleared and `AllowArbitraryServer=false`.
- Downloads: HTTPS-only, 1 GiB cap with `.part` files, redirects bounded; archives type-checked by ZIP magic, entry paths confined, totals bounded; PHP archive URLs restricted to `windows.php.net` releases/ then archives/ fallback; only `ts-…-x64` builds, EOL lines refused.
- `update_check`: GET to the project's GitHub releases API only, nothing downloaded or executed; the GUI only opens a URL under `github.com/ademcifci/xampp-migrate/releases/`.

#### Not covered

- Any vendor execution: real `httpd -t`/service RUNNING timing (A3-06), `mariadb-upgrade` behaviour, `aria_chk`, sharing-violation behaviour when copying over loaded DLLs (A3-01), and whether a test instance with the A3-02 settings actually writes outside the copy — all VM items.
- Service registration edge cases (an Apache service registered with a non-default `-f`/`-d`) against `resolve_production_apache_service`.
- GUI rendering of PHP/MariaDB finish pages beyond the strings read in `ui/src`.

---


### Area 4 — Local HTTPS, local domains, hosts file, Apache config transactions, elevation

Reviewed in full: `src/local_https/mod.rs` (code; tests skimmed by name), `local_https/apache_conf.rs`, `local_https/cert.rs`, `local_https/store.rs`, `src/local_sites/mod.rs`, `local_sites/hosts.rs`, `local_sites/conf.rs`, `src/local_config.rs`, `src/elevation.rs`, `src/production_backup.rs`, `src-tauri/src/https_commands.rs`, `sites_commands.rs`, `elevated_launch.rs`, the `run_https`/`run_sites` handlers in `src/main.rs:2645-3050`, `ServiceApache`/`run_httpd` in `src/php_update/test_instance.rs:559-840`, `apache_control_checked` in `src/php_update/switch.rs:135-178`, `install_registry::claim`/`check_in`, and the gating parts of `ui/src/https.ts` and `ui/src/sites.ts`. Resumed 2026-11-13 on the same source (HEAD 8edca9c differs from b214224 only by the audit document itself).

**Prior fixes re-checked (HTTPS #1-#22, M6).** All hold in source, each with its named test: #1/#13 (`ensure_no_unmarked_certificate_references` at `mod.rs:1382`, scans every `.conf` under `apache\conf` with the restored texts, plus the set-aside folder and `httpd -t` in `remove_install_files`; `authority_for` refuses an empty/damaged record), #2 (`hosts.rs:62-107`, NUL bytes rule out UTF-8, BOM-less UTF-16LE only when 90% of high bytes are zero, written back without a BOM), #3/#4 (`local_config.rs:62-115`, baseline `httpd -t` and a settled running state before any change; Apache files and state restored before hosts, every file attempted; restart failure closes the record separately), #5 (`elevation::require_desktop_account`, fail-closed when the owner can't be read), #6 (`ensure_names_cover_local_sites`), #7 (`local_sites::check` uses `hosts::existing_entry` and `with_owned_domains`, the edit's own predicates), #8/#10 (`protected_folder_reason`, junction handling under htdocs), #9 (`flush_dns_cache` + `resolve` after a real add), #11 (`finish_pending_removal` needs no install), #12 (`trust_with` reports `old_authority_error` separately), #14 (`prune_snapshots` deletes every snapshot no open record names, failure logged and retried), #15 (`hosts_path` refuses another hosts file for a real install), #16/#18/#22 (`is_local_name`, `clean_names`, `require_local_names`), #17 (`expiry_warning`), #19 (`read_conf` errors on unreadable/non-UTF-8), #20 (`restore_pending` names the recorded install), #21 (`store::contains` opens read-only and errors rather than reporting "absent").

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A4-01 | MEDIUM | The library's HTTPS apply and local-domain add/remove never check which install the work folder's state was made for; only the desktop layer does, so the CLI can retarget a work folder at a second install | Traced |
| A4-02 | LOW | Refusals for HTTPS and local-domain changes on a real install talk about "Changing its PHP" / "Updating PHP" | Traced |
| A4-03 | LOW | `rollback_after_apply` is unused and would restore the whole hosts file from the snapshot | Traced |
| A4-04 | LOW | A `.conf` under `apache\conf` that Apache does not include (a stale copy) blocks certificate removal | Traced |
| A4-05 | LOW | A damaged `local-https.json` shows as "no certificate set up" on the Local domains screen | Traced |
| A4-06 | LOW | The sites Include line is moved to the end of `httpd.conf` on every add/remove | Traced |
| A4-07 | LOW | `trusted_now` and CurrentUser cleanup read the elevated account's store, not necessarily the desktop user's; an Apache service account other than SYSTEM/Administrators cannot read the private key | Suspected |

#### A4-01 — MEDIUM: library entry points don't bind HTTPS/sites changes to the recorded install

**Code:** `src/local_https/mod.rs:847-848` (`apply` resolves `opts.xampp_root` with `resolve_root`, not `resolve_install_root`), `:878-918` (the existing state, whatever install it names, becomes `previous` and its authority is pushed to `retired_authorities`), `src/local_sites/mod.rs:660-661` (`add` the same), `:69-77` (`sites_for` filters the saved sites by root, so sites of another install silently drop out of the list that `save_state` then writes back), `:983-1005` (`remove` does check the recorded root). The check exists but is only called from the desktop layer: `src-tauri/src/https_commands.rs:14-19` and `sites_commands.rs:52-55`; `src/main.rs:2737-2760` (`https apply`) and `:2963-2995` (`sites add`) go through `confirmed_root` (`:2880-2886`), which confirms the typed folder against `--xampp-root`/auto-detect and nothing else. `resolve_install_root` has unit tests (`mod.rs:2418`, `local_sites/mod.rs:1388`) but no entry point in the library calls it.

**What happens:** a work folder that set up HTTPS for install A is used for `xampp-toolbox https apply --xampp-root B --confirm-root B --approve` (or the desktop app's work folder is reused from the CLI). B gets its certificate; A's state is overwritten (`xampp_root: B`) and A's authority is retired. Once B's authority is trusted, `cleanup_retired` removes A's authority from Windows' store, so A's `https://localhost` becomes untrusted while A's config still points at A's certificate files; `https remove` on A now refuses ("set up for B, not A"), so A is cleaned up by hand. For `sites add`, A's recorded sites vanish from `local-sites.json`; A's sites file, Include and hosts block stay in place but the app can no longer remove them ("isn't one of this app's local domains").

**Why MEDIUM:** no data loss and Apache keeps serving; a wrong-target *record* change that leaves the first install's HTTPS untrusted and its domains unmanageable, reachable only through the CLI or a hand-edited work folder (question F: enforcement in the library, CLI/GUI equivalence).

**Fix:** call `reject_stale_work_root_install(work_root, &root, ...)` (and the sites variant) at the top of `local_https::apply`, `local_sites::add` and `local_sites::remove`, after `resolve_root`; the desktop calls become redundant but harmless.

**Regression test:** with `local-https.json` recording `A`, `apply` for `B` refuses before `cert::issue`; with `local-sites.json` recording sites for `A`, `add` for `B` refuses and `A`'s record is untouched.

#### A4-02 — LOW: refusals name the wrong action

**Code:** `src/php_update/switch.rs:162-173` (`apache_control_checked`: "Changing its PHP needs production-write authorization", `require_elevated("Updating PHP")`), reached from `local_https::apply`/`remove` (`mod.rs:853, 1571`) and `local_sites::add`/`remove` (`local_sites/mod.rs:665, 996`). An unauthorized or unelevated HTTPS/domain change on a real install reads as a PHP message. Fix: pass the action name into `apache_control`.

#### A4-03 — LOW: dead rollback helper that would clobber the hosts file

**Code:** `src/local_https/mod.rs:725-760` (`rollback_after_apply` calls `backup.restore()`, which writes every captured path back including `hosts`, bypassing `restore_owned_domains`). No caller in `src/` or `src-tauri/`. Delete it, so a future caller doesn't inherit the whole-file hosts restore the M6 work removed everywhere else.

#### A4-04 — LOW: unincluded configs block removal

**Code:** `src/local_https/mod.rs:1382-1446`. Every `*.conf` under `apache\conf` is scanned regardless of whether `httpd.conf` includes it; a kept copy such as `extra/httpd-ssl-old.conf` that still names the certificate folder refuses removal. The message names the file and nothing is changed, so this is fail-closed friction. Fix: say "whether or not Apache loads it" in the message, or check against `httpd -S`'s loaded files.

#### A4-05 — LOW: damaged HTTPS state reads as "not set up" on the domains screen

**Code:** `src/local_sites/mod.rs:198` (`certificate_set_up: local_https::load_state(work_root).is_some()`; `load_state` swallows the parse error). The screen offers the trust-scope picker as for a first setup; `check` (`:358-359`) then refuses through `checked_state`, so the write is safe. Fix: surface the error in `SitesStatus.error`.

#### A4-06 — LOW: the Include line always moves to the end

**Code:** `src/local_sites/conf.rs:112-131` (`with_include` strips and re-appends). An operator who moved the line above their own vhosts to make `localhost` the default again loses that on the next add/remove. Fix: keep the existing position when the line is present.

#### A4-07 — LOW (Suspected): account edge cases

- `src/local_https/mod.rs:330-340`: `trusted_now` is read from the CurrentUser store of the process account. Elevated with another administrator's password, the status says "not trusted" for a certificate the desktop user trusts; the change paths refuse correctly (HTTPS #5), the status line doesn't say why.
- `src/local_https/mod.rs:936-939` with `src/safety_io.rs:198-200`: `server.key` is readable by SYSTEM, Administrators and the current account only. An Apache service registered to run as a dedicated non-administrator account can't read it; `httpd -t` run by the elevated tool passes, the service start fails and the transaction rolls back. XAMPP's stock service runs as LocalSystem, so this needs a hand-changed service identity. VM item.

#### Confirmed sound

- Transactions (`src/local_config.rs`): snapshot taken (`ProductionBackup::take`, `:200-237`) before the intent file is written (`:215-224`), so a crash between the two leaves only an orphan snapshot (pruned at the next change); intent records `root`, so recovery against another install refuses by name; `restart_pending` is written after the files are back and before the restart, so a process dying between stop and start is recovered as "restart only" without re-restoring edited files (test `a_process_dying_between_rollback_stop_and_start_leaves_the_restart_recorded`); nested HTTPS inside a site add can't close the outer record (`nested_https_commit_cannot_clear_the_enclosing_site_intent`); hosts restore is by owner block (`restore_owned_domains`), never the whole file; `pending()` fails closed on an unreadable work folder (`:27`).
- Order inside `apply` (`mod.rs:930-990`): certificate files and config lines written atomically, `httpd -t`, stop, start, serve check against the new authority only (`check_served`, `tls_built_in_root_certs(false)`), state saved, commit; trust is asked only after commit and only by the outermost transaction. Any failure before commit restores and restarts; a declined trust leaves `trusted: false` with a retry path.
- Order inside `remove` (`mod.rs:1562-1680`): unmarked references refused before any change; lines restored and the folder set aside; `httpd -t` with the folder gone catches Includes anywhere; restart; folder deleted only then; `removal_pending` committed before the store is touched; store removal retried by Remove; archived record only after the store removal succeeds.
- Hosts (`hosts.rs`): one block per install owner (SHA-256 of the normalized root), markers validated (exactly one begin before one end, else refuse), line endings kept, read-only attribute refused up front, a line for the name outside this app's block refused with the same predicate the edit uses, notes after `#` ignored.
- Certificates (`cert.rs`): fresh authority per apply, CA key never serialized; name constraints critical and present for DNS, IPv4 and IPv6 alike; `check_tool_authority` re-parses the DER from the work folder before Windows is asked to trust or remove anything (self-signed, this tool's organization, CA, critical permitted-only local constraints); `AuthorityUse::Identify` keeps old one-word limits removable but never trustable.
- Store (`store.rs`): exact-DER match only; `ERROR_CANCELLED` reported as "the answer was No"; read-only open for status; LocalMachine changes need elevation and CurrentUser changes need the signed-in account.
- Local domains (`local_sites/mod.rs`): system hosts file needs elevation before anything else (`hosts_path`); folder confinement (`path_is_strictly_under_root`, protected XAMPP folders and the work folder refused, outside-htdocs served with `Require local`); paths with `"` refused for the Apache config; `check` runs again inside `add` under the locks; `httpd -S` must list the name against this app's sites file and the site must answer on 127.0.0.1 before commit.
- Locks and registry: install, work and hosts-file operation locks are machine-wide named mutexes (`safety_io::operation_lock`); `install_registry::claim` with `Scope::LocalConfig` refuses while another work folder has an interrupted local change or open journal for the same install, counting unreadable entries and unreachable drives as conflicts.
- Elevation relaunch (`elevated_launch.rs`): `runas` with `--work-root` quoted for Windows argument parsing; `--set-env` filtered to an allow-list that excludes the production opt-ins and the database password; the password relaunch never puts the value on a command line.

#### Not covered

- Any real Apache: service stop/start timing under `ServiceApache` (60 s waits), `httpd -S` output on a service registered with a non-default `-f`/`-d` (`run_httpd` always passes the install's own `conf/httpd.conf`), and the A4-07 service-account case.
- Windows' hosts-file tamper protection (Defender's "hosts file hijack" heuristic) reacting to the atomic rename of `drivers\etc\hosts`.
- Browser behaviour (HSTS, `.local` mDNS delays) beyond the recorded warnings.

---

### Area 5 — Desktop (Tauri) and CLI entry points, job serialization, settings, diagnostics and secrets

Reviewed in full: `src-tauri/src/lib.rs`, `main.rs`, `state.rs`, `settings_store.rs`, `sync_util.rs`, `diagnostic_commands.rs`, `elevated_launch.rs`, `autopilot_commands.rs`, `recovery_copy_commands.rs`, `https_commands.rs`, `sites_commands.rs`, `src/diagnostics.rs`, `src/work_root_guard.rs`, `src/test_secret.rs` (DPAPI part), `ui/src/diagnostics.ts`, `ui/src/operation-lock.ts`, `src/jobs.rs:1-200`; `src-tauri/src/commands.rs` in full except the wizard-step response plumbing (`:1356-1500`, read for gating only); `php_update_commands.rs`, `mariadb_update_commands.rs`, `phpmyadmin_update_commands.rs` as a gate map (every `#[tauri::command]` with its authorization and job calls); `src/main.rs` for the CLI structure (`:1-190`), the `php`/`https`/`sites` handlers and `production_writes_allowed`; `ui/src/main.ts` only around the typed-path and relaunch flows (`:2170-2300`) and the production opt-in checkbox.

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A5-01 | MEDIUM | PHP extension apply/repair run outside the app's job slot: no serialization against other jobs, no cancel, no close guard, no job log | Traced |
| A5-02 | LOW | Without `APPDATA`, the last-work-root pointer is read from and written to the current directory | Traced |
| A5-03 | LOW | A reused PID counts as a live lock holder | Traced |

#### A5-01 — MEDIUM: production writes that bypass `run_job`

**Code:** `src-tauri/src/php_update_commands.rs:316-333` (`php_extension_apply`) and `:336-360` (`php_extension_repair`) call `tauri::async_runtime::spawn_blocking` directly, unlike every other production write in the desktop layer, which goes through `run_job` (`commands.rs:103-155`: one job at a time, cancel flag, `job_started/job_failed` records) or `with_job_reserved`. The library functions they call (`src/php_update/extensions.rs:180`, `extension_repair.rs:197`) take no `operation_lock` and write no journal (A3-01). The window close guard (`src-tauri/src/lib.rs:48-66`) only looks at `current_job`, so closing the app mid-copy is allowed. The typed-path and production-write check is still done (`:323-325, 346-348`).

**What happens:** the operator starts "Repair and enable extensions" on the finish page, then (second window, or the CLI, or the same window after a page change since the per-window `tryBeginOperation` guard is not consulted by `ui/src/php-extensions.ts:322-335`) starts a PHP switch or rollback. The switch renames `php` while the repair is copying DLLs into it and rewriting `php.ini`; neither side knows about the other and the repair's truncate-and-write of `php.ini` can land in `php-previous-*`. Cancel has no effect on the repair and no `job_*` record is written for it.

**Why MEDIUM:** needs a second action while the repair runs; the retained previous PHP still allows `php rollback`.

**Fix:** route both through `run_job`; inside the library take `operation_lock(root)` and `component_swap::ensure_no_other_update(work, Php)` before writing (and the A3-01 changes).

**Regression test:** a unit test on the command layer asserting `php_extension_apply` refuses while `current_job` is set, as `a_reserved_job_slot_blocks_other_work_and_is_released_after` does for `with_job_reserved`.

#### A5-02 — LOW: pointer file falls back to the working directory

**Code:** `src-tauri/src/settings_store.rs:10-17` (`pointer_path` returns the bare `last-work-root.json` when `APPDATA` is unset). A launch with a stripped environment (a service wrapper, some RMM tools) reads whichever `last-work-root.json` is in the current directory and may open the wrong work folder; the elevated relaunch is unaffected (`--work-root` wins, `lib.rs:21-23`). Fix: refuse to read a relative pointer and fall back to the default work root.

#### A5-03 — LOW: lock liveness is PID-only

**Code:** `src/cutover_wizard/lock.rs:121-128` (`lock_held_by_foreign_process`: any live PID other than ours), `src/work_root_guard.rs:116-130, 148-171`. After a crash, a lock whose PID Windows has since reused for an unrelated process stays "held"; the lock panel shows the holder's executable name (`holder_executable`), and `break_work_root_lock` refuses. Fail-closed; the message tells the operator what to check. Fix: treat a PID whose executable isn't this tool as stale.

#### Confirmed sound

- Job serialization: `run_job`/`with_job_reserved` hold one slot per process; settings changes, authorization, service-registration confirmation and lock breaking all reserve it; `cancel_job` sets the flag only, and `uncancellable` sections ignore it (`jobs.rs:125-171`); the CLI's Ctrl+C mirrors this (`console_job`); the window refuses to close while a job runs. Cross-process: work-root lock files for autopilot/wizard, machine-wide operation mutexes per install/work/hosts path.
- Settings (`settings_store.rs`, `commands.rs:338-420`): the two production opt-ins are stripped on save and cleared on load, so no restart inherits "writes enabled"; an unreadable settings file is moved aside, never overwritten; `guard_folder_change` refuses moving the XAMPP, work or rollback folder while any component journal, local-config record or full upgrade is open; a folder change drops the in-memory authorization and moves the diagnostic log.
- Authorization: desktop production writes need the install to match the explicit setting, the folder typed again and either settings+env or an elevated in-session authorization bound to that install (`component_allow_production_writes`, `resolve_component_authorization`, `safety.rs:39-70`); a wizard session for another install can't supply it (ENT F6 test). CLI writes need `--approve`, `--confirm-root` and `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` (`production_writes_allowed`, `safety.rs:194-202`); test instances bypass both in the library only after `require_genuine` finds no service running from them.
- Automatic mode binding: every mutating autopilot command takes the run id the page shows and refuses a different run (`ensure_shown_run`); a run copied into another work folder is detected and only its own folder is offered back; `autopilot_list_databases` accepts only the settings/validated/run root.
- Elevation relaunch carries the work folder, never the authorization; the password relaunch uses the environment block, never the command line; `RELAUNCH_SETTABLE_ENV_VARS` excludes the production opt-ins and the password.
- Diagnostics (`diagnostics.rs`): bounded JSONL with rotation and 30-day pruning of its own files only; explicit secret registration (typed passwords, `XAMPP_TOOLBOX_DB_PASSWORD`, `MYSQL_PWD` at logger creation, longest first) plus `password=`/`Bearer`/URL-credential patterns; the UI logs only selected result fields and registers every `input[type=password]` value before each command (`diagnostics.ts:76-93`); frontend errors are logged as categories, not text; panics recorded.
- Secrets at rest: only the disposable test server's generated credential, DPAPI-bound (`test_secret.rs`); production passwords are per-call and in memory.
- Opener use is restricted: release URLs only under the project's GitHub releases, export folders only directly under the work folder's exports, the log folder only.

#### Not covered

- `ui/src/main.ts` beyond the flows named above (2,500 lines; the Playwright smoke suite covers launch recovery prompts, authorize, confirm dialogs, progress/cancel and redaction).
- The wizard-step command plumbing already covered by Area 2.
- Tauri 2 IPC hardening beyond the capability file (`core:default`, `dialog:default`, `opener:default`) and the CSP (`'self'` with inline styles only).

---

### Area 6 — Build, release, packaging, dependencies, test gate and documentation accuracy

Reviewed: `scripts/check.ps1`, `scripts/build-gui-release.ps1`, `installer/build-release.ps1`, `tests/packaging_regression.ps1`, `.github/workflows/ci.yml`, `Cargo.toml` (both), `Cargo.lock` (versions of the security-relevant crates), `package.json`, `src-tauri/tauri.conf.json`, `src-tauri/capabilities/default.json`, `vite.config.ts`, `build.rs`, `.gitignore`, `release-hashes.json`, `CLAUDE.md`, `README.md` (Build, Release build procedure, Antivirus, Commands, Safety, Production access, Security notes), `docs/FEATURE_MATRIX.md`; `ui-tests/smoke.mjs` by its assertion list only.

**Validation re-run 2026-11-13 (HEAD 8edca9c, source identical to b214224):** `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, the same 6 allowed warnings (`proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive` unmaintained; `glib` and `rustix` unsound; all on non-Windows dependency paths of Tauri). `npm audit --audit-level=moderate`: 0 vulnerabilities. Local `release\` artifacts of 1.0.4 match `release-hashes.json` byte for byte (all four names, SHA-256 and sizes). Tests, Clippy and the UI build were not re-run: the source has not changed since the 2026-11-12 record above.

| ID | Severity | Title | Evidence |
| --- | --- | --- | --- |
| A6-01 | MEDIUM | The release gate never runs Apache, MariaDB or PHP; the only vendor-executing tests are opt-in and the VM matrix (PR-07) is still open | Traced |
| A6-02 | LOW | The release script builds from whatever the working tree holds and records no commit in `release-hashes.json` | Traced |
| A6-03 | LOW | README's "Production access" table describes only the cutover wizard flags; component, HTTPS and domain commands use `--approve --confirm-root` | Traced |
| A6-04 | LOW | `docs/FEATURE_MATRIX.md` still heads its main table "v0.7.3 (current)" | Traced |

#### A6-01 — MEDIUM: no vendor execution in the gate

**Code:** `scripts/check.ps1:11-13, 49-61` (`real_stack` and the PHP protocol test run only when `-RealStackVendorRoot`/`-ProtocolPhp` are passed; `build-gui-release.ps1:27` passes neither), `.github/workflows/ci.yml:7` (manual only). Every finding in Areas 1 to 5 marked "VM item" (A3-06, A4-07, the real-Apache checks deferred from PR-02/PR-04, the two-live-servers repair check from PR-03) and the audit's own PR-07 matrix depend on a run that the shipped gate does not perform. `release-hashes.json` therefore certifies a build that passed unit, integration-with-fixtures, Clippy, audit and UI smoke tests only.

**Why MEDIUM:** missing qualification evidence for an advertised workflow, not an established failure.

**Fix:** record the PR-07 VM run (installer used, session log, rehearsal report) against the artifact hashes before calling a build releasable; make `-RealStackVendorRoot` part of the release script on the machine that holds a vendor copy.

#### A6-02 — LOW: build provenance

**Code:** `scripts/build-gui-release.ps1` (no clean-tree check; `build.rs:18-29` embeds `<sha>-dirty` instead), `release-hashes.json` (version, time and hashes; no commit). The 1.0.4 hashes were committed in b214224 for binaries built at 1b9d6d8, which is only reconstructable from git history. Fix: refuse a dirty tree unless `-AllowDirty`, and write `commit` (and `dirty`) into `release-hashes.json` from the same `git rev-parse` the build uses.

#### A6-03 — LOW: README production-access table

**Code:** `README.md:295-302`. The CLI column says `--allow-production-cutover` and the env var; `php switch`, `mariadb switch`, `phpmyadmin switch`, `https apply`, `sites add` and their rollback/finalize siblings take `--approve --confirm-root <folder>` plus the env var (`src/main.rs:239-300, 2737-2760, 2963-2995`). The Commands table (`:160-220`) is right per command; the summary table should say "wizard: `--allow-production-cutover`; everything else: `--approve --confirm-root`".

#### A6-04 — LOW: stale heading

`docs/FEATURE_MATRIX.md:21` ("## v0.7.3 (current)") above rows that describe 1.0.0 to 1.0.3 features. Retitle to the current version.

#### Confirmed sound

- Release procedure: one script, one `CARGO_TARGET_DIR`, refuses agent worktrees, runs the full gate first, verifies the copied exe hashes equal the freshly built ones before writing the manifest, requires all four artifacts, writes BOM-less JSON (`build-gui-release.ps1:14-19, 27-33, 48-59, 61-66`). The documented post-build checks (CLAUDE.md) match what the script enforces.
- Gate contents (`check.ps1`): workspace tests, Clippy with warnings denied on all targets, TypeScript build, `npm audit` and `cargo audit` (not skippable by the release script), the packaging regression (build failure propagates, stale exe never published, default output folder works), Playwright smoke before a release.
- Supply chain: `Cargo.lock` and `package-lock.json` tracked; `reqwest` with rustls only, no OpenSSL; `zip` with path confinement in the library; `rcgen` with `ring`; Tauri 2.12.3 / wry 0.57 with a minimal capability set and a `'self'` CSP; release profile strips symbols and uses LTO; `build.rs` embeds the commit and reruns on every build.
- `.gitignore` keeps installers, local work folders, `vm-logs/` and the personal catalog seed out of git; `installer/` scripts are tracked.
- Documentation checked against code: README Commands table lists every clap subcommand group including `https`/`sites` and the `verify --quick` semantics (matches `src/main.rs:93-105` and PR-01); the antivirus and MSI-first guidance matches `tauri.conf.json` (`perMachine` NSIS) and the no-signing decision; `release-hashes.json` is what README tells people to compare against.

#### Not covered

- `docs/OPERATOR.md`, `docs/GUI.md`, `docs/CUTOVER_WIZARD.md`, `docs/DIAGNOSTICS.md` line by line against the code (spot-checked only where Areas 4 and 5 touched them).
- The MSI/NSIS bundle contents (WiX/NSIS templates generated by Tauri) and the installed-app upgrade path from 1.0.3 to 1.0.4.
- Reproducibility of the build on a second machine (not attempted; no second machine).

---

## Consolidated findings (Areas 1 to 6, ranked)

| Rank | ID | Severity | Title |
| --- | --- | --- | --- |
| 1 | A2-01 | HIGH | Full-upgrade test stack keeps production `Alias`/log/PHP path settings pointing outside the XAMPP root |
| 2 | A1-01 | MEDIUM | A stage interrupted by a crash or kill is accepted as a finished staged tree |
| 3 | A2-02 | MEDIUM | Automatic mode's refusal gate ignores apache/conf files and setting lines that exist only in production |
| 4 | A2-03 | MEDIUM | Vendor `my.ini` replaces production's; datadir-binding InnoDB options are not checked before downtime |
| 5 | A3-01 | MEDIUM | Post-switch "Repair and enable extensions" edits the live PHP folder and configs outside the journal, non-atomically, with no `httpd -t` |
| 6 | A5-01 | MEDIUM | The same extension apply/repair runs outside the app's job slot: no serialization, cancel, close guard or job log |
| 7 | A3-02 | MEDIUM | PHP test instance can still reach live resources through settings outside PR-04's lists |
| 8 | A4-01 | MEDIUM | Library HTTPS apply and local-domain add/remove don't bind to the recorded install; the CLI can retarget a work folder |
| 9 | A1-02 | MEDIUM | Backup never confirms the dumped server belongs to the install it labels |
| 10 | A1-03 | MEDIUM | SQL-export space estimate ignores `--hex-blob` growth and is never re-checked between databases |
| 11 | A6-01 | MEDIUM | The release gate never runs Apache, MariaDB or PHP; the VM matrix (PR-07) is still open |
| 12 | A1-04..08, A2-04..05, A3-03..06, A4-02..07, A5-02..03, A6-02..04 | LOW | See the area sections |

Totals: 0 Critical, 1 High, 10 Medium, 20 Low.

## Release verdict

**Not yet releasable as 1.0.4 for operators with customized installs; releasable after a short remediation round plus the VM run.** Nothing found in any area loses the only copy of data or leaves a stack without a recovery path: the promote/rollback core, the three component swaps, the backup integrity path, the local-config transactions and the trust/certificate handling are sound, and every failure path traced either restores and restarts or stops with a durable, retryable record.

What blocks a release:

1. **A2-01 (High).** The full-upgrade rehearsal can touch live resources through `Alias`/log/PHP paths left pointing outside the root; the fix is small and the same allowlist closes A3-02.
2. **A6-01 (Medium, qualification).** The PR-07 VM matrix has not been run on a 1.0.4 build; several findings above are explicitly VM items. Run it on the MSI, keep the session log and rehearsal report with the artifact hashes.

Fix before the next build, in this order (all bounded, all with regression tests named in their sections): A2-01, A4-01, A5-01 with A3-01, A1-01, A2-02, A2-03. A1-02, A1-03 and the Low items can follow in a later release. After those changes: `scripts\check.ps1 -IncludeUiSmoke`, then a release build only via `scripts\build-gui-release.ps1`, then the VM matrix on the MSI, then publish with `release-hashes.json`.
