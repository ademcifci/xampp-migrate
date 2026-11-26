# Production readiness audit: pass 36

> **STATUS: FIXED IN SOURCE** (2026-11-26). All five findings were fixed after 2.0.37. The version wasn't bumped, nothing was rebuilt, and nothing was committed. See [Remediation](#remediation).

- **Date:** 2026-11-26
- **Application:** XAMPP Toolbox 2.0.37 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `49a0583` on `audit/pass-30`, with a clean working tree. The source is commit `b925cd0`, which the 2.0.37 release artifacts were built from.
- **Method:**
  - Pass 35 reviewed 2.0.34 (`c23d5e2`). This pass concentrates on everything added since then and not audited yet:
    - the 1707 rebuild (`src/cutover_wizard/rebuild.rs`, new, 858 lines)
    - the export-failure classifier and the crashed-table repair kind (`src/cutover_wizard/repair.rs`)
    - both resolve paths (`src/autopilot/failed_exports.rs`, `src/mariadb_update/failed_exports.rs`)
    - the pre-backup MariaDB downgrade check (`src/autopilot/preflight.rs`, `stage::bundled_mariadb_version`)
    - the "standing blocker" resume page and the failed-exports UI (`ui/src/failed-exports.ts`, `ui/src/autopilot.ts`)
    - the matching CLI flags and docs
  - Checked the parsers against what MariaDB's client programs actually print (`mysqlcheck.c` `print_result` and the `--auto-repair` pass in `main`, and `mysql --force` batch output).
  - Ran the full local gate (fmt, clippy, tests, `cargo audit`, `npm audit`) and recomputed the release hashes.

Nothing was installed, nothing was built for release, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 4 |

**Verdict:** 2.0.37 can go into the VM qualification in [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md). Fix **M1** before publishing. It is small, and it sits on the path the 2.0.37 changes made common: a crashed MyISAM/Aria table after an unclean shutdown. The four LOW findings can go into the same version.

- The new code is careful where it matters most:
  - every live change is checked against the server's identity twice
  - each choice is validated against its failure kind before anything runs
  - SQL for the rebuild goes on standard input with hex-encoded names
  - the rebuild checks free space before its first `ALTER`
  - the downgrade check verifies the pinned hash before it runs anything from the package
- M1 is the one place where an action the app recommends can lose data. It runs a repair that MariaDB itself says to back up first, on a database the app has just found it *couldn't* back up.
- The LOW findings are reports that don't match what happened, a docs claim that's only half true, and a flaky release-gate test.
- Still open from pass 34, and not counted again here: **L3**, no rule-based accessibility scan (axe) in the UI smoke test. It still isn't in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md). Add it there if it should stop coming up.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 35. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and changing their own databases are all expected. An attacker who already controls the account is out of scope. What counts:

- data loss
- downtime the app can't recover from, or causes for nothing
- writes to the wrong target
- "success" or "healthy" reports that aren't true
- a recovery path that gets stuck

| Severity | Meaning here |
| --- | --- |
| CRITICAL | An intended workflow can cause substantial irreversible data loss. |
| HIGH | A plausible workflow causes sustained downtime or data risk, with no recovery in the app. |
| MEDIUM | A real defect that applies only in some conditions, with a practical workaround or recovery. |
| LOW | A bounded usability, diagnostic, documentation or provenance defect. |

These are left out:

- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) (AR-1 to AR-4)
- unsigned releases, and what follows from them (SmartScreen, Smart App Control, antivirus heuristics)
- the decision to drop NSIS
- the need for VM testing
- documented prerequisites, such as Apache and MariaDB being registered as Windows services

---

## MEDIUM

### M1. Repair (and rebuild) change the only copy of a database that couldn't be backed up, with no safety copy first

**Where:**
- [src/cutover_wizard/repair.rs:547-616](../src/cutover_wizard/repair.rs#L547-L616). `repair_database` runs `mariadb-check --auto-repair --databases <db>` against the live server. Nothing is copied first.
- [src/cutover_wizard/rebuild.rs:268-290](../src/cutover_wizard/rebuild.rs#L268-L290). `rebuild_with` runs `ALTER TABLE … FORCE` on each table. Nothing is copied first.
- Callers: [src/autopilot/failed_exports.rs:321-348](../src/autopilot/failed_exports.rs#L321-L348), [src/mariadb_update/failed_exports.rs:267-303](../src/mariadb_update/failed_exports.rs#L267-L303), and the wizard step [repair.rs:710-748](../src/cutover_wizard/repair.rs#L710-L748).
- Wording:
  - [repair.rs:167-168](../src/cutover_wizard/repair.rs#L167-L168): "A repair normally fixes this."
  - [ui/src/failed-exports.ts:177-179](../ui/src/failed-exports.ts#L177-L179): "Repairing changes your live database. It normally fixes tables marked as crashed…"
  - Neither says a repair can remove rows.

**What goes wrong:**
1. MariaDB was stopped uncleanly, which is the common case the 2.0.37 "crashed" kind was added for. A MyISAM or Aria table's data file is damaged (engine error 127 or 134, or 1195 where an automatic repair has already failed).
2. The backup's export of that database fails. By definition, there is now **no backup of it**: not in this run's backup, and possibly not anywhere.
3. The screen recommends **Try to repair it**, saying it "normally fixes" this. The operator types the folder and confirms.
4. `--auto-repair` issues `REPAIR TABLE`. On a MyISAM or Aria table whose data file is damaged, that rebuilds the table from the rows it can read and **drops the rest**. MariaDB's and MySQL's documentation both say to back up a table before repairing it, because the operation can lose data.
5. The repaired table now exports cleanly, so the new backup verifies and the upgrade carries on. The dropped rows are gone for good. Before the repair, they could often have been recovered with `myisamchk --safe-recover`, `aria_chk`, or a specialist's help working from the original files.

The rebuild has a smaller form of the same gap. MariaDB 10.4, which XAMPP ships, has no atomic DDL (that arrived in 10.6). If the server or machine stops while `ALTER TABLE … FORCE` is swapping the copy in, the table can be left as orphaned `#sql-*` files, and putting it back needs expert hands. The plan's own manual procedure ([TABLE_REBUILD_1707_PLAN.md, "What the user can do now"](TABLE_REBUILD_1707_PLAN.md#what-the-user-can-do-now-outside-the-app), step 1) starts by copying the database folder somewhere safe. The app doesn't.

**Why this is MEDIUM and not higher:**
- It needs a damaged data file, not just a crashed-flag or index problem. An index-only repair loses nothing.
- What's lost is rows that were already unreadable.
- The operator chose a labelled change to the live database, with the folder typed to confirm.
- But the app *recommends* the repair with reassuring wording. It runs on the one database it just proved it can't back up, and it makes a damaged-but-recoverable state permanent. Every other destructive path in this app keeps a copy first: tablespace repair keeps the `.ibd` files, phpMyAdmin storage repair keeps the whole data folder, and swaps keep the old folder. This one doesn't.

**Fix:**
- Before `repair_database` and before the first `ALTER` in `rebuild_with`, copy the affected database's table files into the work folder. A good place is `mariadb-repair-copies\<db>-<timestamp>\`, next to the existing `mariadb-tablespace-repairs\`.
  - Minimum: the `.frm`, `.MYD`, `.MYI`, `.MAD`, `.MAI` and `.ibd` files of the database folder.
  - Take a consistent copy:
    - `FLUSH TABLES <tables> WITH READ LOCK` on one held connection, copy, then `UNLOCK TABLES`
    - or `FLUSH TABLES … FOR EXPORT`
    - or, simplest, copy while the database's tables are flushed and locked
  - Check free space for the copy with the same `space_needed` helper. Refuse before anything changes if there isn't room, as the rebuild already does for its own copy.
- Record the copy's path in the resolve report, and in `describeResolve`'s line ("A copy of shop's files from before the repair is in …"). List the folder in OPERATOR.md § what a work folder holds, alongside `mariadb-tablespace-repairs\`.
- Change the wording to say what the trade-off is:
  - "Repairing rewrites damaged tables from what can be read, and can leave out rows it can't read. A copy of the database's files is kept in the work folder first."
  - Keep "normally fixes this" only for the index-only kinds (1034, engine 126). Or drop it.
- Tests:
  - a fake repair that asserts the copy exists before it is called
  - a refusal with nothing changed when the copy can't be made (no space, unreadable folder)
  - the copy path appears in the report

---

## LOW

### L1. A successful repair of a crashed table is reported as "Still damaged after the repair"

**Where:**
- [src/cutover_wizard/repair.rs:328-354](../src/cutover_wizard/repair.rs#L328-L354). `table_errors` reads `mariadb-check --auto-repair` output.
- [repair.rs:601-615](../src/cutover_wizard/repair.rs#L601-L615). Any table it lists makes `repaired: false`, "still broken after repair: …".
- Tests [repair.rs:1149-1160](../src/cutover_wizard/repair.rs#L1149-L1160) feed it check-only output, never an `--auto-repair` transcript.

**What goes wrong:**

`mariadb-check --auto-repair` prints two passes. The first is the check, with the errors that made it decide to repair. Then comes a `Repairing tables` header and the repair results (`mysqlcheck.c`, `print_result` and the `opt_auto_repair` block in `main`). For a crashed MyISAM table, the output is:

```
shop.orders
Error    : Table '.\shop\orders' is marked as crashed and should be repaired
error    : Corrupt

Repairing tables
shop.orders                                        OK
```

`table_errors` adds `shop.orders` when it reads the `Error :` line. It never takes it out again when the repair section says `OK`, so a repair that worked is reported as failed:
- Automatic upgrade and MariaDB-only: "Still damaged after the repair: shop (still broken after repair: shop.orders)" ([ui/src/failed-exports.ts:378](../ui/src/failed-exports.ts#L378)). Then, in the automatic flow, "Exporting the databases again", and the export succeeds.
- Wizard: "Still broken: shop (…)" next to "Fresh backup: verified".

This makes the operator doubt a repair that worked, at exactly the moment they're deciding whether to trust the upgrade. It's most visible on the new "crashed" kind, where repairs mostly *do* work. Nothing is decided on this flag (the re-export decides), so it's LOW.

**Fix:**
- In `repair.rs`'s `table_errors`, start a second pass at the `Repairing tables` (or `Repairing views`) line. Let a table's last result win: a `name  OK` line in the repair pass removes it from the set.
- Simpler and sturdier: after the repair, run a separate read-only `mariadb-check --databases <db>` (no `--auto-repair`), and report from that. That's what the rebuild already does with its "check afterwards".
- Don't change `mariadb_update::prepare::table_errors`. It only reads check-only output.
- Test: the transcript above gives `repaired: true`, and the same transcript with `shop.orders  Corrupt` in the repair section gives `repaired: false`.

### L2. An upgrade check that stops part-way reads as "nothing needs a rebuild"

**Where:** [src/cutover_wizard/rebuild.rs:367-388](../src/cutover_wizard/rebuild.rs#L367-L388) and [84-132](../src/cutover_wizard/rebuild.rs#L84-L132). `check_upgrade` discards the client's exit status (`let (_status, …)`). `parse_check_reply` only adds tables it sees named. A table with no answer at all counts as fine.

**What goes wrong:**
- The check script runs with `--force`, so a refused statement doesn't stop the rest. That's right. But if the connection itself fails (`ERROR 2013 … at line 3: Lost connection`, `ERROR 2006`), or the server answers nothing for the remaining tables, those tables simply aren't in the result:
  - **Before the rebuild:** tables past the break aren't found, so they aren't rebuilt. The outcome can still say `done()`, "rebuilt jos_categories", and the next export fails with 1707 again. The operator rebuilds again, with no hint why the first one "worked".
  - **After the rebuild:** `still_needing` comes back empty, so the result says every table is fixed when nothing actually confirmed it.
- If the connection is refused before line 1 (`ERROR 2002`, no `at line`), there are no rows at all, and the result is "no table needed a rebuild".

The re-export after it is the real check, so nothing unsafe follows. But a "rebuilt" report can rest on a check that never finished, which is the "success that isn't true" category in miniature.

**Fix:**
- In `parse_check_reply`, also return the tables that got **no answer**, neither a stdout row nor an `at line N` error. In `check_upgrade`, return `Err` when any table is unanswered, or when stderr has an `ERROR` line without `at line` or with a client error code (2000-2999).
- `rebuild_with` already turns an `Err` from the check afterwards into "the check afterwards failed". An `Err` before the rebuild already stops it with nothing changed.
- Test: three tables, with stderr `ERROR 2013 (HY000) at line 2: Lost connection`, gives `Err`, not a result naming only the first table.

### L3. Repair still passes the database name on the command line, so accented names fail, and MIGRATION-SAFETY.md says they don't

**Where:**
- [src/cutover_wizard/repair.rs:564](../src/cutover_wizard/repair.rs#L564): `cmd.args(["--auto-repair", "--databases", database])`.
- [src/mariadb_update/tablespaces.rs:1138](../src/mariadb_update/tablespaces.rs#L1138) and [:896](../src/mariadb_update/tablespaces.rs#L896): `ALTER TABLE … DISCARD/IMPORT TABLESPACE` and `CHECK TABLE` go in `-e`.
- [docs/MIGRATION-SAFETY.md:21](MIGRATION-SAFETY.md): "SQL goes to the client on standard input, never on its command line, so accented database and table names reach the server intact." That's true of the rebuild only.
- The 1707 plan found this and left it ([TABLE_REBUILD_1707_PLAN.md, Implementation notes](TABLE_REBUILD_1707_PLAN.md#implementation-notes), "Found, not fixed"). It isn't in ACCEPTED-RISKS.md.

**What goes wrong:**
- XAMPP's MariaDB 10.4 client programs receive their arguments in the ANSI code page. An accented database name (`café`) reaches the server as invalid utf8mb4 (`ERROR 1300`), which the plan saw on a real 10.4 server. The repair of `café` fails with a cryptic error, and the screen says "Still damaged after the repair". The database can't be repaired from the app, only left out.
- The tablespace path fails safe. The first statement (`DISCARD`) is refused, so nothing has changed when it stops. It's still unusable for those names.
- The doc tells the operator the opposite.

**Fix:**
- For repair: drop `mariadb-check`, and send `CHECK TABLE` / `REPAIR TABLE` statements per table on standard input through `rebuild::run_cancellable`. Reuse `list_tables` (hex names) and `quote_identifier`. This also gives cleaner output to fix L1 against.
- For the tablespace statements: send them on standard input the same way.
- Until then, change MIGRATION-SAFETY.md:21 to say this holds for the rebuild, and that repair and tablespace repair need ASCII database and table names. Or refuse a non-ASCII name before running anything, with that message.
- Test: an accented name reaches the fake client's stdin, not its argv.

### L4. The release gate has a flaky UI smoke test

**Where:** [ui-tests/smoke.mjs:2028-2029](../ui-tests/smoke.mjs#L2028-L2029), in `testAutoRollbackAndRecovery`. Recorded as open in [NEXT_SESSION.md](../NEXT_SESSION.md) ("Flaky UI smoke test (open)"). The second 2.0.37 build attempt failed on it, with the log in `.local-work/release-2.0.37/build-attempt2-ui-timeout.log`.

**What goes wrong:**
```js
page = await openAutopilotPage(browser, { ...readyRun, elevated: true, release: true, upgradeOutcome: "needs_rollback" });
await page.check("#ap-auto-rollback", { force: true });
await page.uncheck("#ap-auto-rollback");          // times out: "element is not visible"
```
- The `force: true` on the first line shows the checkbox can still be hidden when the page opens. `force` skips Playwright's visibility wait. The `uncheck` straight after doesn't, so whether it passes depends on whether the section has rendered within the default timeout.
- A flaky step in `scripts/build-gui-release.ps1` teaches whoever builds to rerun until it's green. That's the habit the release procedure in CLAUDE.md exists to prevent, and it hides a real UI regression on the day one appears.

**Fix:**
- Wait for the state the test needs instead of forcing: `await page.waitForSelector("#ap-auto-rollback", { state: "visible" })`, then `check` and `uncheck` without `force`.
- If the section is meant to show only after an async load, wait on what that load sets (as the other tests wait on `#ap-cutover-outcome-text`).
- Search the file for other `{ force: true }` uses followed by unforced actions on the same element.

---

## Areas reviewed and found sound

- **Classification of export failures** ([repair.rs:45-156](../src/cutover_wizard/repair.rs#L45-L156)):
  - Codes count only after the word "error" with no other number between, or in closing brackets. A `1707` or `1194` in a size, hash, path or account name doesn't count, and there are tests for that.
  - 1195 is checked before the crashed kinds, so a repair that already failed gets the cautious wording.
  - It classifies from the recorded export error only, never from a verify result.
- **Choices are validated before anything runs**, in all three entry points:
  - `allowed_for` limits Rebuild to 1707 and Repair to crashed or damaged. Exclude covers any of those, and `None` gets nothing.
  - Duplicate or unknown names are refused with "Nothing was changed".
  - Changing the live database needs an authorization that covers this install (admin rights plus the typed folder), and claims the install in the machine registry.
- **Server identity before live changes:**
  - The rebuild checks identity before its read-only scan, and again immediately before the first `ALTER`. Repair checks immediately before it launches.
  - A mismatch is never overridable. "Unverifiable" needs an explicit "anyway" that is recorded in diagnostics.
- **Rebuild mechanics** ([rebuild.rs](../src/cutover_wizard/rebuild.rs)):
  - Names are listed as `HEX(table_name)`, identifiers are quoted with doubled backticks, and literals are hex `CONVERT(X'…' USING utf8mb4)`. All SQL goes on stdin, from a writer thread so a full pipe can't deadlock.
  - Free space is checked for a full copy of every table plus 10% (at least 64 MB). A table with no size falls back to the folder size, or refuses.
  - It stops at the first failure, cancels between tables, and reports what was rebuilt, what failed and what wasn't reached.
- **Pre-backup MariaDB downgrade check** ([preflight.rs](../src/autopilot/preflight.rs), [stage.rs `bundled_mariadb_version`](../src/stage.rs)):
  - It verifies the package against its pinned SHA-256 before extracting or running anything.
  - It extracts only `xampp/mysql/bin/mysqld.exe` and the DLLs beside it, with names filtered and sizes bounded. The temporary folder is removed on every path.
  - An unreadable version **warns**, never passes, and the gates check again after staging.
  - `autopilot_standing_blockers` runs off the UI thread, and the resume page hides Resume while the downgrade stands.
- **Failed-exports UI** ([ui/src/failed-exports.ts](../ui/src/failed-exports.ts)):
  - Each database is a fieldset with a legend and a "(required)" marker. Nothing is pre-selected.
  - Errors appear next to their group on submit, with `aria-invalid`/`aria-describedby`, and focus moves to the first one.
  - Live actions are disabled, not hidden, when the app isn't elevated, with a note linked by `aria-describedby` and a Restart-as-administrator button.
  - Exclusion has its own confirm dialog that says no backup will cover the database.
- **Dependencies:**
  - `cargo audit`: 0 vulnerabilities. The same 7 allowed warnings: `chrono` unmaintained (a replacement plan exists in [CHRONO_REPLACEMENT_PLAN.md](CHRONO_REPLACEMENT_PLAN.md)), `proc-macro-error` unmaintained, and Linux-only `zbus`/`zvariant`/`glib`/`rustix` entries.
  - `npm audit`: 0 vulnerabilities.
- **Tauri surface:**
  - The CSP is `default-src 'self'`, with no inline script, `base-uri 'none'` and `form-action 'none'`.
  - `withGlobalTauri: false`.
  - The capabilities are only `core:default`, `dialog:default` and `opener:default`, for the main window.

## Verification

All checks were run on HEAD `49a0583` (source `b925cd0`), with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,199 passed, 0 failed, 24 ignored (opt-in) across the workspace. The library alone gives 1,088 passed and 17 ignored, matching the 2.0.37 build record. |
| `cargo audit --target-os windows --target-arch x86_64` | 0 vulnerabilities, 7 allowed warnings (as recorded for 2.0.37). |
| `npm audit --audit-level=moderate` | 0 vulnerabilities. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`, and `release\` holds exactly those five files. The manifest records 2.0.37, commit `b925cd0`, `dirty: false` and `msi_payload_matches_exe: true`. `xampp-toolbox-gui-2.0.37.exe` matches `target\release\xampp-toolbox-gui.exe`. |
| UI smoke, packaging regression | Not re-run in this pass. Both passed in the 2.0.37 release build (third attempt; see L4). |

The working tree was left as it was found, apart from this report.

---

## Remediation

These fixes were made in the source after 2.0.37, the same day. The version wasn't bumped and nothing was rebuilt.

| Finding | Outcome |
| --- | --- |
| M1 | **Fixed.** New [src/cutover_wizard/safety_copy.rs](../src/cutover_wizard/safety_copy.rs). Before a repair changes anything, and before a rebuild's first `ALTER`, the database's files are copied to `<work>\mariadb-repair-copies\<folder>-<time>-<id>\` with a `COPY-INFO.txt` that says how to put them back.<br><br>**Folder:** the server itself names the folder (`CONVERT(name USING filename)`), so accented names work. Only `[A-Za-z0-9_@]` is accepted.<br><br>**Consistency:** the copy is taken under `FLUSH TABLES WITH READ LOCK`, held on one client connection with `lock_wait_timeout = 30` and a 60-second deadline. Every failure path kills the client, which releases the lock. Each file's size is checked after copying.<br><br>**Refusals, with nothing changed:** too little room in the work folder (the files plus 10%, at least 64 MB), a link or subfolder in the database folder, or a failed lock or copy.<br><br>**Rebuild order** is now target check, upgrade check, target check, copy, space check (read after the copy), target check, then the `ALTER`s.<br><br>**Reporting:** `ResolveReport.safety_copies` is shown by the UI as "Copies of the files from before the change: …", and by the wizard's summary. The wording in `export_hint` and in the Damaged and Need-a-rebuild text now says a repair can leave out rows it can't read, and that a copy is kept first. MIGRATION-SAFETY.md, OPERATOR.md (including the list of what a work folder holds) and CUTOVER_WIZARD.md are updated. |
| L1 | **Fixed.** `repair_database` no longer runs `mariadb-check --auto-repair`. It runs `CHECK TABLE`, then (only if a table is wrong) the safety copy, `REPAIR TABLE` for each failing table, and a second `CHECK TABLE`. Only the second check decides the result, never `REPAIR`'s own reply (InnoDB answers `OK` while repairing nothing). `table_errors` and `repair_binary` are gone from repair.rs. Fake-server tests cover the order, a repair whose re-check fails, and a copy failure that sends no `REPAIR`. |
| L2 | **Fixed.** New [src/cutover_wizard/table_sql.rs](../src/cutover_wizard/table_sql.rs): `parse_table_reply` returns a verdict per table, plus the tables that got no answer. A client error (2000-2999) at line N, an `ERROR` with no line number, or an error in a shape it doesn't know marks that table and every later one as unanswered. The rebuild's check and the repair's checks both treat an unanswered table as an error, never as "fine". |
| L3 | **Fixed.** Repair sends all its SQL on standard input, with hex-encoded names. The tablespace `CHECK TABLE` and `DISCARD`/`IMPORT` statements go through the new `switch::sql_stdin`, which has the same 120-second timeout and strict UTF-8 handling. Statements that carry only ASCII `_filename'…'` literals stay on `-e`. MIGRATION-SAFETY.md's stdin claim is now true. |
| L4 | **Fixed.** [ui-tests/smoke.mjs](../ui-tests/smoke.mjs) waits for `#ap-auto-rollback` to be visible, then checks it without `force`. That was the only `force: true` in the file. |

**Verification after the fixes** (with `CARGO_TARGET_DIR` set to the repo's `target`):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings` | Both passed. |
| `cargo test --workspace --offline --no-fail-fast` | Passed. The library gives 1,109 passed, 0 failed and 17 ignored, up from 1,088. |
| Opt-in real-server tests, against a disposable MariaDB 10.11: MariaDB programs plus a fresh, tiny data folder, with no real data (`XAMPP_TOOLBOX_TEST_VENDOR_ROOT`) | `the_real_server_half_runs_against_a_disposable_mariadb` passed. It covers:<ul><li>a safety copy through the real lock: sizes match, `COPY-INFO.txt` is present, and writes work again afterwards</li><li>the server-named folder of `café_db`</li><li>repairing a healthy database (nothing done, no copy)</li><li>a MyISAM table genuinely damaged by truncating its `.MYD`: copy first, then repair, then the check comes back OK</li></ul>`readiness_mariadb_exports --ignored` passed: an orphaned InnoDB table is reported still broken, with a copy kept. |
| `npm run build`, then `npm run test:ui` three times in a row | Passed: the build passed, and all 948 UI checks passed in each of the three runs. |

**Still to qualify on the VM:**
- the safety copy against XAMPP's own MariaDB 10.4, which was tested here on 10.11 only
- how long writes pause while a large database is copied
