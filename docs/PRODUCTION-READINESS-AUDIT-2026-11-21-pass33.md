# Production readiness audit: pass 33

> **STATUS: COMPLETE** (2026-11-21). Both findings were fixed in 2.0.33: see [Remediation](#remediation).

- **Date:** 2026-11-21
- **Application:** XAMPP Toolbox 2.0.30 (Windows desktop app and CLI, shipped as an MSI plus an Inno Setup wrapper)
- **Review target:** HEAD `062ee8f` plus the uncommitted pass-31 and pass-32 fixes in the working tree (9 modified files) and the two untracked audit reports for passes 31 and 32.
- **Method:**
  - Reviewed the pass-32 fix: the 60-minute `mariadb-upgrade` limit in the full upgrade. That covered how it is killed, whether an outer watchdog could cut it short, and what the rollback does if a child process outlives it.
  - Ran a fresh review aimed at the modules that earlier audits cite least or not at all:
    - `current_stack.rs` and `php_update/phpmyadmin_compat.rs` (no earlier audit cites them)
    - phpMyAdmin `login.rs`, `validate.rs` and `storage_repair.rs`
    - `local_sites/paths.rs`
    - the operation lock in `safety_io.rs`
  - Ran a fresh review of three cross-cutting questions:
    - How Windows services and running programs are matched to the install, for the full upgrade's stop, start and rollback, and for the wizard's review step.
    - How the MSI and the Inno wrapper behave when the app is upgraded while an operation runs.
    - Whether the embedded compatibility data (the phpMyAdmin PHP ranges, and the PHP and MariaDB support tables) is current. I checked the phpMyAdmin data against the live `version.json` it cites.
  - Ran the full automated gate locally, including the UI smoke, packaging regression and dependency audits that pass 32 skipped.
  - Recomputed the release artifact hashes.

Nothing was installed, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 0 |
| LOW | 2 |

**Verdict:** ready for release once the pass-31 and pass-32 fixes are committed, the version is bumped and a new build is made with `scripts\build-gui-release.ps1`. Neither LOW finding needs to block that build.

- Nothing found in this pass loses data, leaves production down, writes to the wrong target, or reports success that isn't true.
- The pass-32 fix is correct, and nothing else in the app cuts it short (see [Pass-32 fix: re-check](#pass-32-fix-re-check)).
- The audit series is converging. Passes 31 and 32 found one MEDIUM each, and this pass found none in the areas reviewed.
- 2.0.30 should still not be published, because it predates the pass-31 and pass-32 fixes. `NEXT_SESSION.md` already records this.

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

## LOW

### L1. The wizard's service-registration review matches the install path as text, and treats a failed service listing as "no services"

**Where:**
- [src/cutover.rs:618-627](../src/cutover.rs#L618-L627). `list_production_service_registrations` keeps every service whose image path *contains* the lowercased production root. It turns a failed `sc` listing into an empty list (`unwrap_or_default()`).
- [src/cutover_wizard/steps.rs:456-470](../src/cutover_wizard/steps.rs#L456-L470). `ReviewServiceRegistrations` accepts exactly two matches automatically. Any other count fails the step until the operator ticks the registrations they expect.
- The same substring test feeds the "Production services" and "Windows services" notes in [src/cutover.rs:514-527](../src/cutover.rs#L514-L527), [src/rehearse.rs:157-176](../src/rehearse.rs#L157-L176) and [src/prepare.rs:211-221](../src/prepare.rs#L211-L221).
- By contrast, the services that actually get stopped, started and rolled back are matched by exact, normalised executable path in `find_owned_service` ([src/services.rs:139-166](../src/services.rs#L139-L166)). So this finding affects only what the operator is shown and asked to confirm.

**What goes wrong:**
1. **Over-matching.** Production is `D:\xampp`, and the user keeps another install at `D:\xampp-old` or `D:\xampp8` with its own services registered. `d:\xampp` is a substring of `d:\xampp-old\apache\bin\httpd.exe`, so the other install's services are listed as referencing production. The step refuses ("4 service registration(s) reference the production path (expected 2)"), and the list asks the operator to confirm another install's services as production's.
2. **A failed listing looks like "no services".** If `sc` can't be listed, the step shows "No service registrations reference the production path" and fails with "0 service registration(s) … (expected 2)". There are no checkboxes to tick. Confirming an empty list leaves `confirmed_service_registrations` empty, so the next run fails the same way. The real cause is never shown.

**Effect:**
- Advanced mode only. Automatic mode doesn't run this step.
- Nothing is stopped or changed on the strength of this list, and no wrong service is acted on.
- The operator can get past it by ticking the right entries (case 1), or by running RunGates out of sequence (case 2). `require_preflight_gates` allows that, and the later steps depend on RunGates, not on this step. But neither route is obvious from the message, and case 2 hides the real error.

**Fix:**
- Match on a path boundary. Use `service_executable` plus `normalized`, as `find_owned_service` does, and keep a service only when its executable is strictly under the production root (`safety_io::path_is_strictly_nested`). Apply the same helper to the four note sites listed above.
- Return the listing error from `list_production_service_registrations` instead of an empty list, and have the step fail with "Windows services couldn't be listed (…)". `rehearse.rs` already does this.
- Tests: an image path under `D:\xampp-old` isn't counted for `D:\xampp`, and a failed listing gives an error that names the cause, not "0 registrations".

### L2. The docs index doesn't list pass 32, and the pass-31 and pass-32 work exists only in the working tree

**Where:**
- [docs/README.md:7](README.md) and its "Latest readiness audit" row (line 17) both name **pass 31** as the latest audit. [Pass 32](PRODUCTION-READINESS-AUDIT-2026-11-21-pass32.md) and its M1 fix aren't mentioned. The same row also lists pass 28 twice ("… [pass 28] (earlier list continues): [pass 28] …").
- `git status`: the pass-31 and pass-32 fixes (9 modified files, including `src/cutover_wizard/steps.rs`, `src/mariadb_update/inventory.rs`, `src/php_update/switch.rs` and `scripts/build-gui-release.ps1`) are uncommitted. Both audit reports are untracked.

**What goes wrong:**
- Anyone who follows the docs to the latest audit (a later session, or you before release) sees pass 31 as current and misses pass 32 M1. They could build without checking that the `mariadb-upgrade` limit fix is in.
- The two most recent rounds of fixes, with their regression tests, exist only in this working tree. A `git checkout`, `git stash` or `git clean` would lose them, along with the two reports. The release script refuses a dirty tree, so this can't produce a wrongly labelled build. But until a commit is made, nothing protects the work.

`NEXT_SESSION.md` already says that the pass-31 and pass-32 fixes are "source-only" and need a version bump. This finding is only about the index and the uncommitted state.

**Fix:**
- Commit the pass-31 and pass-32 fixes and both reports (and this one) before bumping the version.
- Remove the duplicate pass-28 link from `docs/README.md`.

**Already done with this report:** `docs/README.md` now names pass 33 as the latest audit, with passes 32 and 31 before it. The duplicate pass-28 link and the uncommitted state are still open.

---

## Pass-32 fix: re-check

| Question | Result |
| --- | --- |
| Is the 60-minute limit applied to the live `mariadb-upgrade`? | **Yes.** `upgrade_system_tables` calls `run_with_timeout(&mut command, SYSTEM_TABLES_UPGRADE_TIMEOUT)` ([steps.rs:3005-3014](../src/cutover_wizard/steps.rs#L3005-L3014)). The other `prepare::run` callers keep the 120-second client limit, which is right for them. |
| Can anything outside the step cut it short? | **No.** Nothing in `jobs.rs`, `autopilot/*`, the Tauri commands or the UI treats a long silent step as stalled. The keep-awake guard is held for the whole job in both the GUI (`commands.rs:149`) and the CLI (`main.rs:985`), so Windows won't sleep part-way. While the job runs, the shutdown guard refuses `WM_QUERYENDSESSION`. |
| Is the timeout message reached? | **Yes.** `run_with_timeout_bytes` produces "did not finish within N seconds", and `system_tables_upgrade_error` matches that text. The test `the_upgrade_limit_is_what_stops_a_slow_tool` uses a real child process. |
| What if a child of `mysql_upgrade` outlives the kill? | **No action needed.** `child.kill()` ends `mysql_upgrade` but not the `mysqlcheck` it started. The rollback then stops MariaDB with `MARIADB_STOP_TIMEOUT`, and that disconnects `mysqlcheck`, so it exits. The rename that follows uses `rename_with_retry` with `RENAME_TIMEOUT`, which covers the short time a closing `mysqlcheck.exe` keeps its folder in use. At worst the rename gives up, and the rollback is retried from the recovery screen. The tree it was working on is the discarded promoted copy. |
| Can Cancel stop it? | **No, and that's intended.** `run_with_timeout` doesn't poll for Cancel. The close dialog already says that "steps that can't be stopped safely finish anyway", and the progress text now states the 60-minute bound. |

## Verification

All checks were run on the working tree (HEAD `062ee8f` plus the pass-31 and pass-32 changes), with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,168 passed, 0 failed, 22 ignored (opt-in). That matches the count recorded after the pass-32 fix. |
| `npm run build` then `npm run test:ui` (from `D:\…`) | All UI smoke checks passed. |
| `tests\packaging_regression.ps1` | Passed: build provenance (dirty tree refused), version agreement, MSI payload, and the Inno failure paths. |
| `npm audit` | 0 vulnerabilities. |
| `cargo audit` | Exit 0. The same 7 allowed warnings as passes 28 to 31: unmaintained `chrono`, `proc-macro-error`, `zbus_names`, `zvariant` and `zvariant_derive`, and unsound `glib` and `rustix`. None of them is new. |
| Release artifacts | All five SHA-256 values in `release-hashes.json` match the files in `release\`, and `release\` holds exactly those five files. The portable GUI and CLI match `target\release` byte for byte. The manifest records commit `9cd4f61`, `dirty: false` and `msi_payload_matches_exe: true`. These are the 2.0.30 binaries, so they don't contain the pass-31 or pass-32 fixes. |

The working tree was left as it was found, apart from this report and the docs index entry for it.

## Areas reviewed in this pass and found sound

- **Embedded compatibility data:**
  - `phpmyadmin-version.json` (recorded 2026-10-31) matches the live phpMyAdmin `version.json` exactly: 5.2.3 supports `>=7.2,<8.4`, and 4.9.11 supports `>=5.5,<8.0`.
  - The PHP support table records 8.1 as ended on 2025-12-31 and 8.2 as ending on 2026-12-31, with the October 2026 security minimums.
  - The MariaDB table goes up to 11.8 and 12.3.
  - A version missing from the data is reported as "unverified", never as compatible.
- **`current_stack.rs`:** reads only version resources and `package.json`, with a 64 KiB limit. It runs nothing and never guesses the bundle version from component versions.
- **phpMyAdmin login probe:**
  - Redirects and the login form's `action` must stay on the same loopback origin under `/phpmyadmin/`. Credentials and tokens never leave the module, and hidden fields are size-limited.
  - The main page must prove an authenticated session (`maincontainer`, a server version, the `mysql` database, and the expected release number).
- **phpMyAdmin validation evidence:**
  - Before the switch, `verify` re-hashes the preparation marker and the review file, compares the runtime fingerprint, and checks the installed version.
  - Stale evidence is deleted before a new validation starts.
  - Executable themes, headers and footers, and custom external paths are refused rather than run.
- **phpMyAdmin storage repair:** the repair is journalled step by step. The data is backed up before any offline change, and backup space is checked first. `recover_stopped` checks that the data still matches its inventory before calling the repair abandoned.
- **Matching services and programs to the install:**
  - Stop, start and rollback use `find_owned_service`, an exact normalised executable match. Exactly one Apache and one MariaDB service must match.
  - Any other program running from the install blocks the full upgrade before the stop. That includes FileZilla, Mercury, Tomcat and the Control Panel.
  - The rollback refuses while any `mysqld.exe` from either tree is running.
- **MariaDB server executable:** a prepared build without `bin\mysqld.exe` fails at the rehearsal start, before anything stops. The switch's process gate accepts `mysqld.exe` and `mariadbd.exe`.
- **Upgrading the app mid-operation:**
  - The Inno wrapper waits on `AppMutex=XAMPPToolbox.OperationRunning`.
  - The MSI has no such check. But the app refuses `WM_QUERYENDSESSION` while a job runs, so Restart Manager can't close it under the default `MSIRMSHUTDOWN`. The README says to let running jobs finish before upgrading.
- **Operation lock:**
  - It is a `Global\` mutex named from the hash of the normalised root, with an owner-only DACL. A mutex owned by another account is refused with a clear message. An abandoned mutex (from a crashed process) is taken over.
  - Re-entry on the same thread shares the guard through a thread-local `Weak`. The guard is `!Send`, so it can't be released from the wrong thread.
- **Compatibility-path hints (`local_sites/paths.rs`):** read-only and bounded (2,000 entries, 200 files, 4 MiB). They don't follow links, and they keep to the site folder after canonicalising. A suggested prefix that would hide a real file or folder is refused.
- **PHP switch outcome text:** "Your XAMPP wasn't changed" appears only when the switch returned an error *and* a fresh status read shows no open journal. When the status can't be read, the page says the state is unknown (pass 12 L4 still holds).

---

## Remediation

Both findings were fixed in **2.0.33**, together with the pass-31 and pass-32 fixes.

| Finding | Fix |
| --- | --- |
| L1 | New `services::registrations_under_root` keeps a service only when its program is strictly inside the install folder, using the existing boundary-aware `service_runs_from` that the stop, start and discovery paths already use. `list_production_service_registrations` ([src/cutover.rs](../src/cutover.rs)) now returns an error naming the cause when Windows services can't be listed, instead of an empty list. The wizard step, the CLI `cutover wizard service-registrations` command and the GUI command pass that error on, and the Advanced panel shows it in place of "No service registrations reference the production path". The "Production services" gate note ([src/cutover.rs](../src/cutover.rs)), the rehearsal's "Windows services" note ([src/rehearse.rs](../src/rehearse.rs)) and the prepare warning ([src/prepare.rs](../src/prepare.rs)) use the same boundary match, and a failed listing in the gate note now says so. Test: `services_are_matched_to_the_install_on_a_folder_boundary` (a sibling `xampp-old` service isn't counted, an unrelated service isn't counted, and case and separator style don't matter). |
| L2 | The pass-31, pass-32 and pass-33 fixes and reports are committed. The duplicate pass-28 link in `docs/README.md` is removed. |

Version bumped from 2.0.30 to 2.0.33 in all eight places (`package.json`, both `package-lock.json` entries, `tauri.conf.json`, both `Cargo.toml` files and both `Cargo.lock` entries). `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged.
