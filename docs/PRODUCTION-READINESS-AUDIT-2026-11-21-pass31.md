# Production readiness audit: pass 31

> **STATUS: COMPLETE** (2026-11-21).

- **Date:** 2026-11-21
- **Application:** XAMPP Toolbox 2.0.30 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `062ee8f` on a clean working tree. The shipped artifacts were built from `9cd4f61`. The only change since then is `release-hashes.json`.
- **Method:**
  - Re-checked each of the 17 pass-30 fixes in `9cd4f61` against the code it changed and the callers of that code.
  - Ran a fresh review aimed at what earlier passes covered least:
    - the desktop shell (Tauri config, CSP, capabilities, elevated relaunch)
    - the pre-stop gates of the component switches
    - folders that are themselves links
    - release hygiene
  - Ran the full automated gate locally.
  - Recomputed the release artifact hashes.

Nothing was installed and `D:\xampp` was not touched. The four findings were fixed afterwards: see [Remediation](#remediation). The fixes are in the working tree and not in the 2.0.30 binaries.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 3 |

**Verdict:** ready for release once M1 is fixed (or the layout it covers is documented as unsupported) and `release\` is cleaned (L2).

- Nothing found in this pass loses data or leaves production down with no way back in the app.
- All 17 pass-30 fixes hold up. None of them introduced a regression that I could find.
- The automated gate is fully green, including the UI smoke and packaging regression checks that pass 30 didn't run.

The one MEDIUM finding breaks the project's own launch rule ([PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md)): "unsupported operations refuse before mutation". In one layout, the MariaDB switch stops the live server before it finds out that it can't continue.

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

---

## MEDIUM

### M1. A MariaDB data folder that is a junction is refused only after MariaDB has been stopped

**Where:**
- [src/mariadb_update/inventory.rs:607](../src/mariadb_update/inventory.rs#L607). `external_tablespace_blocker_in` walks `mysql\data` with `min_depth(1)`, so it checks links *inside* the data folder but never the data folder itself.
- [src/mariadb_update/prepare.rs:1083-1130](../src/mariadb_update/prepare.rs#L1083-L1130). The rehearsal copies the data with `mariabackup` from the running server. That follows the junction, so prepare succeeds and marks the build ready.
- [src/mariadb_update/switch.rs:727-736](../src/mariadb_update/switch.rs#L727-L736). The space gate before the stop uses `checked_dir_size`, which also follows the junction, so this check passes too.
- [src/mariadb_update/switch.rs:806-830](../src/mariadb_update/switch.rs#L806-L830). Step 4 does a slow shutdown and stops MariaDB. Step 5 then calls `copy_tree(&data, …)`.
- [src/php_update/prepare.rs:800-807](../src/php_update/prepare.rs#L800-L807). `copy_tree` refuses a source that is itself a link: "is a link; copy it by hand if it's needed".

**What goes wrong:**
1. A user has moved their databases to a bigger or faster drive in the usual XAMPP way: `D:\xampp\mysql\data` is a junction to `E:\mysqldata`, and `my.ini` still says `D:\xampp\mysql\data`.
2. Prepare and every check before the stop pass.
3. The switch runs a slow shutdown (`innodb_fast_shutdown=0`, which can take minutes on a large InnoDB install) and stops MariaDB.
4. `copy_tree` refuses the junction, and the automatic rollback starts the old server again.
5. Every retry repeats the same outage. Nothing in prepare's readiness text warns about it.

**Effect:**
- No data is lost, and the automatic rollback is the well-tested path.
- But sites are down for the length of a slow shutdown plus a restart, for nothing, on every attempt.
- The rollback after a stop is also the riskiest place for something else to go wrong, such as a port taken during the window or a restart that fails.
- The full upgrade is *not* affected: `production_links` walks from the XAMPP root, so it sees `mysql\data` at depth 2 and refuses before the stop.

**Fix:**
- Check before anything stops, in both `inventory` (so prepare reports it as a blocker) and the pre-stop gates of `run_switch`. Refuse when `crate::cutover::is_link(&root.join("mysql").join("data"))` is true. `root_link_blocker` already writes a suitable message.
- Add a regression test: a `mysql\data` junction makes prepare blocked, and a switch refuses with "nothing was stopped".
- If supporting the layout is ever wanted, the copy would have to target the junction's destination and recreate the junction afterwards. That isn't needed for launch: a clear refusal before the stop is enough.

---

## LOW

### L1. A `mysql` folder that is itself a junction makes the MariaDB switch silently move the databases to the install's drive

This is the component-switch version of pass 30 L2. That fix covered the full upgrade only.

**Where:**
- `root_link_blocker` / `is_link` ([src/cutover.rs:710-745](../src/cutover.rs#L710-L745)) are called only from the full upgrade (`production_link_blocker`, `autopilot::prepare::validate_inputs`). No component mode calls them.
- [src/mariadb_update/switch.rs:830](../src/mariadb_update/switch.rs#L830). `data` (= `<root>\mysql\data`) is a real folder *inside* the junction's target, so `copy_tree` accepts it.
- [src/mariadb_update/switch.rs:837-845](../src/mariadb_update/switch.rs#L837-L845). The swap renames `<root>\mysql`, which is the junction itself, to `mysql-previous-*`. It then renames the incoming copy, a real folder on the install's drive, to `<root>\mysql`.

**What goes wrong:** `D:\xampp\mysql` is a junction to `E:\mysql`.
1. The switch succeeds. The live databases now sit in a real `D:\xampp\mysql\data` on D:, without any message.
2. `E:\mysql\data` stays where it was, but it is now stale. Anything that still backs up or syncs `E:\mysql` is copying old data, and the user has no reason to suspect it.
3. Finalize with delete removes `mysql-previous-*`, which is only the link. The stale tree on E: stays, and the journal records the old version as deleted.

Rollback works correctly, because it renames the junction back. The space check measures the right drive, so the switch can't fill D:. That is why this is LOW and not MEDIUM. I traced this through the code but didn't run it. I expect the PHP and phpMyAdmin switches to behave the same way for a junctioned `php` or `phpMyAdmin` folder, but I didn't trace those. Their folders hold only programs and config, so the effect there is smaller.

**Fix:** in the prepare and pre-stop checks of each component switch, call `root_link_blocker` on the component folder (`<root>\mysql`, `<root>\php`, `<root>\phpMyAdmin`). M1's check of `mysql\data` belongs in the same place.

### L2. `release\` holds the superseded 2.0.28 build next to 2.0.30

**Where:** `release\` contains nine files: the five 2.0.30 artifacts recorded in `release-hashes.json`, and also `xampp-toolbox-gui-2.0.28.exe`, `xampp-toolbox-2.0.28.exe`, `XAMPP Toolbox_2.0.28_x64_en-US.msi` and `XAMPP-Toolbox-2.0.28-x64-setup.exe`. [scripts/build-gui-release.ps1:154-159](../scripts/build-gui-release.ps1#L154-L159) only prints a warning about unrecorded files. The handoff convention is that `release\` holds exactly the five recorded files, with earlier ones moved to `release archive\`.

**What goes wrong:** anyone who uploads `release\*` publishes 2.0.28 next to 2.0.30. 2.0.28 doesn't have the pass-29 fixes, which include H1 (a PHP rollback that could be blocked), or the pass-30 fixes. It also has no entry in the current `release-hashes.json`, so a user can't check its hash against anything you publish now.

**Fix:**
- Now: move the four 2.0.28 files to `release archive\2.0.28-before-2.0.30\`.
- To stop it happening again: have the build script move unrecorded files into `release archive\` itself, or refuse to finish while any remain, instead of only warning.

### L3. The handoff that the docs point to for build status still describes 2.0.22

**Where:**
- [NEXT_SESSION.md](../NEXT_SESSION.md) opens with "2.0.22 built and verified" and lists the 2.0.22 hashes. Its last commit is earlier on 2026-11-21, before the 2.0.28 and 2.0.30 builds.
- [docs/README.md:7-12](README.md) names pass 30 and 2.0.30 as current, then says: "See the current handoff for test, build and publication status".

**What goes wrong:** the only record of how 2.0.30 was built and gated is `release-hashes.json` and the commit message. Someone preparing the public release, or a later session following the docs, reads 2.0.22's gate results and hashes as current.

**Fix:** add a 2.0.30 section to `NEXT_SESSION.md` with the source commit, the gate results (see Verification below), the five hashes, and the state of `release\`. Mark the 2.0.22 sections as history.

---

## Pass-30 fixes: re-check

All 17 do what the pass-30 commit (`9cd4f61`) says. I found no side effects that are worth a finding.

| Pass-30 item | Result on re-check |
| --- | --- |
| M1, earlier rollback hides a later stopped attempt | **Sound.** `production_rolled_back` now needs the rollback to be dated within the current attempt, either by the journal's session snapshot or by a `RollbackProduction` history record at or after `started_at`. It also needs `!maintenance::pending`, and an unreadable pending state counts as pending. The journal stores a snapshot of the session, so a later session save can't make an old journal look current. The regression test covers the exact pass-30 scenario. |
| M2, manual PHP rollback leaves the site down | **Sound.** Holders in `php` and `previous_dir` are refused before Apache is stopped. If the first rename fails, Apache is started again, but only when the stop succeeded and `php\php.exe` is still there. Errors from a manual rollback now say whether Apache is running. Leftover: a `failed_dir` that was never created stays in the journal, but a retry picks a new name, so it does no harm. |
| M3, fixed 30-minute `mariadb-upgrade` limit | **Sound.** The limit is now `max(30 min, 3 × rehearsal)`, it's shown in the readiness text and in the error, and multiplying by 3 can't overflow. |
| M4, recovery copy refuses `mysql-failed-*` | **Sound.** A bare MariaDB folder is accepted, but the exception for folders inside the live install applies only to a folder named `mysql-failed-*` directly under the root that has `bin\mysqld.exe` and `data`. A datadir in `my.ini` that names the install's `mysql\data` maps to the folder's own `data`. The checks that the source is stopped and that its data is confined to `data` still run. The finalize message names the GUI action and the CLI command. |
| L1, rollback dump time limit | **Sound.** The dump runs *before* `rollback_journal`'s uncancellable section, so Cancel still stops it even with no time limit. |
| L2, junction production root | **Sound for the full upgrade.** Both Automatic (`validate_inputs`, preflight) and the wizard (`production_link_blocker`) are covered. Component modes aren't: see L1 above. |
| L3, HTTPS certificate change not seen | **Sound.** The leaf certificate's SHA-256 comes from rustls `TlsInfo`. A change is a warning in the health step's summary, which the Automatic page shows. An older baseline without fingerprints compares nothing. |
| L4, refused re-pin replaces the cached ZIP | **Sound.** The download goes to `<zip>.pin-candidate`. It replaces the cached file only after an approved pin, or on a preview when no cached file exists, and is deleted otherwise. Leftover: the pin is recorded before the candidate is renamed into place. If that rename fails, stage's hash check catches the mismatch and the message says what to do, so this needs no action. |
| L5, extension changes during an open full upgrade | **Sound.** `guard_live_php` calls `ensure_no_full_upgrade_open_for`. |
| L6, hosts-file window | **Sound.** `httpd -S` and building the vhosts text run first, and the hosts file is read again right before it is written. |
| L7, space gates count unreadable files as zero | **Sound.** Both gates use `checked_dir_size` and refuse before the stop. |
| L8, account check without a timeout | **Sound.** It uses `output_with_timeout(PROBE_TIMEOUT)`, and a timeout gives the same refusal. |
| L9, CLI `stage` overlap check | **Sound.** It falls back to `auto_detect_root()`. |
| L10, re-wrap provenance | **Sound.** A dirty tree is refused, except for `release-hashes.json` itself. The record is worked out before the copy, and the copied file's hash is checked. |
| L11, versions not compared | **Sound.** `Assert-VersionsAgree` reads eight sources, and the packaging regression exercises it. All of them say 2.0.30. |
| L12, garbled messages | **Sound.** All seven are fixed, and `tests/message_spacing.rs` guards against new ones. |
| L13, README control character | **Sound.** `installer/README.md` contains no 0x08 byte. |

## Verification

All checks were run on the clean tree at `062ee8f`, with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,162 passed, 0 failed, 22 ignored (opt-in). |
| `npm run build` then `npm run test:ui` (from `D:\…`) | All UI smoke checks passed. |
| `tests\packaging_regression.ps1` | Passed: build provenance, version agreement, MSI payload, and the Inno failure paths. |
| `npm audit` | 0 vulnerabilities. |
| `cargo audit` | Exit 0. The same 7 allowed warnings as passes 28 to 30: unmaintained `chrono`, `proc-macro-error`, `zbus_names`, `zvariant` and `zvariant_derive`, and unsound `glib` and `rustix`. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`. The portable GUI and CLI match `target\release` byte for byte. The manifest records commit `9cd4f61`, `dirty: false` and `msi_payload_matches_exe: true`. |

The working tree was still clean after these runs.

## Areas reviewed in this pass and found sound

- **Desktop shell:**
  - The CSP is strict: `default-src 'self'`, no inline scripts, `base-uri 'none'`, `form-action 'none'`, and `withGlobalTauri` is off.
  - Capabilities are only `core:default`, `dialog:default` and `opener:default`, for the main window only.
  - The elevated relaunch quotes the work folder for Windows argument parsing and passes only allow-listed environment overrides. The production-write opt-in isn't one of them.
  - The database password goes only into a non-elevated child's environment, never onto a command line.
- **Production write authorisation:** the GUI path (administrator plus the XAMPP folder typed again) needs no environment variable, and the CLI needs `--approve`, `--confirm-root` and the environment opt-in. Both match the README.
- **File copies:** every robocopy `/MIR` goes through `safety_io::separate` and a link scan first, with `/XJ` set. The full upgrade refuses links anywhere under the root apart from htdocs-internal workspace links.
- **MariaDB rollback:** the version and layout of the source are checked before the stop, the failed folder is never deleted on rollback, and the error says whether MariaDB is running.

---

## Remediation

| Finding | Fix |
| --- | --- |
| M1 | `external_tablespace_blocker_in` ([src/mariadb_update/inventory.rs](../src/mariadb_update/inventory.rs)) now refuses a data folder that is itself a junction or symbolic link. Prepare reports it as a blocker, the switch refuses before the stop ("nothing was stopped"), and the full upgrade's data-folder check picks it up too. Test: `a_data_folder_that_is_a_junction_is_a_blocker_before_the_stop`. |
| L1 | New `mysql_folder_link_blocker` (MariaDB, called from the same check, so prepare and the pre-stop gate both use it) and `php_folder_link_blocker` (a blocker in `php check`, and a refusal in `check_before_incoming_copy` before anything stops). phpMyAdmin already refused a linked folder; it now uses the same `is_link` test, which also covers junctions. Tests: `a_mysql_folder_that_is_a_junction_is_a_blocker`, `a_php_folder_that_is_a_junction_is_a_blocker`. |
| L2 | The four 2.0.28 files were moved to `release archive\2.0.28-before-2.0.30\`, and `release\` holds exactly the five recorded files. `scripts/build-gui-release.ps1` now moves any unrecorded file into `release archive\superseded-<version>-<time>` and warns, instead of only warning. |
| L3 | [NEXT_SESSION.md](../NEXT_SESSION.md) now opens with the 2.0.30 build, its hashes and gate results, and says the pass-31 fixes are source-only. |
