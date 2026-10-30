# MariaDB-only update mode — plan

**Status:** Planned (2026-10-31). Nothing built. Decisions taken (§10). The groundwork shared with the phpMyAdmin mode is in [PHPMYADMIN_UPDATE_MODE_PLAN.md](PHPMYADMIN_UPDATE_MODE_PLAN.md) §8.

## 0. What's known already (2026-10-31)

Checked against `D:\xampp` (read only), the code, and mariadb.org.

**The install**

- MariaDB **10.4.32** (`mysqld.exe --version`). 10.4 reached end of life in June 2024. XAMPP 8.2.12, the newest XAMPP this app can install, ships the same 10.4.32, so **the full upgrade can't fix this**; only replacing MariaDB on its own can. This is the same argument as for PHP.
- The service is `mysql`: `D:\xampp\mysql\bin\mysqld.exe --defaults-file=d:\xampp\mysql\bin\my.ini mysql`. **`my.ini` lives in `mysql\bin`**, the folder that gets replaced. XAMPP's `mysql_start.bat` and the control panel (`xampp-control.ini`: `MySQL=mysqld.exe`) also use `mysql\bin\mysqld.exe` and `mysql\bin\my.ini`.
- **The data lives inside the folder being replaced:** `mysql\data`, 433 MB here. Also inside `mysql`: `backup\` (XAMPP's empty-data template, used by `resetroot.bat`), `data-staging-backup\` (left over from earlier work on this machine), `mysql_installservice.bat`, `mysql_uninstallservice.bat`, `resetroot.bat` and `share\`. There is **no `lib\` folder**, although `my.ini` sets `plugin_dir = ".../mysql/lib/plugin/"`.
- `mysql\data\my.ini` exists too. The service passes `--defaults-file`, so the server ignores it.
- `my.ini` uses absolute forward-slash paths (`basedir`, `datadir`, `tmpdir`, `plugin_dir`, `innodb_*_dir`, `socket`). They all name the `mysql` folder or `tmp`, so they stay right after a swap.

**mariadb.org**

- `https://downloads.mariadb.org/rest-api/mariadb/` lists release lines with status, support type and end-of-life date. Today: **10.6** LTS (EOL 2026-07-06, already ended), **10.11** LTS (2028-02-16), **11.4** LTS (2029-05-29), **11.8** LTS (2030-02-13), **12.3** LTS (2029-06-12), plus 13.0 rolling, 13.1 RC and 13.2 preview.
- `.../rest-api/mariadb/<line>/latest/` gives the newest release of a line with every file and its **md5, sha1, sha256 and sha512**. Its `file_download_url` is **plain `http://`**; don't use it.
- `https://archive.mariadb.org/mariadb-<v>/winx64-packages/` has the zip and `sha256sums.txt`. **Both published SHA-256 values agree** with the download for `mariadb-11.8.9-winx64.zip` (97 MB, `830c4672…63f5`). That gives the same two-source check the PHP mode uses, on HTTPS. Archived releases stay on `archive.mariadb.org`, with hashes, so unlike PHP **older builds stay pinnable**.
- **The 11.8.9 zip still has the old names:** `mysqld.exe`, `mysql.exe`, `mysqldump.exe`, `mysqladmin.exe`, `mysql_upgrade.exe` and `mysql_install_db.exe` are all there next to the `mariadb*` names. (`mysqld.exe` and `mariadbd.exe` are identical 13 KB launchers.) So **the service's command line, XAMPP's control panel and every `mysql*.exe` call in this code keep working**, and no `sc config` is needed. Check this per line in M0 (10.11, 11.4, 12.3).
- Zip layout: `mariadb-<v>-winx64\{bin, include, lib, share}` plus licence files. It has **no data folder or data template**. A fresh data folder needs `mariadb-install-db.exe`, but only test instances need one (§5.7).
- `bin` includes `mariadb-upgrade.exe` and `mariadb-migrate-config-file.exe`. The second one might help with `my.ini` (§5.3); look at it in M0.

**The code** (more detail in the survey notes at the end, §11)

- There's no database driver: everything runs `mysql.exe`, `mysqldump.exe` and `mysqladmin.exe` from the install, via `production_endpoints::configure_client` (root over TCP, password in a temporary `--defaults-extra-file`).
- **Nothing runs `mysql_upgrade` / `mariadb-upgrade`,** and the MariaDB version is only ever kept as display text (`ComponentInfo.version_hint`). The full upgrade cold-copies `mysql\data` into the new tree. That works only because old and new are both 10.4.
- Reusable as they are: `find_owned_service(.., MYSQLD_EXE)`, `wait_for_service_state`, `assert_production_mariadb_stopped_for_cutover`, `wait_for_production_mariadb_quiescence`, `cutover_mysqld_block_reason`, `OwnedProcess`, the cold-snapshot copy (`robocopy_mirror_scoped` + `FileInventory::capture_for_cold_snapshot`), `backup::run_backup`, `config_diff::diff_ini`, `path_rewrite`, `health::probe_db_endpoint`, and the PHP mode's journal, lock and typed-folder patterns.

## 1. Short answer

Add a mode, **Update MariaDB only**. It replaces the MariaDB programs in an existing XAMPP install with a newer official build from mariadb.org, carries over `my.ini`, upgrades the data in place with `mariadb-upgrade`, and leaves Apache, PHP, phpMyAdmin and the sites alone. Downtime is the database being stopped while the data is copied and upgraded: about a minute for this install's 433 MB.

**It's harder than the PHP mode in one way that drives the whole design: you can't go back to the old MariaDB on upgraded data.** Once the new server has opened the data folder (new redo log format from 10.5, system tables upgraded), 10.4 may refuse to start on it or misread it. So:

- the old MariaDB folder, **with the old data in it, is never opened by the new server**. The new server gets a copy of the data, made while the database is stopped;
- rollback is "put the old folder back". That's instant, but **it loses anything written after the switch**. The app says so at every rollback, and Finalize is offered sooner than in the PHP mode;
- the whole upgrade is **rehearsed on a copy of the real data** before production stops (§5.4). That's the counterpart of PHP's test on 8080.

## 2. Scope

**In:**

- XAMPP for Windows from the standard installer, with MariaDB registered as a Windows service for this folder (the same `resolve_production_services` rule). Portable XAMPP stays unsupported.
- MariaDB 10.x to a newer **LTS** line (10.11, 11.4, 11.8, 12.3; the list comes from the REST API and a built-in support table), or a newer patch on the same line.
- Official `mariadb-<v>-winx64.zip` builds only.

**Out (refused with a clear message):**

- MySQL (Oracle) installs. Old XAMPP before 5.5.30 shipped MySQL; `mysqld --version` says which. MySQL → MariaDB is a different migration.
- Rolling, RC and preview lines; 32-bit builds; anything not from mariadb.org.
- Downgrades, and **"sideways" moves to an older line**.
- `my.ini` setups this code already refuses (`!include`, version-specific groups such as `[mysqld-10.4]`, a hostname bind address); see `configure_client`.
- Several MariaDB services or data folders, or a `datadir` outside `mysql\data`. Stop for manual review, as the PHP mode does with unrecognised wiring.
- Replication, Galera, encryption at rest (`file_key_management`), or any `plugin-load` in `my.ini` (M0 checks how common these are in XAMPP; probably never).

## 3. What's in XAMPP's `mysql` folder and what happens to it

| Item | Handling |
|---|---|
| `bin\`, `lib\`, `share\`, `include\` | From the new zip. The old `bin` is **not** merged into the new one. |
| `bin\my.ini` | Production's, carried over and checked against the new server (§5.3). |
| `data\` | **Copied** into the new folder while MariaDB is stopped (§5.6 step 6). The old folder keeps the original, untouched. |
| `backup\` (XAMPP's data template) | Carried over unchanged. It's 10.4-format data. Note in the report that `resetroot.bat` and its template are 10.4-era and no longer suitable to restore from. |
| `*.bat` at the top (`resetroot.bat`, service install/uninstall), `README`, licences | Carried over if only in the old folder. |
| Anything else only in the old folder (here `data-staging-backup\`) | Listed in the review and carried over. Large folders are named with their size, since they count towards the copy during downtime. |
| `mysql\data\my.ini` | Carried over with the data; the report says it's ignored. |

The carry-over rule is PHP's: compare the old folder with the new zip's file list, and copy what's only in the old one, except the old build's own programs (`bin\*.exe`, `bin\*.dll`, `lib\`). Never overwrite a file from the zip.

## 4. User flow

### 4.1 GUI

Pages, matching the PHP mode:

1. **Check** (read-only): XAMPP folder; MariaDB version and line; support status (supported, ends soon, **end of life**); the Windows service; `my.ini` location and port; data folder size and free space on the drive; database count and engines (InnoDB vs MyISAM/Aria counts); whether a recent SQL backup exists. One line links to the phpMyAdmin mode when phpMyAdmin is old.
2. **Choose a version:** LTS lines newer than the installed one, each with its end-of-life date. The default is decided in Q1. Moving more than one line ahead (for example 10.4 → 11.8) shows what changes in between (§6) and needs a second confirmation, like PHP's line change.
3. **Prepare** (production untouched apart from the short lock in §5.4; cancel any time): download and verify; build the new folder; check `my.ini`; **rehearse the upgrade on a copy of the real data** (§5.4). Ends on a review: blockers, warnings, `my.ini` settings changed or commented out, carried-over items, the rehearsal result, and **expected downtime** from the measured copy speed.
4. **Ready to switch:** summary, downtime estimate, "your websites show database errors for about N seconds", **"changes made after the switch are lost if you roll back"**, the backup status (§5.5), administrator check, reviewed checkbox and the typed XAMPP folder.
5. **Switching:** a task list (not a single line, which the PHP mode still has as an open item): fresh backup → baseline → slow shutdown → copy data → swap → start → `mariadb-upgrade` → verify. Cancel is allowed until the shutdown starts.
6. **Finished:** version before and after; the database and page checks; **Put my old MariaDB back** (with the data-loss warning and the time of the switch); **Finalize**, which deletes the old folder and ends the rollback window. If an older previous folder is still there, it's pointed out on every launch.

### 4.2 CLI

```text
xampp-migrate mariadb check
xampp-migrate mariadb release list [--online] | pin <line|version> [--approve]
xampp-migrate mariadb prepare <version> [--rehearsal-port 3307]
xampp-migrate mariadb switch <version> --approve     # + XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1 on a real install
xampp-migrate mariadb rollback --approve [--dump-first]
xampp-migrate mariadb finalize [--delete-old]
xampp-migrate mariadb status
xampp-migrate test-instance create --to <dir> --port 8181 --db-port 3308   # §5.7
```

## 5. Design

### 5.1 Versions and support data

- A `MariaDbVersion` (major, minor, patch) parsed from `mysqld --version` (`Ver 10.4.32-MariaDB for Win64`) and from `SELECT VERSION()`. A MySQL banner is recognised and refused. Shared groundwork: generalise `PhpVersion` into a component version type (PHPMYADMIN plan §8).
- `mariadb-support.json`: line, LTS flag, end-of-life date, recorded date, source URL. Built in, refreshed from the REST API when online, with a work-folder override like PHP's `support.rs`. The check page shows when it was recorded.

### 5.2 Releases and trust

- `known-mariadb-releases.json` in the work folder, with the same shape as `PhpRelease`: version, zip name, `download_urls` (`archive.mariadb.org` first, then `mirror.mariadb.org`; https only), `expected_sha256`, size.
- `mariadb release pin`: the SHA-256 from the REST API **and** from `sha256sums.txt` must agree, **and** must match the download's own hash (PHP's `check_published_hashes_agree`). Only `-winx64.zip` is accepted.
- Extraction reuses `stage::extract_zip` (entry and size limits, path checks) into `mariadb-staged\mariadb-<v>`, unwrapping the zip's top folder, with a required-files check (`bin\mysqld.exe`, `bin\mysql.exe`, `bin\mysqldump.exe`, `bin\mysqladmin.exe`, `bin\mariadb-upgrade.exe`, `share\english\errmsg.sys`, `lib\plugin\`).

### 5.3 `my.ini`

Start from production's `my.ini` byte for byte (its paths are right once the folder is called `mysql` again), then:

1. **Find options the new server rejects or deprecates.** Run the new `mysqld.exe --defaults-file=<ini> --help --verbose` (it exits with an error naming an unknown variable). Comment out each one rejected, with `# xampp-migrate: removed in MariaDB X (was: …)`, and run it again until it's clean. Deprecation warnings are dealt with the same way and listed. This is the counterpart of PHP's deprecated-setting handling, and it doesn't need a list of options per version. M0 runs it against XAMPP's stock 10.4 `my.ini` for each target line. Candidates to look at: `innodb_log_files_in_group`, `innodb_buffer_pool_instances`, `innodb_page_cleaners`, and `key_buffer` / `read_buffer` written as prefixes.
2. **Keep the setting that matters most to existing sites:** `sql_mode` stays as the user set it. If it isn't set, **pin the old default** explicitly (`STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION` for 10.4, with `NO_AUTO_CREATE_USER` dropped if the new server rejects it), so that apps don't start failing on stricter defaults. Do the same for `character-set-server` / `collation-server` when moving to 11.x (§6), so new tables match old ones. Each pin is shown and can be removed.
3. `plugin_dir` now exists, since the zip has `lib\plugin`; nothing to change.
4. **Never add `skip-name-resolve`.** phpMyAdmin's control user `pma@localhost` stops matching connections from 127.0.0.1 (historical lesson).
5. For information, `config_diff::diff_ini` compares the result with production's and with the new server's defaults (`--help --verbose` output).

### 5.4 Rehearsal on a copy of the real data (prepare)

This is the main safety measure. Prepare does the real upgrade on a copy, on a test port, before production stops.

1. **Copy the live data without stopping production.** Run the **old** server's own `mariabackup.exe --backup --target-dir=<work>\mariadb-test\data` against the running service (root via the existing temporary-credentials pattern), then `mariabackup --prepare` with the same old build.
   - For InnoDB this doesn't block anything.
   - For **MyISAM/Aria tables it takes a brief backup lock** while it copies them. This install has many (the historical notes count more than 2,000 non-InnoDB tables), so sites may pause for a few seconds. The check page shows the count, and the user is told beforehand. Q2 has the alternatives.
2. Write a test `my.ini` from §5.3's result: paths rewritten into `<work>\mariadb-test` with `path_rewrite`, `port = 3307`, `bind-address = 127.0.0.1`, its own log and pid files. `isolate::patch_my_ini_text` does the port and bind part already.
3. Start the **new** `mysqld.exe` on it as a process (`OwnedProcess`, as `test_db` does), wait for the port, and confirm `owns_port`.
4. Run the new `mariadb-upgrade` against port 3307. Any error blocks.
5. Checks, all against 3307:
   - `SELECT VERSION()` is the target;
   - every schema and table counted on production (`information_schema`, taken in step 1) is present;
   - `mariadb-check --all-databases --check` has no errors (corrupt tables are named; ones already corrupt on production are a warning, not a blocker, so the baseline is taken from production with `--check` on the copy before the upgrade if needed);
   - the error log has no `[ERROR]` lines;
   - **logins work**: root with the known password, and each WordPress site's DB user from its `wp-config.php` (`wordpress.rs` already reads them) can connect and `SELECT 1` on its own database. This catches auth plugin changes, which page loads alone wouldn't show clearly.
6. Clean shutdown with `mysqladmin shutdown` (never a forced kill unless it doesn't stop; that's historical lesson).
7. **Measure** how long copying the data folder takes, from step 1's copy, and save it for the downtime estimate.
8. Write the prepared marker: release, production MariaDB version, a hash of production's `my.ini`, a hash of every file in the prepared folder (the PHP mode's open item, done here from the start), and the rehearsal result.

The rehearsal data is deleted after prepare unless `--keep-rehearsal` is given; it's a full copy of the user's data.

### 5.5 Backup first

The switch keeps the old folder, but the app also takes a fresh **SQL backup** (`backup` with `skip_file_copy`, all databases including `phpmyadmin`, whose omission from the normal list is deliberate today) immediately before it stops anything, unless one from the last hour exists (Q5). Dumps are the only way to rescue specific data after a rollback, since the old server can read SQL.

### 5.6 The switch

Under the production and work-folder locks, with the production-writes opt-in, the typed folder and administrator rights:

1. Refuse if a MariaDB journal is open or a `mysql-previous-*` folder exists (only one is kept, as with PHP Q1). Refuse if the prepared marker doesn't match production's current version and `my.ini` hash, or a prepared file's hash changed.
2. **Free space**: the data folder size plus a margin on the XAMPP drive, using `disk.rs`.
3. Copy the prepared build to `<xampp>\mysql-incoming-<v>` (MariaDB still running) and check its hashes.
4. Backup (§5.5). Health baseline: HTTP targets (every WordPress site's home page and `wp-login.php`, as in PHP Q4, plus `/phpmyadmin/`), DB endpoint, and SQL counts (schemas, tables per schema). **Last point to cancel.**
5. Journal `Started`. `SET GLOBAL innodb_fast_shutdown = 0` (a slow shutdown, which a jump across the 10.5 redo-log change needs), then `sc stop mysql`, `wait_for_service_state`, `assert_production_mariadb_stopped_for_cutover`. Confirm the error log ends with a clean shutdown. **Apache keeps running** (Q3), so sites show database errors meanwhile.
6. Journal `DbStopped`. Copy `mysql\data` → `mysql-incoming\data` (robocopy mirror, then the cold-snapshot file inventory compared with the source: every critical file present with the same size and hash). Copy the other carried-over items.
7. Journal `DataCopied`. Rename `mysql` → `mysql-previous-<old>`, then `mysql-incoming-<v>` → `mysql`. Same drive, so each rename is all-or-nothing. Journal `NewInPlace`.
8. `sc start mysql`; wait for the service and the port.
9. Run `mariadb-upgrade` against production (root, temporary credentials file). Journal `Upgraded`.
10. Verify: `VERSION()` is the target; schema and table counts equal the baseline; logins as in §5.4; no `[ERROR]` in the error log since start; HTTP health has no regression against the baseline (a regression is a failure, as in autopilot §3.6). Journal `Switched`.

**Failure after step 7:** stop MariaDB; rename `mysql` → `mysql-failed-<timestamp>` and `mysql-previous-<old>` → `mysql`; start; re-check against the baseline. The old data was never opened by the new server, so this is exact. **Failure at steps 5–6:** delete the incoming folder and start MariaDB again; nothing else changed. A crash is recovered from the journal plus what's on disk, as in the PHP mode.

**Manual rollback after a successful switch** is the same renames. The app first shows the switch time and says that changes since then will be lost. With `--dump-first` (ticked by default in the GUI), it dumps every database from the new server into `reports\` before rolling back, so specific data can be recovered by hand. Those dumps may not import into the old version as-is: 11.x writes `utf8mb4_uca1400_ai_ci` collations, which 10.4 doesn't know. Say so; don't promise more.

### 5.7 Test instances with MariaDB

Every switch in M4 runs against a test instance first, as PHP's did. `test-instance create` gains `--db-port`:

- copies the source's `mysql` folder **without `data`**;
- creates the instance's data from a `mariabackup` copy of the source (as in §5.4) or, offline, from the latest SQL backup imported into a fresh data folder made by the old version's `mysql_install_db.exe`;
- rewrites the instance's `my.ini` (port, `bind-address = 127.0.0.1`, paths) and points the instance's `php.ini`/sites at nothing new (the sites don't use it; only the switch does);
- runs that MariaDB as a process this app starts and stops, recorded in the marker.

A `DbControl` trait (`stop`, `start`, `is_running`, `describe`), with `ServiceMariaDb` and `InstanceMariaDb`, mirrors the PHP mode's `ApacheControl`.

### 5.8 Interaction with the full upgrade and other modes

- **This one is a blocker, not a warning.** After an update to, say, 11.8, a full upgrade to XAMPP 8.2.12 would put **10.4.32 programs on 11.8 data**, and the full upgrade carries `mysql\data` across by file copy. The audit and the automatic upgrade's pre-flight compare the staged tree's `mysqld --version` with the installed one and block if the staged one is older. The fix is either not to run the full upgrade, or (later) for the full upgrade to keep the newer `mysql` folder; that's a separate decision.
- The PHP mode and this mode don't touch each other's folders, but **only one component switch runs at a time**, and none starts while another component's journal is open, so baselines and rollbacks stay clear.
- Backups must exclude `mysql-previous-*` (a whole cold data folder) and `mysql-failed-*`. That needs `jobs::run_robocopy` to take several exclusions (shared groundwork).
- `discover.rs` doesn't filter the `sys` schema, which 10.6+ has. Add it to the system-database list, or backups and counts change after an upgrade.
- The app's own client calls (`configure_client`) will run the **new** `mysql.exe` after the switch. M0 confirms they still connect with the current options, including 11.4+'s TLS-by-default client behaviour against a passwordless or password root (`--ssl-verify-server-cert` is on by default in 11.4+ clients).

## 6. What changes between lines (shown on the Choose page; confirmed in M0)

| From → to | Notes to check and show |
|---|---|
| 10.4 → 10.5 | New InnoDB redo log format (no crash recovery from older logs, so a slow shutdown is needed). `mysql*` programs renamed to `mariadb*` (the old names are still shipped). |
| → 10.6 | `innodb_*` options removed; `sys` schema added; `utf8` means `utf8mb3`. |
| → 10.11 | More removed options; little behaviour change for typical PHP apps. |
| → 11.x | Optimizer cost model rewritten in 11.0 (query plans can change). Server TLS on by default, and the client verifies the certificate by default (11.4). Default collation `uca1400` for new tables (11.5+). |
| → 12.x | Check in M0. |

The page lists only the rows between the installed and the target line.

## 7. Safety model

| Phase | Production changes | Can cancel |
|---|---|---|
| Check | None | Yes |
| Prepare | None on disk. A short backup lock on MyISAM/Aria tables during `mariabackup` (§5.4), disclosed beforehand. | Yes |
| Switch 1–4 | None (incoming folder next to `mysql`; SQL backup) | Yes; the incoming folder is removed |
| Switch 5–6 | MariaDB stopped | No once the shutdown starts; failure starts the old MariaDB again |
| Switch 7 onwards | `mysql` folder swapped | No. Failure means automatic rollback (on by default). |
| Manual rollback | Data reverts to the switch time | Asks again, shows the switch time, dumps first by default |

Nothing is deleted except by Finalize, which asks again.

## 8. Where the code goes

```text
src/mariadb_update/
  mod.rs          MariaDbVersion, public API
  inventory.rs    the check (§4.1 page 1)
  support.rs      support table (§5.1)
  release.rs      pin, download, verify (§5.2)
  ini.rs          my.ini carry-over and option check (§5.3)
  prepare.rs      build the folder, rehearsal (§5.4)
  switch.rs       journal, switch, rollback, recover, finalize (§5.6)
  control.rs      DbControl: ServiceMariaDb, InstanceMariaDb (§5.7)
src-tauri/src/mariadb_update_commands.rs
ui/src/mariadb-update.ts
```

Changed elsewhere: `services` (a MariaDB-only resolver, `resolve_production_mariadb_service`, alongside the Apache one); `discover` (`sys`; a parsed MariaDB version); `jobs::run_robocopy` (several exclusions); `audit` and the autopilot pre-flight (the downgrade blocker, §5.8); `php_update::test_instance` (`--db-port`); `health` (an optional SQL-level check: counts and logins).

## 9. Milestones

| | What | Proof |
|---|---|---|
| **M0** | Research, no code: per target line, whether the zip keeps `mysqld.exe` and `mysql*.exe`; run XAMPP's stock 10.4 `my.ini` through each new `mysqld --help --verbose`; a real 10.4.32 → 10.11 / 11.4 / 11.8 / 12.3 upgrade on a copy of this machine's data (direct jump, `mariadb-upgrade`), timed; `mariabackup` from 10.4.32 against this data and how long the non-InnoDB lock lasts; the app's client options against an 11.4+ server; `mariadb-migrate-config-file`. Record in this file. | Notes here |
| **M1** | `mariadb check` (CLI and GUI page 1), parsed version, support table, `sys` filter, downgrade blocker in audit and pre-flight. | Unit tests; run against `D:\xampp` read-only |
| **M2** | Release list, pin, download, verify, extract. | Unit tests; hash-mismatch test |
| **M3** | Prepare: folder, `my.ini`, rehearsal on 3307, marker with hashes. | Real prepare against `D:\xampp` (fingerprint before and after: unchanged apart from the backup lock) |
| **M4** | Switch, rollback (`--dump-first`), recover, finalize; test instances with MariaDB. | Test instance: patch update, line jump, forced failure after the swap (corrupt `mariadb-upgrade.exe` in the prepared folder), a crash during the copy, manual rollback |
| **M5** | GUI pages 2–6 with a task list. | Playwright with a mocked backend; click-through against a test instance |
| **M6** | Windows VM with the official installer and a real service: line jump, forced failure, crash, rollback after writes (checks the warning is true), finalize. | Results here |

Testing rule as before: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run build`, `npm run test:ui` (or `scripts\check.ps1`) before each commit. GitHub CI stays manual-only. **Never stop or write to `D:\xampp`'s MariaDB in tests;** the rehearsal reads it through `mariabackup`, which M0 does once deliberately and records.

## 10. Decisions (taken 2026-10-31)

| | Question | Decision |
|---|---|---|
| **Q1** | Which line is the default? | **10.11.** It's the smallest step in behaviour from 10.4 for old PHP apps and is supported to Feb 2028. 11.4 / 11.8 / 12.3 are offered with the second confirmation and §6's notes. |
| **Q2** | How is the rehearsal copy taken? | **`mariabackup` on the live server**, with the brief MyISAM/Aria lock disclosed. Alternatives: (a) import the latest SQL dumps into a fresh old-version data folder (no lock, but it tests importing rather than the in-place upgrade, and dumps don't carry users and grants — historical lesson); (b) a cold copy, which means stopping production twice. |
| **Q3** | Stop Apache during the switch? | **No.** Sites show database errors for the downtime either way; stopping Apache too only adds a restart. Offer it as an option. |
| **Q4** | Rollback window | **Keep one previous folder until Finalize, as with PHP, but remind on every launch after 7 days** that rolling back loses everything since the switch. |
| **Q5** | Require a fresh SQL backup? | **Yes**, unless one is under an hour old. It's the only route to rescue data after a rollback. |
| **Q6** | Mode chooser | **Two levels.** The first chooser gets one **Update part of XAMPP** card; it opens a second screen with a card each for PHP, MariaDB and phpMyAdmin. Details in the phpMyAdmin plan §8.8. |

## 11. Survey notes (where things are in the code today)

- Services: `services.rs` `resolve_production_services` (100), `resolve_production_apache_service` (108), `find_owned_service` with `MYSQLD_EXE = "mysql\\bin\\mysqld.exe"`; there's no MariaDB-only resolver yet. `--defaults-file` is never read from the service command line; `my.ini` is always `mysql\bin\my.ini` (`production_endpoints.rs` 111, 283, 311). That's fine for this mode because the path stays the same.
- Stop checks: `assert_production_mariadb_stopped_for_cutover` (401), `wait_for_production_mariadb_quiescence` (426), `cutover_mysqld_block_reason` (346).
- Client: `production_endpoints::configure_client` (306–371); refuses `!include` and version groups.
- Dumps: `jobs::mysqldump_database` (485): `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4 --databases`. `backup::export_databases` uses `detected_databases`, which leaves out `phpmyadmin`; `sys` isn't filtered.
- Isolated DB: `test_db.rs` seeds from the staged XAMPP's `mysql\backup` template (official zips don't have one), port 3307, `OwnedProcess`, DPAPI admin secret, `mysqladmin shutdown`.
- Full upgrade data handling: cold snapshot `cutover_wizard/steps.rs` 1100–1170, promote 646–936, mirrors `mysql-data-recovery` into the new `mysql\data`. `my.ini` comes from the new XAMPP with paths rewritten; production's changes are only reported.
- Historical lessons kept here: never start an old version on new data; never hot-copy or merge data folders; shut down cleanly; `skip-name-resolve` breaks `pma@localhost`; logical dumps don't carry users and grants; MyISAM/Aria make `--single-transaction` dumps inconsistent under writes; `root@localhost`, `root@127.0.0.1` and `root@::1` are separate accounts.
