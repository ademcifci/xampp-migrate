# Production readiness audit: pass 32

> **STATUS: COMPLETE** (2026-11-21). M1 was fixed afterwards: see [Remediation](#remediation). The fix is in the working tree and not in the 2.0.30 binaries.

- **Date:** 2026-11-21
- **Application:** XAMPP Toolbox 2.0.30 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `062ee8f` plus the uncommitted pass-31 fixes in the working tree (8 files: `src/mariadb_update/inventory.rs`, `inventory_tests.rs`, `src/php_update/inventory.rs`, `src/php_update/switch.rs`, `src/phpmyadmin_update/inventory.rs`, `scripts/build-gui-release.ps1`, `NEXT_SESSION.md`, `docs/README.md`).
- **Method:**
  - Re-checked each pass-31 fix against its callers. That covers the prepare and pre-stop paths for MariaDB, the PHP check, the PHP switch's pre-copy gate, the recovery copy and the full upgrade.
  - Ran a fresh review aimed at what earlier passes covered least:
    - the full upgrade's start-after-swap sequence, including `mariadb-upgrade` after a MariaDB series change
    - the promote step's gates and free-space check
    - the phpMyAdmin switch, restore and finalize
    - the backup export loop, and how it handles failed or partial exports
    - carry-forward and finalize: what the old install may still hold when it is deleted
    - the desktop shell's close-while-running guard, and how the UI renders text
    - the CLI's exit codes for rolled-back and needs-recovery outcomes
  - Ran clippy and the full Rust test suite on the working tree.
  - Recomputed the release artifact hashes.

Nothing was installed, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 0 |

**Verdict:** ready for release once M1 is fixed and a new version is built that includes both the pass-31 fixes and M1.

- Nothing found in this pass loses data. Nothing leaves production down without the app's own rollback.
- The pass-31 fixes are correct and wired into every path that needs them (see [Pass-31 fixes: re-check](#pass-31-fixes-re-check)).
- The shipped 2.0.30 binaries in `release\` were built before the pass-31 fixes, so they still have pass-31 M1. `NEXT_SESSION.md` already records this, so it isn't a new finding. But 2.0.30 should not be published as the release.

### Use case and how severity is ranked

The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and editing the hosts file are all expected. An attacker who already controls the account is out of scope. What counts:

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

- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): trust on first use for new XAMPP releases, the hidden "Check for updates", and CI
- unsigned releases
- the decision to drop NSIS
- the need for VM testing
- documented prerequisites, such as Apache and MariaDB being registered as Windows services

---

## MEDIUM

### M1. After a MariaDB series change, the full upgrade gives `mariadb-upgrade` two minutes on the live server, and nothing rehearses it first

This is the full-upgrade version of pass 30 M3. That fix covered the MariaDB component switch only.

**Where:**
- [src/cutover_wizard/steps.rs:261-275](../src/cutover_wizard/steps.rs#L261-L275). Start production services compares the rollback tree with the promoted tree. If the MariaDB series changed (for example 10.1 or 10.3 to 10.4), it adds `UpgradeSystemTables` to the start sequence ([steps.rs:2975-2986](../src/cutover_wizard/steps.rs#L2975-L2986)).
- [src/cutover_wizard/steps.rs:2996-3003](../src/cutover_wizard/steps.rs#L2996-L3003). `upgrade_system_tables` runs `mariadb-upgrade` (or `mysql_upgrade` on 10.4) through `crate::mariadb_update::prepare::run`.
- [src/mariadb_update/prepare.rs:711-716](../src/mariadb_update/prepare.rs#L711-L716). `run` uses `CLIENT_TIMEOUT`, which is **120 seconds**. It is meant for "SELECT, SET, SHUTDOWN, mysqladmin". When the deadline passes, the child process is killed and the step fails.
- By contrast, the component switch uses `live_upgrade_timeout` ([prepare.rs:725-727](../src/mariadb_update/prepare.rs#L725-L727)). That limit is at least 30 minutes, and three times what the rehearsal on a full copy of the data took. The rehearsal is what measures that time.
- The full upgrade has no such rehearsal. `upgrade_tool` is called only from `upgrade_system_tables`. The full upgrade's test instance loads the SQL dumps into the staged server, which doesn't exercise an in-place upgrade of the data files. So this step runs for the first time on production, after the point of no return.

**What goes wrong:**
1. A user on an older XAMPP (MariaDB 10.1 to 10.3) runs the Automatic full upgrade to a current XAMPP (MariaDB 10.4). These are the users with the most reason to use the tool.
2. Backup, test instance, stop, cold snapshot and promote all succeed. The new tree is copied into place and the old install becomes the rollback folder.
3. Start production services starts the new MariaDB on the old data files and runs `mysql_upgrade`. That tool runs `mysqlcheck --check-upgrade --auto-repair` over every database before it fixes the system tables. A few hundred databases, thousands of WordPress tables, or one large MyISAM table that needs a repair can easily take more than two minutes.
4. At 120 seconds the tool is killed and the step fails. The Automatic upgrade rolls back after the swap: it stops the services, renames the old install back and starts it. In Advanced mode the user has to run Rollback themselves.
5. Every retry repeats the whole full-upgrade outage (stop, snapshot, promote copy, start, rollback) and fails at the same point. The error is "mariadb-upgrade failed: …" with a timeout. It doesn't say that the limit is the cause, or that a larger install needs more time.

**Effect:**
- No data is lost. The rollback restores the original tree with its own untouched `mysql\data`, and that path is well tested.
- But for any install above a modest size, the full upgrade can't succeed across a series change. Each attempt costs the longest outage the tool causes, for nothing.
- Killing `mysql_upgrade` part-way through a `--auto-repair` leaves those tables half-repaired in the promoted copy. That copy is discarded on rollback, so it doesn't matter today. It would matter if anyone kept the new install after a failure, for example by fixing it by hand instead of rolling back.

**Workaround today:** update MariaDB first with the MariaDB component update, to the same series the new XAMPP ships. That path rehearses the upgrade on a copy and uses the proper limit. The full upgrade then sees no series change and skips `mariadb-upgrade`. I didn't run this end to end. Nothing in the app suggests it.

**Fix:**
- Give `upgrade_system_tables` the same kind of limit as the component switch. Use `run_with_timeout(&mut command, …)` with at least `UPGRADE_TIMEOUT` (30 minutes), instead of `run`. The step already sits after Validate production, and it runs during the planned maintenance window.
- Better: time the upgrade before the stop. Run `mariadb-upgrade` against a throwaway copy of production's data under the staged server during preparation, the way MariaDB mode's prepare does. Then use `live_upgrade_timeout(measured)` on the live run, and show the measured time in the readiness text. A rehearsal that fails or takes too long refuses before anything is stopped. That makes the full upgrade follow the launch rule "unsupported operations refuse before mutation".
- When the limit is hit, say so: "mariadb-upgrade didn't finish within N minutes; the old install was put back". Point to the MariaDB component update as the route for large installs.
- Regression test: a fake `StartAction::UpgradeSystemTables` executor that sleeps past `CLIENT_TIMEOUT` must not fail under the new limit. A unit test also asserts that the full upgrade's limit is never below `UPGRADE_TIMEOUT`.

---

## Pass-31 fixes: re-check

All four do what the pass-31 remediation table says. I found no regressions.

| Pass-31 item | Result on re-check |
| --- | --- |
| M1, a `mysql\data` junction is refused only after the stop | **Sound.** `external_tablespace_blocker_in` now checks the data folder itself before walking it. Prepare reaches this through `inventory.rs:350`, the switch's pre-stop gate through `switch.rs:699`, the full upgrade through `cutover.rs:685` (`data_outside_datadir`) and the wizard's `steps.rs:2016` and `steps.rs:2675`, and the recovery copy through `recovery_copy.rs:531`. The test covers both the blocker and `data_outside_datadir`. |
| L1, a `mysql` or `php` folder that is a junction | **Sound.** `mysql_folder_link_blocker` runs first in `external_tablespace_blocker`, so it reaches every caller listed above. The PHP blocker is pushed before `update_supported` is computed ([src/php_update/inventory.rs:192-206](../src/php_update/inventory.rs#L192-L206)), so prepare refuses too (`prepare.rs:162-173`). The switch's `check_before_incoming_copy` refuses before the incoming copy and before Apache is stopped. phpMyAdmin now uses `is_link`, which also covers junctions. |
| L2, superseded files in `release\` | **Sound.** `release\` holds exactly the five recorded files. The build script now moves unrecorded files to `release archive\superseded-<version>-<time>` instead of only warning. It works out the archive folder from the resolved parent of `$OutDir`. |
| L3, a stale handoff | **Sound.** `NEXT_SESSION.md` opens with the 2.0.30 build, its hashes and gate results. It says the pass-31 fixes are source-only and lists the eight places the version must be bumped. |

## Verification

All checks were run on the working tree (HEAD `062ee8f` plus the pass-31 changes), with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,165 passed, 0 failed, 22 ignored (opt-in). That is 3 more than pass 31's 1,162: the three new pass-31 junction tests. |
| UI smoke, packaging regression, `npm audit`, `cargo audit` | **Not re-run in this pass.** Pass 31 ran them on `062ee8f`. The pass-31 changes don't touch the UI, the packaging, or either lock file. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`. The portable GUI and CLI match `target\release` byte for byte. The manifest records commit `9cd4f61`, `dirty: false` and `msi_payload_matches_exe: true`. |

## Areas reviewed in this pass and found sound

- **Promote (full upgrade):**
  - Every gate runs before the rename: the services stopped, the preview complete and reviewed, the cold snapshot current and not partial, a verified backup, free space that can be read, no retained component copies, no htdocs links it can't carry.
  - The incomplete marker is written before the rename. Without it, the rename refuses.
  - The copies after the rename can't be cancelled, and they turn a panic into a recorded failure.
  - Minor note, not a finding: the promote free-space check sizes the preview and snapshot with the lenient `disk::dir_size`. Both are copies the app made in its own work folder, so unreadable files there aren't a realistic case.
- **phpMyAdmin switch:**
  - The journal is written before the incoming copy, and the renames are all-or-nothing.
  - Restore checks the old folder against its recorded inventory before putting it back. It refuses ambiguous live and failed folders instead of guessing.
  - Finalize refuses to delete a previous copy whose `tmp` holds anything other than the Twig cache.
- **Backups:** a failed or cancelled backup is deleted and can't become "latest". A database that fails to export is recorded as failed rather than dropped, and the full upgrade refuses a backup with failed exports. The `mysql` system database is always included. The MyISAM and Aria consistency caveat is written into the manifest.
- **Carry-forward and finalize:**
  - Each item left only in the old install is a recorded Carry or Leave decision, and the finalize notice lists what's left.
  - Deleting the old install refuses when it holds copies kept by earlier component updates, overlaps the work folder, or doesn't look like XAMPP.
  - The old install is renamed to a scrap name before deletion.
- **Desktop shell:** closing the window while an operation runs is blocked with an explanation. The UI writes all dynamic text with `textContent`. The only `innerHTML` is a static template with an internal prefix.
- **CLI:** MariaDB, PHP and phpMyAdmin switches exit with code 2 on `rolled_back` and code 3 on `needs_recovery`. Scripts can't mistake a failed switch for success.
- **PHP extensions:** extension DLLs the old `ext` has and the new build lacks (Xdebug, sqlsrv) are copied in. A DLL built for an older PHP is caught by the test instance's startup-message check, which blocks prepare.

---

## Remediation

| Finding | Fix |
| --- | --- |
| M1 | `upgrade_system_tables` ([src/cutover_wizard/steps.rs](../src/cutover_wizard/steps.rs)) now runs `mariadb-upgrade` through `run_with_timeout` with `SYSTEM_TABLES_UPGRADE_TIMEOUT` (60 minutes) instead of the 120-second client limit. That is twice MariaDB mode's `UPGRADE_TIMEOUT` floor. With no rehearsal to size it, the limit errs long: one that's too short fails a working upgrade on every attempt, while one that's too long only delays the rollback of a hung tool. The progress text says the step checks every table and can take up to 60 minutes. A timeout now says that the limit was the cause, and names the MariaDB update (to the series the new XAMPP ships) as the route for a larger install. Other failures keep the "mariadb-upgrade failed: …" text. Tests: `system_table_upgrade_gets_at_least_the_live_switch_limit`, `a_system_table_upgrade_timeout_says_so_and_names_the_mariadb_update`, `the_upgrade_limit_is_what_stops_a_slow_tool`. Gate after the fix: clippy clean, 1,168 passed, 0 failed, 22 ignored. |

**Not done:** timing `mariadb-upgrade` on a copy of the data during preparation, so the full upgrade refuses before the stop when the upgrade would fail or run too long. That is the fuller fix described under M1. It is a larger change: the full upgrade would need a rehearsal server on a copy of `mysql\data`, which it doesn't have today. With the 60-minute limit, the remaining exposure is an install whose upgrade takes longer than 60 minutes. That install still rolls back cleanly, and the new message points it to the MariaDB update.
