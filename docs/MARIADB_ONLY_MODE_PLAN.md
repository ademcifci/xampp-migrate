# MariaDB-only update mode — plan

**Status:** Implemented (CLI `mariadb ...` and the Update MariaDB screen); this plan's body is the original design. M0 research done (2026-10-31), results in §0.1. Decisions taken (§10). The groundwork shared with the phpMyAdmin mode is in [PHPMYADMIN_UPDATE_MODE_PLAN.md](PHPMYADMIN_UPDATE_MODE_PLAN.md) §8.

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
- `bin` includes `mariadb-upgrade.exe` and `mariadb-migrate-config-file.exe`. The second one isn't needed (M0, §0.1).

**The code** (more detail in the survey notes at the end, §11)

- There's no database driver: everything runs `mysql.exe`, `mysqldump.exe` and `mysqladmin.exe` from the install, via `production_endpoints::configure_client` (root over TCP, password in a temporary `--defaults-extra-file`).
- **Nothing runs `mysql_upgrade` / `mariadb-upgrade`,** and the MariaDB version is only ever kept as display text (`ComponentInfo.version_hint`). The full upgrade cold-copies `mysql\data` into the new tree. That works only because old and new are both 10.4.
- Reusable as they are: `find_owned_service(.., MYSQLD_EXE)`, `wait_for_service_state`, `assert_production_mariadb_stopped_for_cutover`, `wait_for_production_mariadb_quiescence`, `cutover_mysqld_block_reason`, `OwnedProcess`, the cold-snapshot copy (`robocopy_mirror_scoped` + `FileInventory::capture_for_cold_snapshot`), `backup::run_backup`, `config_diff::diff_ini`, `path_rewrite`, `health::probe_db_endpoint`, and the PHP mode's journal, lock and typed-folder patterns.

## 0.1 M0 results (2026-10-31)

Run on this machine against official zips and copies. `D:\xampp` was only read: its `my.ini`, its 10.4.32 programs and `mysql\backup` template (copied out), and file counts and sizes in `mysql\data`. Its MariaDB was never connected to, stopped or backed up, and no test server used its ports. The test harness is in `.local-work\mariadb-m0\` (not committed): `make-base.sh`, `upgrade.sh`, `edge.sh`, `pwclient.sh`, `backup-rehearsal.sh`.

**Releases tested:** 10.11.19, 11.4.13, 11.8.9 and 12.3.3, the newest of each LTS line on the REST API. For all four, the REST API's SHA-256, `sha256sums.txt` and the download agreed. Note that `sha256sums.txt` names files as `./mariadb-…zip`.

**Zip contents (all four):**

- `mysqld.exe`, `mysql.exe`, `mysqldump.exe`, `mysqladmin.exe`, `mysqlcheck.exe`, `mysql_upgrade.exe` and `mysql_install_db.exe` are all still shipped, along with the `mariadb*` names, `mariabackup.exe`, `share\english\errmsg.sys` and `lib\plugin\`. `mysqld.exe`/`mariadbd.exe` are 13 KB launchers for `server.dll` (XAMPP's 10.4 `mysqld.exe` is a 16 MB single file). **The service command line and every `mysql*.exe` call keep working on every line.**
- Each extracted build is about 290–325 MB, of which 70–95 MB is `.pdb` debug symbols. These can be left out of the prepared folder.
- `mariadb-upgrade-service.exe` (MariaDB's own in-place service upgrader) is in every zip. It isn't used, because it upgrades the live data folder in place and leaves nothing to roll back to.
- `mariadb-migrate-config-file.exe` is only in 11.8+ and is for MySQL → MariaDB option files. It isn't needed; `--help --verbose` does the job (below).

**XAMPP's 10.4.32 has `mariabackup.exe`,** so the rehearsal can use the old build's own backup tool as planned.

**`my.ini` (§5.3).** Production's `my.ini`, with paths rewritten, passes `--help --verbose` on all four lines with exit 0. Its only message is a note that the `key_buffer` prefix should be `key_buffer_size`. To check the check:

- **Removed options are warnings, not errors.** `innodb_log_files_in_group`, `innodb_buffer_pool_instances` and `innodb_page_cleaners` each give exit 0 with `[Warning] '…' was removed. It does nothing now…`.
- **Only unknown options fail,** with exit 7 and `[ERROR] … unknown variable 'x=1'`.
- So §5.3 must parse the warnings and notes as well as the exit code.

Effective defaults with this `my.ini` (help output, then confirmed on the running servers):

| | 10.11 | 11.4 | 11.8 | 12.3 |
|---|---|---|---|---|
| `character_set_server` / `collation_server` | latin1 / latin1_swedish_ci | latin1 / latin1_swedish_ci | **utf8mb4 / utf8mb4_uca1400_ai_ci** | **utf8mb4 / utf8mb4_uca1400_ai_ci** |
| `innodb_snapshot_isolation` | OFF | OFF | **ON** | **ON** |
| Server TLS (`have_ssl`) | DISABLED | **YES** (auto certificate) | YES | YES |
| `sql_mode` | production's explicit value is kept | same | same | same |

**Direct upgrade from 10.4.32 (§5.4, §5.6).** A 10.4.32 data folder was built from XAMPP's template plus synthetic data:

- data: InnoDB, MyISAM, Aria and partitioned tables; full-text indexes, zero dates, latin1/utf8/utf8mb4 content and an emoji
- objects: a view, a procedure, a function, a trigger and an event
- users: password users at `localhost` and `127.0.0.1`, plus `pma@localhost`

Each line then started on a copy and ran `mariadb-upgrade`, with these results:

- **Every line upgraded directly.** `mariadb-upgrade` exited 0 and `mariadb-check --all-databases` was clean. Row counts, the emoji's bytes, full-text search, the view, routines, the trigger and the event all survived. Logins worked from the new client and from XAMPP's PHP 8.2 `mysqli`/PDO, by `localhost` and by `127.0.0.1`.
- **The first start always logs `[ERROR]` lines** (`Incorrect definition of table mysql.event …`), and the event scheduler stays disabled until a restart. `mariadb-upgrade` also prints a harmless definer warning for `mariadb.sys`. **So the "no `[ERROR]`" check must read the log of a restart after `mariadb-upgrade`, not the first start.** After a restart, every line's log was clean.
- **`mariadb-upgrade` adds a `sys` schema** (about 100 views and 1 table). Schema and table checks must be "everything in the baseline is still present", not equality.
- **A normal fast shutdown (`innodb_fast_shutdown = 1`, what `sc stop` does) is enough.** The new server logs `Upgrading redo log` and carries on. The planned slow shutdown is kept as cheap insurance, not because it's required.
- **A crashed 10.4 is refused safely.** The new server exits with `Upgrade after a crash is not supported … start up and shut down MariaDB 10.4`. 10.4 then crash-recovered that same folder with all rows intact. So if the new server refuses to start, starting the old one again is safe.
- **10.4 can't open upgraded data,** which confirms §1. It refused 10.11 data (`Unsupported redo log format`) and 11.8 data (`Unable to open undo tablespace`).
- **Timings here:** a 49 MB copy takes 0.2 s; the server starts in 0.7–1.2 s; `mariadb-upgrade` takes 3–5 s (4.8 s with 2,200 tables); a clean stop takes 3.2 s.

**The app's client calls (§5.8).** `configure_client`'s arguments (`--protocol=tcp --host=127.0.0.1 --port --user=root`) were tested against 11.4 and 12.3:

- **Passwordless root connects, but 11.4+ clients print `WARNING: option --ssl-verify-server-cert is disabled, because of an insecure passwordless login.` on stderr.** The exit code is 0. The app judges client results by exit code and only shows stderr on failure, so nothing breaks. New code must not treat stderr output as an error.
- **Password root through `--defaults-extra-file`** connects over verified TLS with no warning on `mysql`, `mysqldump` (the app's exact options) and `mysqladmin`. A wrong password still fails with exit 1.
- XAMPP's old 10.4 `mysql.exe` also connects to 11.4/12.3.

**Dumps from the new server into 10.4 (rollback `--dump-first`, §5.6).** Taken from 11.8 and imported into 10.4.32:

1. **The first line of a new dump is `/*M!999999\- enable the sandbox mode */`, which 10.4.32's client rejects** (`Unknown command '\-'`).
2. **Tables created on 11.8+ use `utf8mb4_uca1400_ai_ci`, and 10.4 rejects that collation** (`ERROR 1273 Unknown collation`).

With line 1 removed and the collation rewritten to `utf8mb4_unicode_520_ci`, the import succeeded. Tables that existed before the switch keep their old collation and dump without `uca1400`.

**Rehearsal copy with `mariabackup` (§5.4, Q2).** Tested on a synthetic 10.4.32 server shaped like production: 2,160 MyISAM tables and 122 MB of non-InnoDB files, with a writer inserting into MyISAM and InnoDB throughout.

- 10.4.32's `mariabackup --backup` uses `BACKUP STAGE` locks and finished in 5.4 s.
- **Writes stalled once, for 4.2 s, while non-InnoDB files were copied.** At 28 MB of non-InnoDB files, the stall was 3.2 s, so table count matters about as much as size.
- `--prepare` with 10.4 took 1 s. 11.8 and 12.3 then started on the prepared copy, and `mariadb-upgrade` passed with `mariadb-check` clean on 2,216 tables.

**Production facts (file-level only):**

- 94 databases: 2,595 `.frm`, 415 `.ibd`, **2,145 MyISAM tables** (82.8 MB `.MYD` plus 22.9 MB `.MYI`) and 24 Aria tables (the `mysql` schema).
- `my.ini` has no `plugin-load`, encryption, Galera or binary log. (`server-id = 1` is set, but there's no `log-bin`.)
- `sql_mode` is set explicitly to `NO_ZERO_IN_DATE,NO_ZERO_DATE,NO_ENGINE_SUBSTITUTION`.
- **Expect about 4–5 s of stalled writes on this machine during prepare's backup.**

**Not done in M0:**

- The planned `mariabackup` of `D:\xampp`'s live server. **Dropped by the user (2026-10-31):** nothing in this mode is tested against production; real-server runs happen on the Windows VM (M6). The synthetic run above covers the mechanics.
- The 12.x release notes (§6).
- `sql_mode` behaviour when `my.ini` doesn't set it.

**Design changes that follow (applied to the sections below):**

- §5.3 parses warnings and notes as well as exit codes, and renames prefixes (`key_buffer` → `key_buffer_size`) rather than commenting them out.
- For 11.8+ targets, pin `character-set-server`, `collation-server` and `innodb_snapshot_isolation = OFF` to the old values. Each pin is shown and can be removed.
- After `mariadb-upgrade`, restart, then check the log from that restart.
- Count checks are superset checks.
- `--dump-first` dumps get an optional "for 10.4" copy with line 1 removed and `uca1400` collations rewritten.
- Leave the `.pdb` files out of the prepared build.

## 0.2 M1 as built (2026-10-31)

- **`src/mariadb_update/`:**
  - `mod.rs` parses `mysqld --version` banners (MariaDB, or refused MySQL) and holds `downgrade_blocker`.
  - `support.rs` holds the support table: built in, recorded 2026-10-31, with the `mariadb-support.json` work-folder override. It also lists the newer supported lines to move to, with 10.11 offered first (Q1) and later lines flagged as skipping lines.
  - `inventory.rs` is the check.
- **The check never connects to MariaDB** (user decision). It reads:
  - the version banner;
  - the service's `--defaults-file`;
  - `my.ini`, refusing `!include`, version groups, `plugin-load`, encryption, `wsrep`, a host-name bind, and a basedir or datadir outside `mysql`;
  - the data folder's file names and sizes, which give database and InnoDB/MyISAM/Aria counts and the non-InnoDB bytes behind the `mariabackup` pause estimate;
  - the extra items in `mysql` that will be carried over;
  - leftover `mysql-previous/incoming/failed-*` folders;
  - the newest backup manifest.
- **The downgrade blocker** is a Blocker in the audit, a Fail in the automatic upgrade's pre-flight and a Blocker in the cutover gates. The audit also warns when the installed line is end of life or near it, as it does for PHP. The `sys` filter already existed in `discover.rs`.
- **Front ends:** CLI `mariadb check`, Tauri `mariadb_check`, and GUI page "Check MariaDB" behind the now-enabled MariaDB card. `component_versions` uses the shared banner parser.
- **Not in M1:** refreshing the support table from the REST API. That goes with M2's online release list.
- **Run against `D:\xampp` read-only:** 10.4.32, end of life, service `mysql` with this install's `my.ini`, 92 databases (415 InnoDB, 2,145 MyISAM and 24 Aria tables), `data-staging-backup` listed as carried over, no blockers.

## 0.3 M2 as built (2026-10-31)

- **`src/mariadb_update/release.rs`, CLI only:**
  - `mariadb release list [--online]`
  - `mariadb release pin <line|version> [--approve]`
  - `mariadb download <version|line>`

  The GUI's choose-a-version page stays in M5.
- **Data source.** One REST call per line (`/rest-api/mariadb/<line>/`) returns every release with its files and checksums. Only general-availability releases are kept: names ending "RC", "Preview", "Alpha" or "Beta" are dropped, as are releases with no `-winx64.zip` or a malformed SHA-256. Folder entries such as `yum/` have `null` checksums, so checksums are parsed as optional.
- **Pinning:**
  - Pinning needs a supported long-term line in the support table; ended, rolling and unknown lines are refused. A line pins its newest release; an exact version can be any general-availability release of the line.
  - The REST SHA-256 must equal `sha256sums.txt` (`./name` format) on archive.mariadb.org, and the download must match both.
  - Download addresses are archive.mariadb.org, then `mirror.mariadb.org`, which redirects to third-party HTTPS mirrors. Only `https://` addresses are tried, and the pinned hash is what's trusted.
- **Download and extract.** Every use re-hashes the cached zip, and a mismatch is deleted. Extraction goes through `stage::extract_zip` into a `.partial` folder. The zip must contain exactly one folder, `mariadb-<v>-winx64`, which becomes `mariadb-staged\mariadb-<v>`. Required files: the `mysql*` programs, `mariadb-upgrade`, `mariadb-check`, `errmsg.sys` and `lib\plugin\`.
- **Online list.** It writes mariadb.org's current long-term lines and end-of-life dates to `mariadb-support.json`, keeping any other entries there.
- **Live qualification** (throwaway work folder):
  - Pinning 10.11 (→ 10.11.19) and 11.4.12 passed.
  - 10.6 (ended) and 11.8.1 (RC) were refused.
  - The extracted 10.11.19 `mysqld --version` ran.
  - With the archive address broken, the mirror fallback downloaded a file with the right hash.
  - A tampered cached zip was deleted and refused.

## 0.4 M3 as built (2026-10-31)

**Test instances with MariaDB (§5.7, brought forward from M4 because prepare needs a source server that isn't production):**

- `php test-instance create --to <dir> --port 8181 --db-port 3308` copies the source's `mysql` folder without `data`. It builds the data folder from XAMPP's empty template (`mysql\backup`) and refuses if there's no template; live data is never used.
- It rewrites `my.ini` to the copy, the given port everywhere and `bind-address = 127.0.0.1`. It refuses if any active line still names the source, matching at path boundaries.
- `mariadb test-instance start|stop` runs that server as a tracked process (`OwnedProcess`). Stop uses `mysqladmin shutdown` and force-stops only its own PID, and only if the shutdown fails.
- `control.rs` has `DbControl` with `InstanceMariaDb` and `ServiceMariaDb`, and `for_install()` picks one. The check accepts an instance's process in place of a service.

**`my.ini` (`ini.rs`, §5.3):**

- `retarget()` points a copy at other folders, mapping data first, then tmp, then `mysql`. It forces `datadir`, `port` and a loopback bind, and refuses leftover install paths outside the targets.
- Every `--help --verbose` run uses a copy aimed at an empty scratch data folder, because the server opens `mysql.plugin` even for `--help`.
- `prepare()` handles the new server's complaints:
  - unknown options (`[ERROR] … unknown variable`) and removed or deprecated ones (`[Warning] '…' was removed|is deprecated`) are commented out with a reason;
  - prefixes (`[Note] Using unique option prefix 'x' … full name 'y'`) are renamed, in server groups only.
- Then it compares the old and new servers' effective values. Where `my.ini` doesn't set them, it pins `sql_mode`, `character_set_server`, `collation_server` and `innodb_snapshot_isolation` (absent in 10.x, so OFF) to the old values, then re-checks.

**Prepare (`prepare.rs`, §5.4), `mariadb prepare <version> [--rehearsal-port 3307] [--keep-rehearsal]`:**

- **Gates:** no check blockers; the target is newer, with no downgrade or sideways move; the rehearsal port is free; the source server is running.
- **The prepared folder:**
  - it's built at `mariadb-prepared\mariadb-<v>` from the extraction without `.pdb` files;
  - carry-over copies what's only in the old `mysql` folder, but never `data`, `lib`, `share`, `include` or old `bin` programs (`exe`, `dll`, `pdb`, `pl`, `lib`), and never over a release file;
  - `bin\my.ini` comes from `ini.rs`;
  - a full file-hash inventory is saved and re-verified after the rehearsal.
- **The rehearsal:**
  - The old `mariabackup --backup` runs against the running server, with a password if given in a temporary copy of `my.ini` that's removed straight after. Then `--prepare`.
  - The old server starts on the copy and runs `mysqlcheck --all-databases --check`; that's the baseline.
  - The new server starts on the copy. `mariadb-upgrade` runs, then a restart.
  - Checks: `VERSION()`; every `.frm` table on the copy is present in `information_schema` (orphaned `#sql-*` files are ignored); `mariadb-check` errors not in the baseline; `[ERROR]` lines since the restart, except those naming baseline tables; logins for root and each local WordPress site's `DB_USER`, using credentials from a temporary defaults file.
  - Clean shutdown with `innodb_fast_shutdown = 0`.
- **The marker** `mariadb-prepared\mariadb-<v>.json` records the versions, the hash of the source `my.ini`, the inventory path, the `my.ini` changes, the carried items, the rehearsal results and timings, a downtime estimate, `ready` and the findings.

**Test-instance qualification:**

- Source: an instance made from `D:\xampp` (file reads only), seeded with M0's synthetic data plus 200 MyISAM tables (227 tables in total) and a WordPress `wp-config.php`.
- Prepare to 10.11.19 passed in 27 s: 227 tables present, no table errors, a clean log after the restart, root and the site login checked, `key_buffer` renamed, the install's items carried over, about 10 s downtime estimated.
- Prepare to 11.8.9 passed with the three default pins.
- Negative run:
  - a second site with a wrong password blocked;
  - a deliberately damaged MyISAM index was reported as already damaged in the baseline (a warning, not a new error, after the log filter);
  - `innodb_log_files_in_group` was commented out;
  - with the source stopped, prepare blocked without leaving rehearsal data.
- Production's MariaDB programs, template, `my.ini` and data listing fingerprinted the same before and after, and its service ran throughout.

## 0.5 M4 as built (2026-10-31)

**Commands (CLI; `switch.rs`):**

- `mariadb switch <v> --approve --confirm-root <folder> [--no-auto-rollback]`
- `mariadb rollback --approve --confirm-root <folder> [--dump-first]`
- `mariadb finalize [--delete-old --confirm-root <folder> --approve]` (a real install also needs `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`)
- `mariadb status`

A real install also needs `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` and administrator rights; test instances use their own process. The root password, if set, comes from `XAMPP_TOOLBOX_DB_PASSWORD`.

**Gates:**

- the production and work-folder locks, and no other component's journal open;
- no unreadable or open MariaDB journal, and no `mysql-previous-*` folder;
- a preparation that is `ready`, for this install, from the current version, with an unchanged `my.ini` hash and every prepared file matching its hash;
- the server running;
- free space for the data plus the build plus 1 GB.

**Steps, as §5.6:**

1. A verified incoming copy (`component_swap::copy_verified`), made while MariaDB runs.
2. An SQL backup of every database, including `phpmyadmin`, unless a complete one of this install is under an hour old (Q5). A partial backup blocks.
3. Baselines: table list and HTTP probes. This is the last point to cancel.
4. Journal `Started`. `innodb_fast_shutdown = 0`, then stop. The log must show `Shutdown complete`.
5. Copy `data` to incoming and verify it with the cold-snapshot inventory (`DataCopied`).
6. Two renames, each journaled (`OldMovedAside`, then `NewInPlace`); `switched_at` is recorded.
7. Start (`DbStarted`), `mariadb-upgrade`, restart (`Upgraded`).
8. Verify: the version; every baseline table present; no `[ERROR]` since the restart, except lines naming tables the rehearsal's baseline already reported as damaged; each local WordPress login; no HTTP regression. Then `Switched`.

**Failures and rollback:**

- A failure before the first rename always undoes the stop.
- After the swap, the switch rolls back unless `--no-auto-rollback` is given.
- Rollback, also used for recovery after a crash, works from the journal plus what's on disk:
  - the new folder becomes `mysql-failed-<v>-<time>`, kept, not deleted;
  - `mysql-previous-<old>` returns;
  - a leftover incoming folder is removed;
  - `mysqld --version` must equal the old version before anything starts.
- `--dump-first` dumps every database from the running new server into `reports\mariadb-rollback-<time>\`, plus a copy for the old version with the sandbox-mode line removed and `utf8mb3/4_uca1400_*` collations changed to `*_unicode_520_ci` (M0).
- Finalize archives the journal. With `--delete-old` it deletes only `mysql-previous-*` or `mysql-failed-*` folders directly inside the install.

**Test-instance qualification** (the instance from §0.4):

- **Line jump.** 10.4.32 → 11.8.9 switched in 59 s, about 18 s of it the SQL backup. Data, routines and the pins were in place.
- **Manual rollback.** After writing a row and a new database on 11.8, `rollback --dump-first` returned 10.4.32 with the original data. The post-switch writes were gone, as warned; the dump contained them; the 10.4 copy had no sandbox line.
- **Forced failure after the swap.** A site login broken after prepare rolled back automatically to 10.4.32 with the data intact, keeping `mysql-failed-10.11.19-…`.
- **Refusals:**
  - `my.ini` edited after prepare;
  - a not-ready preparation;
  - a wrong typed folder;
  - a missing `--approve`;
  - `finalize --delete-old` without the typed folder;
  - a second switch while one was open;
  - a new switch with `mysql-previous-*` still present.
- **Success.** The final 10.4.32 → 10.11.19 switch passed, and the check then reported 10.11 as supported, with the leftover-folder warning.
- **Not done live:** killing the process mid-copy. Recovery from each interrupted step (between the renames, after the second rename before its journal write, during the copy, missing folders, wrong version) is covered by unit tests with a fake server.
- Production's fingerprint was unchanged.

## 0.6 M5 as built (2026-11-01)

**Tauri commands** (`src-tauri/src/mariadb_update_commands.rs`):

- `mariadb_status`, `mariadb_list_releases`, `mariadb_pin_release`, `mariadb_prepare`, `mariadb_prepared`, `mariadb_switch`, `mariadb_rollback`, `mariadb_finalize`, plus the existing `mariadb_check`.
- Switch, rollback and deleting finalize check the typed folder in the command, which stands in for the CLI's production opt-in. The library still requires administrator rights for a real service.
- Root passwords arrive per call and are never stored.

**The page** (`ui/src/mariadb-update.ts`; the card is now "Update MariaDB only"), one screen, with each step revealed in turn:

1. **The check**, then the **versions** section: each supported target line with its newest release (after "Check mariadb.org"), its downloaded and verified pins, and buttons to download and verify, then prepare. 10.11 is marked recommended.
2. **The line-skip confirmation.** For a target that skips lines, the §6 notes for every line passed are listed, and Prepare needs a checkbox.
3. **Prepare**: an optional root password, cleared when the step starts; progress with Cancel.
4. **Review**: the rehearsal summary, expected downtime and findings. A passing preparation focuses **Ready to switch**: the downtime, the backup, "rolling back later loses writes since the switch", a reviewed checkbox, automatic rollback (on), the typed folder and the password.
5. **Switching**: an 8-task list driven by `Step <n> of 8:` progress. The order and the Cancel cut-off are shared constants: `SWITCH_TASKS` / `LAST_CANCELLABLE_TASK` in `switch.rs`, mirrored in the TS. Cancel is turned off from task 4, when the stop begins.
6. **Result**: the running version and kept folder.
   - **Put my old MariaDB back**: the warning includes the switch time; dump-first is ticked by default; the typed folder and password are required.
   - **Finalize**: deleting the kept folder needs the typed folder.
   - An interrupted update opens straight on recovery, with no new versions and no finalize. Seven days after a switch, the summary points out what rolling back would lose (Q4).

**Checks:** the Playwright flow test (`testMariaDbUpdateFlow`) runs against a mocked backend and covers:

- the online list, pinning the exact version and the line-skip gating;
- the password cleared and sent once, and prepare cancellation;
- the review and switch gating, the task list with Cancel disabled at the stop, and the arguments sent;
- rollback with dump-first and finalize with delete;
- a failed switch, recovery on launch and the 7-day reminder.

The full UI suite (583 checks), workspace tests, Clippy and packaging regression all passed.

**Not done:** clicking through the real app against a test instance (it needs someone at the window) and the VM (M6). No version bump or installer yet.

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
xampp-toolbox mariadb check
xampp-toolbox mariadb release list [--online] | pin <line|version> [--approve]
xampp-toolbox mariadb prepare <version> [--rehearsal-port 3307]
xampp-toolbox mariadb switch <version> --approve     # + XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1 on a real install
xampp-toolbox mariadb rollback --approve [--dump-first]
xampp-toolbox mariadb finalize [--delete-old]
xampp-toolbox mariadb status
xampp-toolbox test-instance create --to <dir> --port 8181 --db-port 3308   # §5.7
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

1. **Find options the new server rejects or deprecates.** Run the new `mysqld.exe --defaults-file=<ini> --help --verbose`. An unknown variable gives exit 7 and `[ERROR] … unknown variable 'x=…'`. A removed option still gives exit 0, with `[Warning] '…' was removed`, and a prefix gives `[Note] Using unique option prefix '…'` (M0). Comment out each one rejected or removed, with `# xampp-toolbox: removed in MariaDB X (was: …)`, and run it again until it's clean. Rename a prefix to its full name (`key_buffer` → `key_buffer_size`) instead of commenting it out. List every change. This is the counterpart of PHP's deprecated-setting handling, and it doesn't need a list of options per version. M0 runs it against XAMPP's stock 10.4 `my.ini` for each target line. Candidates to look at: `innodb_log_files_in_group`, `innodb_buffer_pool_instances`, `innodb_page_cleaners`, and `key_buffer` / `read_buffer` written as prefixes.
2. **Keep the setting that matters most to existing sites:** `sql_mode` stays as the user set it. If it isn't set, **pin the old default** explicitly (`STRICT_TRANS_TABLES,ERROR_FOR_DIVISION_BY_ZERO,NO_AUTO_CREATE_USER,NO_ENGINE_SUBSTITUTION` for 10.4, with `NO_AUTO_CREATE_USER` dropped if the new server rejects it), so that apps don't start failing on stricter defaults. Do the same for `character-set-server` / `collation-server` when the target is 11.8 or later (M0: 11.4 still defaults to latin1), so new tables match old ones and can still be dumped back into 10.4. For the same targets, pin `innodb_snapshot_isolation = OFF`, which 11.8 turned on and which can make existing transactions fail with "record has changed since last read". Each pin is shown and can be removed.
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
4. Run the new `mariadb-upgrade` against port 3307. A non-zero exit blocks. Then **restart the server**: the first start always logs `[ERROR]` lines about `mysql.event` and disables the event scheduler until a restart (M0).
5. Checks, all against 3307:
   - `SELECT VERSION()` is the target;
   - every schema and table counted on production (`information_schema`, taken in step 1) is present. This is a superset check: `mariadb-upgrade` adds `sys`;
   - `mariadb-check --all-databases --check` has no errors (corrupt tables are named; ones already corrupt on production are a warning, not a blocker, so the baseline is taken from production with `--check` on the copy before the upgrade if needed);
   - the error log **since the restart in step 4** has no `[ERROR]` lines;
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
9. Run `mariadb-upgrade` against production (root, temporary credentials file), then restart the service (§5.4 step 4). Journal `Upgraded`.
10. Verify: `VERSION()` is the target; every baseline schema and table is present (superset, since `sys` is new); logins as in §5.4; no `[ERROR]` in the error log since the restart; HTTP health has no regression against the baseline (a regression is a failure, as in autopilot §3.6). Journal `Switched`.

**Failure after step 7:** stop MariaDB; rename `mysql` → `mysql-failed-<timestamp>` and `mysql-previous-<old>` → `mysql`; start; re-check against the baseline. The old data was never opened by the new server, so this is exact. **Failure at steps 5–6:** delete the incoming folder and start MariaDB again; nothing else changed. A crash is recovered from the journal plus what's on disk, as in the PHP mode.

**Manual rollback after a successful switch** is the same renames. The app first shows the switch time and says that changes since then will be lost. With `--dump-first` (ticked by default in the GUI), it dumps every database from the new server into `reports\` before rolling back, so specific data can be recovered by hand. Those dumps don't import into 10.4 as-is (M0): their first line, the sandbox-mode comment, is rejected by 10.4's client, and tables created on 11.8+ use `utf8mb4_uca1400_ai_ci`, which 10.4 doesn't know. Write a second copy for 10.4 with line 1 removed and that collation rewritten to `utf8mb4_unicode_520_ci`. M0 imported one successfully. Say that it's a best effort; don't promise more.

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
| 10.4 → 10.5 | New InnoDB redo log format. A crashed 10.4 is refused (M0), so the old server must shut down cleanly; a normal shutdown is enough. `mysql*` programs renamed to `mariadb*` (the old names are still shipped). |
| → 10.6 | `innodb_*` options removed (warnings only); `sys` schema added; `utf8` means `utf8mb3`. |
| → 10.11 | More removed options; little behaviour change for typical PHP apps. |
| → 11.x | Optimizer cost model rewritten in 11.0 (query plans can change). Server TLS on by default, and the client verifies the certificate by default (11.4). New dumps start with a line 10.4 can't read. |
| → 11.8 | Default `utf8mb4` / `utf8mb4_uca1400_ai_ci` for new tables and `innodb_snapshot_isolation = ON` (M0; pinned back by §5.3). |
| → 12.x | Nothing different from 11.8 in what M0 tested; release notes not yet reviewed. |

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
| **M0** | **Done 2026-10-31 (§0.1)**; the production `mariabackup` read was dropped. Research, no code: per target line, whether the zip keeps `mysqld.exe` and `mysql*.exe`; run XAMPP's stock 10.4 `my.ini` through each new `mysqld --help --verbose`; a real 10.4.32 → 10.11 / 11.4 / 11.8 / 12.3 upgrade on a copy of this machine's data (direct jump, `mariadb-upgrade`), timed; `mariabackup` from 10.4.32 against this data and how long the non-InnoDB lock lasts; the app's client options against an 11.4+ server; `mariadb-migrate-config-file`. Record in this file. | Notes here |
| **M1** | **Done 2026-10-31.** `mariadb check` (CLI and GUI page 1), parsed version, support table, `sys` filter, downgrade blocker in audit and pre-flight. | Unit tests; run against `D:\xampp` read-only |
| **M2** | **Done 2026-10-31 (§0.3).** Release list, pin, download, verify, extract. | Unit tests; hash-mismatch test |
| **M3** | **Done 2026-10-31 (§0.4).** Prepare: folder, `my.ini`, rehearsal on 3307, marker with hashes. | Prepare against a test instance with MariaDB (§5.7) here; the real-service prepare runs on the VM (M6). Never against `D:\xampp`. |
| **M4** | **Done 2026-10-31 (§0.5)**, except a live mid-copy kill (unit-tested). Switch, rollback (`--dump-first`), recover, finalize; test instances with MariaDB. | Test instance: patch update, line jump, forced failure after the swap (corrupt `mariadb-upgrade.exe` in the prepared folder), a crash during the copy, manual rollback |
| **M5** | **Done 2026-11-01 (§0.6)** with mocked-backend tests; real-app click-through pending. GUI pages 2–6 with a task list. | Playwright with a mocked backend; click-through against a test instance |
| **M6** | Windows VM with the official installer and a real service: line jump, forced failure, crash, rollback after writes (checks the warning is true), finalize. | Results here |

Testing rule as before: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run build`, `npm run test:ui` (or `scripts\check.ps1`) before each commit. GitHub CI runs on pushes to main/master, pull requests, and manual dispatch. **Never connect to, back up, stop or write to `D:\xampp`'s MariaDB in tests** (user decision, 2026-10-31). Reading its files (version banner, `my.ini`, sizes) is fine. Anything that needs a live server uses test instances here and the Windows VM for the real service.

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
- Client: `production_endpoints::configure_client` (306–371); refuses `!include` and version groups. `mariadb_update::switch::sql` / `sql_at` pass `--default-character-set=utf8mb4` and decode the reply strictly (a non-UTF-8 reply is an error that says so), so `SHOW DATABASES` there matches the backup's own listing for a name like `café`.
- Dumps: `jobs::mysqldump_database` (485): `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4 --databases`. `backup::export_databases` uses `detected_databases`, which leaves out `phpmyadmin`; `sys` isn't filtered.
- Isolated DB: `test_db.rs` seeds from the staged XAMPP's `mysql\backup` template (official zips don't have one), port 3307, `OwnedProcess`, DPAPI admin secret, `mysqladmin shutdown`.
- Full upgrade data handling: cold snapshot `cutover_wizard/steps.rs` 1100–1170, promote 646–936, mirrors `mysql-data-recovery` into the new `mysql\data`. `my.ini` comes from the new XAMPP with paths rewritten; production's changes are only reported.
- Historical lessons kept here: never start an old version on new data; never hot-copy or merge data folders; shut down cleanly; `skip-name-resolve` breaks `pma@localhost`; logical dumps don't carry users and grants; MyISAM/Aria make `--single-transaction` dumps inconsistent under writes; `root@localhost`, `root@127.0.0.1` and `root@::1` are separate accounts.
