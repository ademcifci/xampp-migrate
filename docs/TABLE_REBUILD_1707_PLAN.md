# Plan: "Table rebuild required" (1707) export failures, and the stopped full upgrade

Status: implemented in source on 2026-11-22; included in later releases. See [Implementation notes](#implementation-notes)
for where it differs from the plan below.

## What happened

The automatic full upgrade started on 2026-11-21 stopped at **Run the pre-flight gates** with
`NO_GO` (report: `%LOCALAPPDATA%\xampp-toolbox-work\reports\CutoverGates-20261121-134607\gates-report.json`).
Two separate blockers:

1. **MariaDB version after the full upgrade**: the install runs MariaDB 10.4.32, newer than the
   10.4.28 in the XAMPP package. This blocker works as designed: the full upgrade would downgrade
   the server. Nothing the user does on this screen can clear it.
2. **Backup verify**: two databases failed to export with error 1707:
   - `joomla15`: `SHOW CREATE TABLE jos_categories` gives "Table rebuild required. Please do
     ALTER TABLE `joomla15.jos_categories` FORCE or dump/reload to fix it!"
   - `work_db`: the same error for `trip_comments`.

The "Databases that couldn't be backed up" screen put both under "These failed for a reason that
repairing or leaving out doesn't fix", so the user has no action to take in the app.

## Root causes in the code

### A. 1707 is not classified as fixable

`is_corruption_signature` ([src/cutover_wizard/repair.rs:42](../src/cutover_wizard/repair.rs#L42))
matches only error 1932 or "doesn't exist in engine". Every other failure gets `can_repair = false`
in both callers:

- [src/autopilot/failed_exports.rs:62](../src/autopilot/failed_exports.rs#L62) (automatic full upgrade)
- [src/mariadb_update/failed_exports.rs:122](../src/mariadb_update/failed_exports.rs#L122) (MariaDB-only update)

The resolve path then refuses any action other than `LeaveFailing` for those databases
([src/autopilot/failed_exports.rs:177](../src/autopilot/failed_exports.rs#L177)).

Error 1707 (`ER_TABLE_NEEDS_REBUILD`) is not corruption. The server is saying that the table's
definition (`.frm`) was written by an older server in a format it will no longer describe. Typical
causes are columns in a pre-5.0 format (old DECIMAL, old VARCHAR or temporal types) in tables
created long ago. `jos_categories` comes from Joomla 1.5 (about 2008), which fits. The data is
intact, and the fix the server names, `ALTER TABLE … FORCE`, rebuilds the table in the current
format without changing its contents.

Treating 1707 like 1932 would be wrong, though:

- The repair warning ("changes your live database and often can't fix this kind of damage in
  InnoDB tables") is the wrong message. A rebuild is routine and almost always works.
- "Leave it out of the backup" should not be offered as an equal choice. For 1707 it gives up a
  backup that one safe command would make possible.

### B. The screen hides the blocker that matters most

The MariaDB downgrade blocker makes the full upgrade impossible on this install, whatever happens
to the exports. The page shows it only in the middle of one long sentence and then asks the user
to fix databases and Resume. Resuming will hit `NO_GO` again on the version check.

Also to check: the version check lives in `run_gates_scoped`
([src/cutover.rs:173](../src/cutover.rs#L173)), which runs **after** the full backup. A blocker
that is known before any work starts should stop the run before the backup takes time and disk
space.

## Fix plan

### 1. Add a "needs rebuild" failure kind (library)

In `src/cutover_wizard/repair.rs`:

- Add `is_rebuild_signature(error) -> bool`. It matches `\berror\b … \b1707\b` with the same
  "follows the word error, no other number between" rule as 1932, or the text
  `Table rebuild required`. Unit tests should use the exact strings from this incident, plus
  negatives (1707 inside a size, hash, path, or database name).
- Replace `can_repair: bool` on `FailedExport` (both modules) with a kind:
  `fix: "rebuild" | "repair" | "none"`. Keep `can_repair` as a derived field for one release if
  anything else reads it. Check `ui/src` and the Tauri commands.
- Extract the table names from the error (`` `db.table` `` in the "ALTER TABLE … FORCE" hint, or
  the `show create table` name with the database from the record). They are for display only. The
  list of tables to rebuild comes from step 2.

### 2. Rebuild action

Add `rebuild_database(production_root, database, password, allow_unverified_server)` next to
`repair_database`:

1. Same safety checks as repair: name doesn't start with `-`, `require_repair_target` just before
   anything is sent, administrator rights, and the XAMPP folder typed to confirm. Reuse the
   existing authorization path in `resolve` rather than adding a new consent flow.
2. **Find every table that needs a rebuild, read-only.** mysqldump stops at the first bad table,
   so there may be more than the one shown. Run `mariadb-check --check-upgrade --databases <db>`
   (read-only: no `--auto-repair`). Collect every table whose status says it needs an upgrade or
   rebuild, using the same line parsing as `table_errors`.
3. **Check disk space.** `ALTER … FORCE` copies the table. For each table, require free space on
   the data drive of at least its `data_length + index_length` from `information_schema.TABLES`
   (if the server can report it), plus a margin. Refuse with a clear message if there isn't
   enough.
4. For each table, run `ALTER TABLE \`db\`.\`t\` FORCE` with properly escaped identifiers. Allow
   cancelling between tables. Stop at the first failure and report which tables were rebuilt and
   which weren't.
5. Re-run step 2 and report what is still not OK.

Add `CorruptDbAction::Rebuild` (or a separate `ExportFixAction` enum if renaming the existing one
is cleaner) and allow it in `resolve` only when `fix == "rebuild"`. Keep the rule that nothing is
half-applied: validate every choice before any command runs. Exclude stays allowed for 1707, but
only as the second option.

Decide while implementing: should `Repair` also be accepted for 1707? `mariadb-check
--auto-repair` does rebuild tables that report "rebuild required", but the explicit path gives
better reporting and the disk-space check. Recommendation: accept only `Rebuild` for 1707.

### 3. UI (`ui/src/failed-exports.ts`)

Show three groups in this order: "Need a rebuild", "Damaged", "Fix the cause first".

For rebuild items:

- Explanation: "These tables were created by an older database server, in a format this one won't
  export. Rebuilding rewrites each table in the current format and keeps its data. It changes your
  live database, so the toolbox checks free disk space first."
- Radios: **Rebuild the tables (recommended)** first, then "Leave it out of the backup (nothing
  could restore it)". Neither is pre-selected, so the existing "choose for each" validation still
  applies.
- Name the tables found so far, and say there may be more.
- Use the same admin note and Restart-as-administrator button, typed folder confirmation, server
  identity check, and focus-the-first-error behaviour as repair.
- Accessibility: same fieldset, legend and error pattern as now (WCAG 2.2 AA). No new interaction
  patterns.

`describeResolve`: add `Rebuilt: …` and `Still need a rebuild: …`, with table names.

### 4. When the full upgrade can't go ahead anyway

When the gates report holds a Blocker that the user can't fix on this screen (today: the MariaDB
downgrade, and maybe others such as the data folder being outside `mysql\data`), the resume page
should:

- Lead with that blocker in its own block, in plain words: "The full upgrade can't run on this
  install: your MariaDB 10.4.32 is newer than the 10.4.28 in this XAMPP package. Use 'Update part
  of XAMPP' instead."
- Show a button that goes straight there.
- Still list the failed exports, but under a note that fixing them alone won't let the full
  upgrade go ahead, and that the same databases will also block a MariaDB-only update until they
  are fixed. The MariaDB-only flow uses the same classifier, so step 1 fixes it there too.
- Not offer Resume as the main action while such a blocker stands.

Separately, run the MariaDB and phpMyAdmin downgrade checks at the **start** of automatic
preparation, before the backup, so this install would have stopped in seconds. Check in
`src/autopilot/prepare.rs` whether a cheap pre-check already exists that this one can join.

### 5. Tests

Follow the "lean DB tests" rule: MariaDB programs plus a tiny data folder only, never a whole
XAMPP or real data.

- Unit: `is_rebuild_signature` positives and negatives. Classification in both `failed_exports`
  modules (`fix == "rebuild"` for this incident's strings). `resolve` accepts `Rebuild` only for
  rebuild items and rejects mixed or invalid choices with nothing applied.
- Unit: parser for `--check-upgrade` output. Feed it stored sample output, including a "needs
  rebuild" line.
- Integration: a fixture table that really returns 1707. The most reliable source is an old-format
  `.frm` (pre-5.0 DECIMAL) from MariaDB's own test data (`mysql-test/std_data`). Drop it into the
  tiny data folder, then confirm that mysqldump fails with 1707, the rebuild clears it, and a
  re-export verifies. If no such fixture can be produced, say so in the test file and rely on the
  unit tests.
- UI tests (`ui-tests`): render with one rebuild item, one damaged item and one other item. Check
  the group order, the recommended label, validation, and that the downgrade-blocker block shows
  first and hides Resume. Run `test:ui` from `D:\…`, not `d:\…`.
- Update the existing PHP protocol fixture
  ([tests/storage_repair_protocol.php:72](../tests/storage_repair_protocol.php#L72)) only if the
  storage-repair path changes. It already treats "rebuild" as an upgrade signal
  ([src/phpmyadmin_update/storage_repair.php:94](../src/phpmyadmin_update/storage_repair.php#L94)).

### 6. Docs

- `docs/MIGRATION-SAFETY.md` and `docs/OPERATOR.md`: add the rebuild action (what it changes, the
  disk-space check, why Exclude is second).
- `docs/CUTOVER_WIZARD.md`: the `HandleCorruptDatabases` step now covers 1707 as well.

## What the user can do now (outside the app)

This install can't take the full upgrade (MariaDB 10.4.32 > 10.4.28). Use **Update part of
XAMPP** for PHP and phpMyAdmin. The MariaDB-only update will hit the same two exports until they
are rebuilt.

To clear the 1707 errors by hand, on the install's own MariaDB:

1. Stop MariaDB. Copy `mysql\data\joomla15` and `mysql\data\work_db` somewhere safe. Start MariaDB
   again.
2. Find every affected table:
   `mysql\bin\mariadb-check.exe -u root -p --check-upgrade --databases joomla15 work_db`
3. Rebuild each one it lists, for example:
   ```sql
   ALTER TABLE `joomla15`.`jos_categories` FORCE;
   ALTER TABLE `work_db`.`trip_comments` FORCE;
   ```
4. Confirm the export now works:
   `mysql\bin\mysqldump.exe -u root -p joomla15 > NUL` (and the same for `work_db`).
5. In the toolbox, start again from **Update part of XAMPP**.

## Implementation notes

- **Step 4, checking the downgrade before the backup (owner's decision, 2026-11-22):** the version is read
  from the package itself. Staging stays where it is. At pre-flight, `stage::bundled_mariadb_version`
  checks the zip against its pinned SHA-256 before running anything from it, as staging does. It then
  extracts only `mysql\bin\mysqld.exe` and the DLLs beside it into a temporary folder in the work folder,
  runs `--no-defaults --version`, and removes the folder. The DLLs come along because a clean machine may
  lack the VC++ runtime. A finished stage, when there is one, is read directly instead. When the version
  can't be read, the check **warns** and says why; it never passes silently. The commonest reason is that
  the zip isn't downloaded yet, because staging still does the download. The gates check again after
  staging. Measured on the real 8.2.0 zip: 10.4.27 read in about 4.6 s in a debug build, most of it
  hashing the 250 MB file. The phpMyAdmin downgrade check was not moved: it only warns, and reading its
  version from the zip means parsing PHP.
- **Finding the tables to rebuild** uses `CHECK TABLE … FOR UPGRADE` per table, sent through the `mysql`
  client, instead of running `mariadb-check --check-upgrade`. It is the same check, but `mariadb-check`
  takes the database name on its command line. Windows hands a console program its arguments in the ANSI
  code page, so an accented name reaches the server as an invalid utf8mb4 string (`ERROR 1300`), which
  was seen on a real 10.4 server. All the rebuild's SQL goes on standard input as UTF-8, and table names
  come back hex-encoded.
- **Resume page:** `autopilot::standing_blockers` asks the library directly whether the MariaDB downgrade
  stands, rather than reading it out of the gates report. While it stands, the page leads with it, offers
  **Update part of XAMPP**, and hides Resume. Applying failed-export choices there no longer resumes into
  the blocker.
- **Repair for 1707** is refused; only Rebuild is accepted, as recommended.
- **`can_repair`** stays on `FailedExport` for one release (`fix == "repair"`). The UI reads `fix`.
- **Integration test:** no genuine 1707 fixture was produced. The opt-in test
  `cutover_wizard::rebuild::tests::the_real_server_half_runs_against_a_disposable_mariadb` (set
  `XAMPP_TOOLBOX_TEST_VENDOR_ROOT`) runs the real server half on a disposable loopback MariaDB, with
  programs copied from the vendor tree and a fresh data folder. It covers the identity check, the check
  output, the size query, and `ALTER … FORCE` on a name with a backtick and an accent with its data kept.
  1707 recognition and the rebuild order are covered by unit tests.
- **Found, not fixed (outside this plan):** the existing repair passes the database name to
  `mariadb-check --databases` on the command line, and the tablespace repair sends `ALTER TABLE …` with
  `-e`. They pass names the same way that failed here, so accented names very likely fail there too.
  That was not tested on those paths.

## Open questions

- Does any other code read `can_repair` (CLI JSON output, Tauri commands, wizard steps)? If so,
  keep the field through a deprecation window.
- Should a 1707 seen during the MariaDB-only update be offered as a rebuild **in the staged copy
  only**, so the rebuild happens during the update and the live server isn't touched? That is
  safer, but the export happens before the swap, so it probably can't help the backup. Decide
  after reading `mariadb_update/prepare.rs`.
