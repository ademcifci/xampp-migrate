# Production readiness audit: pass 37

> **STATUS: FIXED IN SOURCE** (2026-11-26). All four findings were fixed the same day and the version was bumped to 2.0.38. Nothing was committed or built. See [Remediation](#remediation).

- **Date:** 2026-11-26
- **Application:** XAMPP Toolbox, source HEAD `af9e3e7` on `audit/pass-30` (2.0.37 plus the pass 36 fixes, not yet built). The working tree was clean.
- **Method:**
  - Pass 36 reviewed 2.0.37 (`b925cd0`). Its fixes were then committed in `af9e3e7` (about 2,600 lines across 21 files) without a further audit. This pass concentrates on that code:
    - the new safety copy (`src/cutover_wizard/safety_copy.rs`, 729 lines)
    - the shared per-table SQL reader (`src/cutover_wizard/table_sql.rs`)
    - the rewritten repair (`src/cutover_wizard/repair.rs`) and the rebuild's new step order (`src/cutover_wizard/rebuild.rs`)
    - the resolve paths and UI text that report the copy
  - Spot-checked the production deletes (`remove_dir_all` outside tests), the window-close and shutdown guards, child-process ownership (`owned_process.rs`), and the release script's provenance checks.
  - Ran the local gate on HEAD, and compared the release folder with the source.

Nothing was installed, nothing was built for release, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 2 |
| LOW | 2 |

**Verdict:** the code at HEAD is close to launch quality. The pass 36 fixes are sound in what they set out to do:
- the server is checked twice before anything changes
- the copy is taken under a held lock that every failure path lets go
- a check that stops part-way never reads as "fine"
- every refusal leaves nothing changed

Fix **M1** before the next build. It is a few lines of text plus a per-engine choice of what to copy. **M2** is a release-state problem, not a code defect: the installers in `release\` don't contain the pass 36 fixes, so they must not be the ones qualified or published. Bump to 2.0.38, fix M1 (and the LOWs if convenient), rebuild with `scripts\build-gui-release.ps1`, and take *that* build into the VM qualification.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 36. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and changing their own databases are all expected. An attacker who already controls the account is out of scope. What counts:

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
- the need for VM testing, including the items pass 36 lists to qualify on the VM
- documented prerequisites, such as Apache and MariaDB being registered as Windows services
- pass 34 L3 (no axe scan in the UI smoke test), still open and not counted again. Add it to ACCEPTED-RISKS.md if it should stop coming up.

---

## MEDIUM

### M1. The safety copy's "how to put it back" corrupts InnoDB tables, and the rebuild's copy is described as a way back when it usually isn't

**Where:**
- [src/cutover_wizard/safety_copy.rs:259-274](../src/cutover_wizard/safety_copy.rs#L259-L274). This is the text of `COPY-INFO.txt`.
- [src/cutover_wizard/safety_copy.rs:105-134](../src/cutover_wizard/safety_copy.rs#L105-L134). `plan_source` copies every file in the folder, `.ibd` included.
- [ui/src/failed-exports.ts:164-166](../ui/src/failed-exports.ts#L164-L166). The "Need a rebuild" text ends: "A copy of the database's files is kept in the work folder first."
- [src/cutover_wizard/repair.rs:170-174](../src/cutover_wizard/repair.rs#L170-L174) (`export_hint`), and [docs/MIGRATION-SAFETY.md:25](MIGRATION-SAFETY.md) ("with a `COPY-INFO.txt` that says how to put them back").

**What goes wrong:**

`COPY-INFO.txt` says:

> To put these tables back as they were: stop MariaDB, move mysql\data\{folder} aside, copy the files from this folder (not COPY-INFO.txt) into a new mysql\data\{folder}, then start MariaDB. This restores MyISAM and Aria tables (.frm, .MYD, .MYI, .MAD, .MAI). InnoDB tables (.ibd) can't be put back by copying files; their copies are kept for specialist recovery only.

The first sentence says to copy *every* file back, and the copy holds the `.ibd` files too. The sentence after it says that's unsafe for InnoDB, but it reads as a caveat, not as "skip these files". Most databases are mixed. A WordPress or Joomla database is mostly InnoDB, and often has one or two MyISAM or Aria tables (old plugins, `*_sessions`, search indexes). The scenario:

1. A MyISAM table in `shop` is marked as crashed. The export fails, so **there is no backup of `shop` at all**, including its healthy InnoDB tables.
2. The operator repairs. The app copies `shop`'s folder under `FLUSH TABLES WITH READ LOCK` and repairs the MyISAM table. The repair drops rows the operator needed, or the site then misbehaves.
3. The operator opens `COPY-INFO.txt` and does exactly what it says. They move `shop` aside and copy the whole copy back, `.ibd` files included.
4. Those `.ibd` files were copied while InnoDB was running. `FLUSH TABLES WITH READ LOCK` blocks writes, but it doesn't flush InnoDB's buffer pool, so dirty pages may still have been in memory. Since then, the server has also moved on: other writes, the repair, and a shutdown checkpoint. Put back, the files hold pages that are older than ibdata1, the undo logs and the redo checkpoint. InnoDB opens them (the space IDs match) and can then:
   - serve stale or inconsistent rows
   - fail with page-corruption errors
   - crash the server on first access, which needs `innodb_force_recovery` to get past

So following the app's own instructions can damage the **healthy InnoDB tables of the one database that has no backup**. The same applies to moving the folder aside without putting everything back: the InnoDB tables become orphaned in the data dictionary. That is the error 1932 state the app elsewhere offers to repair.

The rebuild has a second form of this. Error 1707 tables (old temporal formats) are, on an XAMPP install, nearly always InnoDB. For those, the copy taken before `ALTER TABLE … FORCE` is not a way back at all. Yet the "Need a rebuild" text says "A copy of the database's files is kept in the work folder first", which reads as an undo. (Rebuild remains low-risk on its own: it keeps the data and InnoDB's own `ALTER` is crash-safe. The defect is in what the copy promises.)

A smaller related gap: an InnoDB table created with `DATA DIRECTORY` has only an `.isl` pointer in the database folder. The copy holds the pointer, not the data, and nothing says so.

**Why MEDIUM:** it bites only when the operator goes back to the copy, and that is uncommon. But that is exactly the moment the copy exists for, on a database with no other backup. The instructions are the app's own, written for a non-specialist who will follow them literally.

**Fix:**
- Write `COPY-INFO.txt` per table, not per folder. Ask the server for each table's engine (`information_schema.TABLES.ENGINE`, read by hex name, as `list_tables` does).
  - **Restorable (MyISAM, Aria):** "To put `orders` back: stop MariaDB, replace `orders.frm`, `orders.MYD` and `orders.MYI` in `mysql\data\shop\` with the copies here, then start MariaDB." Don't tell the operator to move the folder aside.
  - **InnoDB:** "Don't copy these back. They're kept for specialist recovery only." If those files stay in the copy, put them in an `innodb-do-not-restore\` subfolder.
- Or copy only the MyISAM and Aria files of the tables being repaired, plus their `.frm` files, and skip the `.ibd` files. That also shortens how long writes are paused.
- Tie the claim to what the copy can actually restore:
  - When every table being rebuilt or repaired is InnoDB, say so instead of "A copy … is kept first". For example: "These tables use InnoDB, so a file copy can't put them back. Rebuilding keeps the data."
  - Make `export_hint`, the UI text and MIGRATION-SAFETY.md agree.
- Optional, worth testing on 10.4: for InnoDB tables, `FLUSH TABLES t FOR EXPORT` produces an `.ibd` plus `.cfg` that *can* be put back with `DISCARD`/`IMPORT TABLESPACE`. The app already has that machinery in `mariadb_update/tablespaces.rs`.
- Tests:
  - a mixed database (one MyISAM, one InnoDB) gives a `COPY-INFO.txt` with a restore line for the MyISAM table only
  - an InnoDB-only rebuild doesn't claim a restorable copy

### M2. The installers in `release\` don't contain the pass 36 fixes, and nothing at the release step says so

**Where:**
- `release-hashes.json`: version 2.0.37, commit `b925cd0`, `dirty: false`.
- HEAD is `af9e3e7`, which adds the safety copy, the new repair, and the fixes for pass 36 L1 to L4 (21 files, about +2,600 lines).
- [NEXT_SESSION.md](../NEXT_SESSION.md) "2.0.37 built and verified" ends: "Still open before publishing: the VM qualification … MSI first." It doesn't say the 2.0.37 binaries predate the pass 36 fixes. The only place that says so is the pass 36 report's status line.

**What goes wrong:**
- The next step written in the session notes is "VM-qualify 2.0.37, MSI first". Followed literally, it qualifies and publishes binaries that still have pass 36 M1: a recommended repair that can permanently drop rows from a database the app just failed to back up, with no copy first.
- It also wastes a VM qualification on a build that has to be redone.
- Earlier passes hit the same trap ("Pass 31 and 32 fixes were not in the 2.0.30 binaries"). It's a recurring process gap, not a one-off.

**Why MEDIUM:** nothing is wrong in the source. But the artifacts that are ready to publish ship a known data-loss path (pass 36 M1, itself MEDIUM), and the notes point straight at them.

**Fix:**
- Bump to 2.0.38 in all eight places, fix M1 above, and rebuild with `scripts\build-gui-release.ps1`.
- Then update NEXT_SESSION.md so the "built and verified" heading names the build that actually contains the fixes.
- Stop this recurring: have `scripts\build-gui-release.ps1` (or a small `scripts\release-status.ps1`) print `release-hashes.json`'s commit next to `git rev-parse HEAD`, and warn loudly when source files changed between them. Also add a line to the NEXT_SESSION.md template: "Source changed since this build: yes/no".

---

## LOW

### L1. The client holding the server-wide read lock isn't tied to the app, so a crash during the copy leaves every database write blocked

**Where:** [src/cutover_wizard/safety_copy.rs:346-411](../src/cutover_wizard/safety_copy.rs#L346-L411). `MysqlReadLock::hold` starts `mysql.exe` with `platform::command` and keeps it running with `FLUSH TABLES WITH READ LOCK` held. It is not passed to `owned_process::end_with_this_process`, which the app uses for scoped helper servers ([owned_process.rs:40-61](../src/owned_process.rs#L40-L61)) so that they can't outlive it.

**What goes wrong:**
- The lock lives exactly as long as that `mysql.exe` process. Every *orderly* path kills it (`HeldClient::drop`, `release`), and the window-close and shutdown guards stop most exits during a job. Those are good.
- But if the app process ends during the copy, `Drop` never runs and the client keeps running in its hidden console, holding the lock. Ways it can end:
  - a crash in native code
  - Task Manager's "End task" on a copy that seems stuck (a multi-GB database takes minutes)
  - a CLI run whose console window is closed while `mysql.exe` is in its own console
- From then on, every write to the production server waits forever: all local sites, phpMyAdmin, and the app's own next steps.
- Nothing in the app tells the operator why. Restarting MariaDB, or ending the stray `mysql.exe`, clears it.

**Why LOW:** it needs an abnormal exit inside a short window, it loses no data, and a restart fixes it.

**Fix:** after `spawn()` in `hold`, call `crate::owned_process::end_with_this_process(&child)`. If that fails, kill the child and refuse, with nothing changed, as the other helpers do. Add a test that the held client is assigned to the job (or, as the other helpers do, a unit test of the refusal path).

### L2. The release script will build a different binary under a version number it has already recorded

**Where:** [scripts/build-gui-release.ps1](../scripts/build-gui-release.ps1). It checks a clean tree, that the version agrees across the manifests (`Assert-VersionsAgree`), and that the MSI payload matches. It doesn't compare the new commit with the commit `release-hashes.json` already records for the same version.

**What goes wrong:**
- Rebuilding HEAD today without a bump produces a second, different `xampp-toolbox-gui-2.0.37.exe`, MSI and setup exe. The script quietly moves the first set to `release archive\superseded-2.0.37-…`.
- Two sets of artifacts then share one version, so diagnostics, About, `--version` and any hash you've already shared can't tell them apart.
- The MSI's `MajorUpgrade AllowDowngrades="yes"` means the second one installs over the first without complaint, so a VM qualification can't tell which build it tested either.
- The eight-place bump is manual, and has been missed before, which makes this easy to hit (pass 30 L11 is the same family).

**Fix:** before building, read `release-hashes.json`. If its `version` equals the version about to be built and its `commit` differs from HEAD, stop with "2.0.37 was already built from b925cd0; bump the version first". Allow an explicit `-RebuildSameVersion` switch for the one legitimate case (rebuilding the same commit to rule out a stale build, as CLAUDE.md describes).

---

## Areas reviewed and found sound

- **Safety copy mechanics** ([safety_copy.rs](../src/cutover_wizard/safety_copy.rs)):
  - The folder name comes from the server (`CONVERT(… USING filename)`, read back as hex), and only `[A-Za-z0-9_@]` is accepted. A name can't reach outside the data folder.
  - The source folder is the install's `mysql\data\<folder>`. That's safe because the identity check runs immediately before the copy, and backup and repair both refuse a server whose `@@datadir` isn't the install's.
  - A folder that is a link, or holds a subfolder or link, is refused before any lock is taken.
  - Room is checked before the lock. Each file's size is compared after copying. Antivirus locks are retried.
  - On any failure, the lock is dropped (the client is killed) and the partial folder removed. On success, it's released with `UNLOCK TABLES` and a bounded wait.
  - The lock request has `lock_wait_timeout = 30` and a 60-second deadline, and honours cancel.
- **Repair order** ([repair.rs:544-653](../src/cutover_wizard/repair.rs#L544-L653)):
  - identity, list, `CHECK TABLE`, then (only if a table is wrong) identity again, copy, `REPAIR TABLE` per failing table, `CHECK TABLE` again
  - Only that last check decides the result. An incomplete check refuses with nothing changed.
  - The copy's path is reported even when a later step errors (`Attempt`).
- **Per-table reply parsing** ([table_sql.rs](../src/cutover_wizard/table_sql.rs)):
  - A client error (2000 to 2999), or an `ERROR` without a line number, marks that table and all later ones as unanswered. "Unanswered" is never read as "OK".
  - All SQL goes on standard input, with hex-encoded names and doubled backticks, from a writer thread.
- **Production deletes:**
  - Finalize renames the old install to a `DELETING_PREFIX` name before `remove_dir_all`, and records `finalized_at` first. A delete that stops part-way leaves plainly marked scrap, which the next pre-flight reports.
  - The test-database reset checks the path stays inside the work folder before deleting.
  - Links in `htdocs` are carried or refused before anything changes ([OPERATOR.md](OPERATOR.md), "Links in `htdocs`").
- **Exit guards:**
  - Closing the window during a job is blocked with an explanation.
  - Windows shutdown is refused while a job runs (`power.rs`). The CLI has no shutdown guard (AR-4, accepted).
  - Ctrl+C in the CLI becomes a cancel.
- **Tauri surface:** unchanged since pass 36.
  - The CSP is `default-src 'self'`, with no inline script.
  - `withGlobalTauri: false`.
  - The capabilities are only `core:default`, `dialog:default` and `opener:default`.

## Verification

All checks were run on HEAD `af9e3e7`, with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,220 passed, 0 failed, 24 ignored (opt-in) across the workspace. The library gives 1,109 passed and 17 ignored, matching the pass 36 remediation record. |
| `release-hashes.json` against HEAD | Records 2.0.37 at `b925cd0`. HEAD is `af9e3e7`, with source changes since then (see M2). |
| `cargo audit`, `npm audit`, UI smoke, packaging regression | Not re-run in this pass. No dependency changed since pass 36, which ran the audits. |

The working tree was left as it was found, apart from this report and its line in [docs/README.md](README.md).

---

## Remediation

These fixes were made in the source on 2026-11-26. The version is now **2.0.38** in all eight places. Nothing has been committed or built yet.

| Finding | Outcome |
| --- | --- |
| M1 | **Fixed.** [safety_copy.rs](../src/cutover_wizard/safety_copy.rs) sorts the planned files by table from their names (the stem up to the first `.`, with partition suffixes removed), before the lock is taken.<br><br>**InnoDB-like tables** (with `.ibd`, `.isl` or `.cfg` files) and tables whose engine can't be told go into `innodb-do-not-restore\`. MyISAM and Aria tables stay in the root.<br><br>**`COPY-INFO.txt`** lists each restorable table's files and says to copy just those back while MariaDB is stopped. It never says to move the folder aside. It says not to copy the InnoDB files back and why, notes when a table has only its `.isl` pointer, and says plainly when nothing in the copy can be put back.<br><br>**Wording:** repair and rebuild reports add "(the copy can't put these tables back: they're InnoDB)" for such a copy. The rebuild and Damaged UI text, `export_hint`, MIGRATION-SAFETY.md, OPERATOR.md and CUTOVER_WIZARD.md now say what the copy can and can't restore.<br><br>**Tests:** five new ones cover a mixed folder, an InnoDB-only folder, Aria plus partitioned MyISAM, an `.isl` table, and stem parsing. `FLUSH TABLES … FOR EXPORT` for InnoDB was not taken up. |
| M2 | **Fixed in source.** The version is bumped to 2.0.38, and `THIRD-PARTY-NOTICES.txt` didn't change. NEXT_SESSION.md now opens with "2.0.38: source ready, not built" and marks 2.0.37 as superseded and not to be published. **Still to do:** commit, run `scripts\build-gui-release.ps1`, and VM-qualify 2.0.38. |
| L1 | **Fixed.** `MysqlReadLock::hold` ties the client to the app with `owned_process::end_with_this_process` straight after `spawn()`. If that fails, it kills the client and refuses before any lock is requested. There's no unit test, because this path needs a real `mysql.exe`. |
| L2 | **Fixed.** `Assert-VersionNotReleased` in [scripts/release-guards.ps1](../scripts/release-guards.ps1) runs from `build-gui-release.ps1` right after the version check. It refuses a recorded version built from a different commit unless `-RebuildSameVersion` is passed. It is covered in `tests/packaging_regression.ps1` and documented in README.md and CLAUDE.md.<br><br>The new read-only [scripts/release-status.ps1](../scripts/release-status.ps1) reports whether `release\` is CURRENT or STALE against HEAD. It currently says STALE, as expected. |

**Verification after the fixes** (with `CARGO_TARGET_DIR` set to the repo's `target`, run from `D:\`):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings` | Both passed. |
| `cargo test --workspace --offline --no-fail-fast` | Passed: 1,225 passed, 0 failed, 24 ignored (up from 1,220). |
| `npm run build` and `npm run test:ui` | Both passed. |
| `tests\packaging_regression.ps1` | Passed, including the new released-version case. |

**Still to qualify on the VM:** a repair of a mixed MyISAM/InnoDB database on XAMPP's MariaDB 10.4. Check the copy's layout and `COPY-INFO.txt`, then put a MyISAM table back by following it.
