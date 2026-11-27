# Production readiness audit: pass 38

> **STATUS: FIXED IN SOURCE** (2026-11-27). Both findings were fixed the same day and the version was bumped to 2.0.39. Nothing was committed or built. See [Remediation](#remediation).

- **Date:** 2026-11-27
- **Application:** XAMPP Toolbox **2.0.38**, source HEAD `e008528` on `audit/pass-30`. It differs from the build commit `1cf8376` only in `NEXT_SESSION.md` and `release-hashes.json`. `scripts\release-status.ps1` reports `release\` as **CURRENT**. The working tree was clean.
- **Method:**
  - Read [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) and passes 30 to 37 first, so nothing already decided or fixed is reported again.
  - Ranked every source file by how often passes 11 to 37 cite it, then read the least-cited modules in full:
    - `phpmyadmin_update/storage.rs`, `schema.rs`, `storage_create.php` and `login.rs`
    - `php_update/support.rs` and `mariadb_update/support.rs` (the security and end-of-life tables)
    - `mariadb_update/ini.rs` (the `my.ini` carry-over)
    - `local_https/apache_conf.rs`
    - `cutover_wizard/maintenance.rs`
    - `path_defaults.rs`, `wp_config.rs` and `config_pack.rs`
  - Checked three questions across the whole codebase, since reviews of one module at a time miss them:
    - Does every child process have a deadline and honour Cancel?
    - Are Windows loader error dialogs suppressed?
    - Do the UI's HTML sinks and the backup folder timestamps hold up?
  - Re-checked the open flaky UI smoke test from NEXT_SESSION.md, and the dates in the support tables against today's date.
  - Ran the full local gate (see [Verification](#verification)).

Nothing was installed, nothing was built for release, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 1 |

**Verdict: 2.0.38 is fit to take into VM qualification as built.** Neither finding can lose data or report a false success.

- **M1** is a recurrence of a defect class that passes 2, 20 and 30 fixed elsewhere: child processes that can hang with no deadline and no Cancel. Some of these sit on recovery paths and on paths that have already changed files. It is worth fixing before a public release, because the fix is mechanical and the symptom (a job that never ends) is the kind that leads an operator to kill the app mid-change.
- **L1** is small: a damaged support-table override is silently ignored, then silently overwritten.

Neither finding blocks VM qualification of 2.0.38. If both are fixed, the fixes go into 2.0.39 with its own build, as usual.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 37. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and changing their own databases are all expected. An attacker who already controls the account is out of scope. What counts:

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
- the need for VM testing, including the "still to qualify" items from passes 36 and 37
- documented prerequisites, such as Apache and MariaDB being registered as Windows services
- pass 34 L3 (no axe scan in the UI smoke test), still open and not counted again

---

## MEDIUM

### M1. About ten child processes still have no deadline and ignore Cancel, including two on recovery paths, and Windows loader dialogs are suppressed for only two of them

**Background:** pass 2 M3, pass 20 M2 and pass 30 L8 each moved specific calls onto `platform::output_with_timeout`. That helper has a deadline, honours Cancel and kills the child. Pass 30 recorded the rule: "a stalled WMI repository must not hang the UI". The calls below were not part of those fixes and still use plain `Command::output()`, which waits forever and never looks at the cancel flag.

**Where (production code only; test fixtures excluded):**

| Call | What it runs | When it runs | State at that moment |
| --- | --- | --- | --- |
| [storage_repair.rs:1318-1322](../src/phpmyadmin_update/storage_repair.rs#L1318-L1322) `repair_tools_running` | PowerShell `Get-CimInstance Win32_Process` | From `recover_with` ([:571](../src/phpmyadmin_update/storage_repair.rs#L571)) and `offline_repair` ([:765](../src/phpmyadmin_update/storage_repair.rs#L765)) | **Recovery of a failed storage repair. MariaDB may be stopped.** This is the only CIM call left without a timeout. |
| [mariadb_update/mod.rs:80-85](../src/mariadb_update/mod.rs#L80-L85) `read_folder_banner` | `mysqld --no-defaults --version` | Inside `rollback_journal` ([switch.rs:1036-1045](../src/mariadb_update/switch.rs#L1036-L1045)), which is `uncancellable`, before and after the renames ([:1158](../src/mariadb_update/switch.rs#L1158)) | **MariaDB switch rollback. The database is down.** |
| [test_instance.rs:893-921](../src/php_update/test_instance.rs#L893-L921) `run_httpd` (`config_test`, `vhost_map`) | `httpd -t` / `httpd -S` on the install's own config, which loads `php8apache2_4.dll` and every extension in `php.ini` | Local HTTPS ([local_https/mod.rs:943](../src/local_https/mod.rs#L943)), local sites ([local_sites/mod.rs:1124](../src/local_sites/mod.rs#L1124), [:1144](../src/local_sites/mod.rs#L1144), [:1174](../src/local_sites/mod.rs#L1174)) and extension repair ([extension_repair.rs:319](../src/php_update/extension_repair.rs#L319)) | **The conf files (and, for sites, the hosts file) are already rewritten. The transaction is still open.** Apache is still running the old config. |
| [extensions.rs:218-233](../src/php_update/extensions.rs#L218-L233) `php_startup_problems` | `php.exe -v` with the folder's own `php.ini`, so every extension loads | `verify_live_php` after a **live** `php.ini` change ([extension_repair.rs:317-328](../src/php_update/extension_repair.rs#L317-L328)) | Production `php.ini` already changed; undo is pending. |
| [extensions.rs:294-301](../src/php_update/extensions.rs#L294-L301) `php_root_version` | `php -n -v` | Extension repair planning | Read-only. |
| [ini.rs:541-544](../src/mariadb_update/ini.rs#L541-L544) `help_run` | New and old `mysqld --help --verbose`, up to 25 passes | MariaDB prepare | Read-only, scratch folder. |
| [local_https/mod.rs:498-519](../src/local_https/mod.rs#L498-L519) `describe_certificate` | `openssl x509` | HTTPS status page | Read-only. |
| [test_db.rs:250-252](../src/test_db.rs#L250-L252) `pid_is_process` | `tasklist` | Test database and Apache smoke cleanup ([apache_smoke.rs:360](../src/apache_smoke.rs#L360)) | Read-only. |
| [cutover.rs:410-411](../src/cutover.rs#L410-L411) | Staged `php -n -v` | Cutover gates | Read-only. Dialogs are suppressed here, but there is no deadline. |

**Loader dialogs:** [platform.rs:22-38](../src/platform.rs#L22-L38) `suppress_windows_error_ui` exists for exactly this reason. The code comment there says child processes may otherwise "show blocking Win32 dialogs for missing DLL entry points". It is used at two sites only: [cutover.rs:410](../src/cutover.rs#L410) and [discover.rs:137](../src/discover.rs#L137). Neither CLI nor GUI sets the error mode at startup, and a child inherits its parent's error mode. So `httpd -t` and `php -v` with the full `php.ini` run with the Windows default, where the loader shows a modal "Entry Point Not Found" box when an extension DLL binds to a symbol its host doesn't export.

Two things make this the realistic trigger rather than a theoretical one:

- the extension repair flow exists to deal with broken or mismatched extensions;
- the `SharedDll` preload work in `test_httpd_conf` exists because PHP extensions bind to Apache's older OpenSSL DLLs.

The box is owned by a hidden, console-less child (`CREATE_NO_WINDOW`), so it often opens behind the app window. The per-call toggle is also racy: the error mode is process-wide, and jobs run on worker threads.

**What goes wrong:**

- The operator starts a change (HTTPS trust, add a site, enable an extension, or recover a storage repair). One of these children doesn't return, because of a loader dialog, a stalled WMI repository or an antivirus hold on a new exe. The progress line stops ("Checking Apache's configuration"), and **Cancel does nothing**.
- For the HTTPS and sites flows, the conf and hosts files have already been rewritten, and the transaction only completes or rolls back after `config_test` returns. If the operator then ends the app from Task Manager, which is a natural response to a job that ignores Cancel, they rely on the crash-recovery journal. That path is designed and tested, but it shouldn't be needed for a hung syntax check.
- For **storage-repair recovery**, MariaDB may already be stopped: every local site stays down until the WMI query returns or the operator kills the app.
- For the **MariaDB switch rollback**, the database is down, the step is deliberately uncancellable, and a hung `mysqld --version` holds it there. (On a healthy machine this returns in milliseconds. The risk is antivirus scanning a freshly renamed exe, or a dialog.)

**Why MEDIUM:** no data is lost, and every case has a workaround: dismiss the dialog, end the stuck child in Task Manager, or restart and use the recovery screen. But two of the paths are recovery paths with a service down, and the hang removes the app's own way out (Cancel). Pass 20 ranked the same class MEDIUM when it only affected checks; these include live-change and rollback paths. The fact that it keeps coming back also argues for a structural fix rather than another list.

**Validation status:** confirmed by reading the source of every call site and caller listed. A hung child or a loader dialog was not reproduced in this pass. No claim is made that a standard XAMPP or windows.php.net build triggers one.

**Fix:**

1. Route every production call above through `platform::output_with_timeout`, using `PROBE_TIMEOUT` (or 60 s for PowerShell/CIM, as pass 2 chose). On timeout or Cancel, use the refusal wording each site already has ("nothing was changed", or, inside a transaction, the existing roll-back path). Inside `uncancellable` sections the helper already ignores Cancel but keeps the deadline, which is the right behaviour for the rollback's version read. A timed-out version read there should take the existing "version doesn't match" refusal, not hang.
2. Set the error mode **once at process start** in both `src/main.rs` and `src-tauri/src/main.rs`: `SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX)`. Every child then inherits it. Keep `suppress_windows_error_ui` as a no-op wrapper, or remove it. That also removes the race.
3. Stop the class from returning: add a `clippy.toml` with `disallowed-methods = [{ path = "std::process::Command::output", reason = "use platform::output_with_timeout" }]`, and `#[allow(clippy::disallowed_methods)]` on the test fixtures that use it (`mklink`, `icacls`, `mysql_install_db`). `check.ps1` already runs clippy with `-D warnings`, so the release build would refuse a new untimed call.
4. Tests: a unit test that `repair_tools_running` and `run_httpd` return the timeout refusal with a stub command that sleeps (the pass 20 acceptance check describes the same harness).

---

## LOW

### L1. A damaged support-table override is silently ignored, then silently replaced by the next MariaDB release refresh

**Where:**
- [php_update/support.rs:75-87](../src/php_update/support.rs#L75-L87) and [mariadb_update/support.rs:72-84](../src/mariadb_update/support.rs#L72-L84), `load_support`: `read_to_string(...).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()`.
- [mariadb_update/release.rs:282-295](../src/mariadb_update/release.rs#L282-L295), `save_support_override`: same read, then `atomic_write` of the merged list. Its doc comment promises "other entries (a user's own corrections for ended lines) are kept".

**What goes wrong:**
- `php-security-minimums.json` and `mariadb-support.json` exist so the operator can correct the built-in tables without a new build. The PHP table is recorded 2026-10-30, and PHP 8.2 reaches end of life on 2026-12-31. A single typo (a trailing comma, a date as `2027-1-5`) makes the whole file parse as nothing. The PHP and MariaDB checks then report from the built-in table, with no sign that the override was dropped.
- On the next online MariaDB release listing, `save_support_override` reads the same damaged file as empty and **overwrites it** with only the refreshed lines. The operator's own corrections are gone. Pins already guard against exactly this: `checked_pinned` in [php_update/release.rs](../src/php_update/release.rs) refuses a damaged `known-php-releases.json` "so writing a pin never replaces the operator's others".

**Why LOW:** the check pages show "as of <recorded date>", which hints that the data is old. Nothing is installed or deleted because of it. The worst outcome is a "No known advisory" line that the operator meant to correct.

**Fix:**
- In `load_support`, tell "no file" apart from "file can't be read or parsed". For the second, keep using the built-in table, and return a warning that the check report shows: "`<file>` can't be read (<serde error>); the built-in table recorded <date> was used, and the file was left as it is."
- In `save_support_override`, refuse to write over a file that exists but doesn't parse, as `checked_pinned` does, and say so in the refresh result.
- Test: a malformed override file gives the warning, and a refresh leaves its bytes unchanged.

---

## Areas reviewed and found sound

- **phpMyAdmin configuration storage** ([storage.rs](../src/phpmyadmin_update/storage.rs), [schema.rs](../src/phpmyadmin_update/schema.rs), [storage_create.php](../src/phpmyadmin_update/storage_create.php)), which no earlier pass cites:
  - Credentials reach the probe on stdin only. `MYSQL_PWD` and the app's own variable are removed from the child environment. Neither `Request` nor the plan derives `Debug`.
  - Endpoints must be loopback TCP on the install's port, with no sockets and no TLS downgrade.
  - Both the SELECT probe and the CREATE script check `CURRENT_USER()`, `@@datadir` and `@@port` on the same connection before acting, so another local server never receives a CREATE.
  - Only `CREATE TABLE IF NOT EXISTS` statements taken from the pinned release's `create_tables.sql` run, one per `query()` call (never `multi_query`). Identifiers are backtick-quoted with backticks doubled.
  - The probe's output is size-capped, and any stderr fails it.
- **Support tables** ([php_update/support.rs](../src/php_update/support.rs), [mariadb_update/support.rs](../src/mariadb_update/support.rs)), checked against today, 2026-11-27:
  - PHP 8.2 (XAMPP 8.2.12's line) ends 2026-12-31. The check already warns within 90 days, and pinning an ended line is refused.
  - The full upgrade's pre-flight warns, without blocking, that a new XAMPP may still ship an old PHP or MariaDB, and names the component mode that fixes it.
  - MariaDB 10.6 is correctly no longer offered as a target, and 10.11 is the default.
- **`my.ini` carry-over** ([ini.rs](../src/mariadb_update/ini.rs)):
  - `--help --verbose` always runs on a retargeted copy pointed at an empty scratch data folder, never the live data.
  - Removed or unknown options are commented out with the original kept. Deprecated ones are reported, not changed.
  - Changed defaults (`sql_mode`, character set, collation, `innodb_snapshot_isolation`) are pinned to the old server's values.
  - Includes, version-specific groups, `init-file`, wsrep and any un-isolatable path refuse before a rehearsal starts.
- **HTTPS conf editing** ([apache_conf.rs](../src/local_https/apache_conf.rs)):
  - Every changed line is kept commented above its replacement, so `restore` puts back exactly what was there.
  - Line endings are preserved per line, re-runs change nothing, and only vhosts whose every name the certificate covers are touched.
- **Maintenance-window record** ([maintenance.rs](../src/cutover_wizard/maintenance.rs)):
  - Saved before the first stop, and bound to the session, the folder identity and the hashes of `httpd.exe`, `httpd.conf`, `mysqld.exe` and `my.ini`.
  - Services that were deliberately stopped stay stopped on recovery.
- **Safety copy classification** ([safety_copy.rs](../src/cutover_wizard/safety_copy.rs), pass 37 M1 fix):
  - Only tables with MyISAM or Aria files and no `.ibd`/`.isl`/`.cfg` are offered for restore. Anything that can't be identified goes to `innodb-do-not-restore\`.
  - Minor, not a finding: a view's `.frm`, or a CSV/ARCHIVE table, also lands there and is described as InnoDB. That's the cautious side.
- **UI:** the only `innerHTML` assignment is a static template ([component-pages.ts:15](../ui/src/component-pages.ts#L15)). Backend text is rendered through the DOM, and the CSP has no `unsafe-inline`.
- **Timestamps:** backup, config-package, safety-copy and isolation folder names use UTC, and the safety copy adds a random suffix. DST changes can't misorder "latest".
- **Long paths:** copies go through Rust `std::fs`, which adds the `\\?\` prefix to long absolute paths on Windows, and through robocopy. A deep `node_modules` inside `htdocs` isn't a problem.
- **Release state:**
  - `release-hashes.json` records 2.0.38 at `1cf8376`, `dirty: false` and `msi_payload_matches_exe: true`. HEAD only adds the build record.
  - The flaky smoke step noted in NEXT_SESSION.md (`#ap-auto-rollback`) now waits for the checkbox to be visible ([smoke.mjs:2036](../ui-tests/smoke.mjs#L2036)). NEXT_SESSION.md still calls it "open"; see the housekeeping note below.

## Housekeeping (not findings)

- [NEXT_SESSION.md](../NEXT_SESSION.md) still lists the `testAutoRollbackAndRecovery` flake as open, though `1cf8376` added the wait. Mark it fixed once a few full builds have passed without it.

## Verification

All checks were run on HEAD `e008528`, with `CARGO_TARGET_DIR` set to the repo's `target` and the UI smoke run from `D:\`.

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed.** The library gives 1,114 passed, 0 failed, 17 ignored, matching the 2.0.38 build record. All other test binaries passed. |
| `npm run build` | Passed. |
| `npm run test:ui` | All UI smoke checks passed. |
| `npm audit` | 0 vulnerabilities. |
| `cargo audit` | The same 7 allowed warnings as the 2.0.38 build. No new advisory. |
| `scripts\release-status.ps1` | `release\` is CURRENT (2.0.38 at `1cf8376`; HEAD `e008528` changes no source). |

`cargo fmt --check` and `tests\packaging_regression.ps1` were not re-run. No source or packaging file changed since the 2.0.38 build, which ran both.

The working tree was left as it was found, apart from this report and its line in [docs/README.md](README.md).

---

## Remediation

These fixes were made in the source on 2026-11-27. The version is now **2.0.39** in all eight places, and `THIRD-PARTY-NOTICES.txt` didn't change. Nothing has been committed or built yet.

| Finding | Outcome |
| --- | --- |
| M1 | **Fixed.** Every production child process now goes through `platform::output_with_timeout`. That covers all the sites in the table above, three untimed `.status()` calls (`sc start` in the storage repair and in the full upgrade's restart, and `ipconfig /flushdns`), and two more `.output()` calls the sweep found in [wordpress_rollout.rs](../src/wordpress_rollout.rs) (`php -l` and the test-account `mysql` query). Each site keeps its old wording; a spawn `NotFound` still gives `ToolMissing`, and a hang or Cancel gives a refusal saying the step didn't finish.<br><br>**Error mode:** `platform::set_process_error_mode()` runs first in the CLI's `main` and the desktop app's `run`, so every child inherits it. `suppress_windows_error_ui` is removed.<br><br>**Recurrence guard:** the new `clippy.toml` disallows `Command::output` and `Command::status`. Tests are exempt (`cfg_attr(test, …)` in `lib.rs`, and file-level allows in five integration tests), and so is `build.rs`, which can't use the crate's helper and isn't shipped. A deliberately added untimed call made clippy fail, so `check.ps1` and the release build now refuse one.<br><br>**Tests:** a hung stand-in `httpd` and a hung repair-tool probe each give their refusal in under 5 s. |
| L1 | **Fixed.** `override_problem` in both [php_update/support.rs](../src/php_update/support.rs) and [mariadb_update/support.rs](../src/mariadb_update/support.rs) tells a missing file apart from one that can't be read or parsed. The PHP and MariaDB checks add a Warning finding naming the file, the error and the built-in table's date. `save_support_override` refuses a damaged or unreadable file and writes nothing, as `checked_pinned` does for pins. Tests cover a damaged file (reported, built-in table used, bytes unchanged), a missing file, and a refresh that refuses, then writes once the file is moved aside. |
| Housekeeping | NEXT_SESSION.md's flaky-test note now says the wait was added in `1cf8376`. |

**Verification after the fixes** (with `CARGO_TARGET_DIR` set to the repo's `target`, run from `D:\`):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings` | Both passed. |
| `cargo test --workspace --offline --no-fail-fast` | Passed: the library gives 1,119 passed, 0 failed, 17 ignored (up from 1,114). All other test binaries passed. |
| `npm run build` and `npm run test:ui` | Both passed. |
| `tests\packaging_regression.ps1` | Passed. |

**Still to do:** commit, run `scripts\build-gui-release.ps1`, and take 2.0.39 into the VM qualification instead of 2.0.38. Worth adding to the VM checklist: enable an extension whose DLL doesn't fit the PHP build, and check that no error box appears and the change refuses cleanly.
