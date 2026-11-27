# Production readiness audit: pass 40

> **STATUS: FIXED IN SOURCE** (2026-11-27). M1 was fixed the same day and the version bumped to 2.0.41. Nothing is committed or built yet. See [Remediation](#remediation).

- **Date:** 2026-11-27
- **Application:** XAMPP Toolbox **2.0.40**, source HEAD `c6943bb` on `audit/pass-30`. It differs from the build commit `3cdae93` only in `NEXT_SESSION.md`. The working tree was clean.
- **Method:**
  - Read [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md), [CLAUDE.md](../CLAUDE.md), [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md) and pass 39 first, so nothing already decided or fixed is reported again.
  - Reviewed the code no audit has seen yet: the pass 39 remediation (`3cdae93`). That covers `safety_io::require_supported_paths` and `require_ascii_work_root` at every entry point they were added to, `platform::fits_ansi_code_page`, the password file's `%TEMP%` check, and the MariaDB rollback's version-read wording.
  - Checked how the new path rules interact with the defaults the app ships: the default work folder, the default rollback folder, `%TEMP%`, and Windows' "Use Unicode UTF-8" setting.
  - Ranked source files by how often passes 1 to 39 cite them, then read the least-cited ones that touch user data: `cutover_wizard/table_sql.rs` and `cutover_wizard/rebuild.rs` (the 1707 table rebuild, new in 2.0.36), and `htdocs_links.rs`.
  - Asked these questions across the codebase:
    - Does every non-test `remove_dir_all` stay inside the work folder or a path the app made itself?
    - After the MariaDB-only update installs a newer line, do later operations still find the client programs they run?
    - Is the restore guide written into each backup correct for the dumps the app makes?
    - Is the Inno wrapper's `AppMutex` the same mutex the app holds?
  - Ran the local gate (see [Verification](#verification)).

Nothing was installed, nothing was built, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 0 |

**Verdict: 2.0.40 is safe to take into VM qualification, but fix M1 before a public release.** No finding can lose data, write to the wrong target, or report a false success.

- **M1** is a regression from the pass 39 fix. The new ASCII rule for the work folder clashes with the app's own default work folder, `%LOCALAPPDATA%\xampp-toolbox-work`. On a Windows account whose profile folder name isn't plain ASCII (`C:\Users\Müller`, `C:\Users\José`, Cyrillic or CJK names), every backup, upgrade and component update refuses on first use until the user picks another folder.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 39. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and changing their own databases are all expected. An attacker who already controls the account is out of scope. What counts:

- data loss
- downtime the app can't recover from, or causes for nothing
- writes to the wrong target
- "success" or "healthy" reports that aren't true
- a recovery path that gets stuck
- a supported workflow that can't be used as shipped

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
- the need for VM testing, including the "still to qualify" items from passes 36 to 39
- documented prerequisites, such as Apache and MariaDB being registered as Windows services
- pass 34 L3 (no axe scan in the UI smoke test), still open and not counted again

---

## MEDIUM

### M1. The default work folder breaks the new ASCII rule for any Windows account whose profile path isn't plain ASCII

**Where:**

- [lib.rs:68-74](../src/lib.rs#L68-L74) `default_work_root` returns `%LOCALAPPDATA%\xampp-toolbox-work`, that is `C:\Users\<profile>\AppData\Local\xampp-toolbox-work`.
- [state.rs:102-111](../src-tauri/src/state.rs#L102-L111): the desktop app's default settings use it.
- [main.rs:64](../src/main.rs#L64): the CLI uses it when `--work-root` isn't given.
- [safety_io.rs:122-156](../src/safety_io.rs#L122-L156): `require_supported_paths` and `require_ascii_work_root`, added in 2.0.40, refuse any work folder whose path isn't plain ASCII (`is_ascii()`).
- That check runs first in backup ([backup.rs:46](../src/backup.rs#L46)), the wizard start, the automatic upgrade's `validate_inputs`, the MariaDB prepare and switch, the PHP prepare and switch, the phpMyAdmin prepare, storage check and switch, storage and tablespace repair, both export-failure resolutions, and the recovery copy.

**What goes wrong:**

- Windows names the profile folder after the account. A local account called `Müller`, `José`, `Øyvind`, `Иван` or `张伟` gets a profile path that isn't ASCII. So does any account whose user name was set in a non-Latin script. These are ordinary accounts in most non-English locales, not an unusual setup.
- For those users, a fresh install of 2.0.40 refuses every live operation with its default settings: "XAMPP Toolbox supports only work folders whose path is plain ASCII for now, and C:\Users\Müller\AppData\Local\xampp-toolbox-work isn't; nothing was changed. Choose a work folder without accented or non-Latin characters."
  - The full upgrade fails its "Folders" pre-flight check.
  - Backup, and therefore every mode that backs up first, refuses.
  - The PHP, MariaDB and phpMyAdmin updates refuse at prepare.
- The XAMPP folder itself (`C:\xampp`, `D:\xampp`) is ASCII for almost everyone, so the app accepts the install and then rejects a folder the user never chose.
- Before 2.0.40 these same users weren't blocked by a work-folder rule. Pass 39 L1 was about a non-ASCII **install** path, and the new work-folder half of the rule was added without checking it against the default.
- The refusal says what to do, but not where. The work folder is a field on the Automatic screen, in Advanced → Paths & settings, and on the Settings screen. Neither the message nor the README's Requirements line ([README.md:21](../README.md#L21)) says that the default sits under the profile folder.

**What doesn't go wrong:**

- Nothing is changed. Every check runs before any lock, child process or write.
- Moving the work folder costs no privacy. Backups and the other data copies get a private DACL wherever they are ([OPERATOR.md](OPERATOR.md#before-you-uninstall-the-app): SYSTEM, Administrators and the user, from 2.0.16 and 2.0.17), as long as the drive is NTFS.
- The password file's `%TEMP%` check is unaffected. It uses the ANSI code page, not ASCII, so `C:\Users\José\AppData\Local\Temp` still passes on a Western code page.

**Why MEDIUM:** it fails closed, and the workaround is easy: type a folder such as `D:\xampp-toolbox-work`. But it hits a predictable group of users, on their first use, with the settings the app ships, and it blocks every mode that changes anything. That fits "a real defect that applies only in some conditions, with a practical workaround" better than "bounded usability". If the owner sees it as first-run friction only, LOW is a defensible call. The fix belongs before a public release either way.

**Validation status:** confirmed by reading `default_work_root`, both callers that use it as the default, and `require_ascii_work_root`. It wasn't reproduced on a non-ASCII account in this pass. The rule's behaviour on a non-ASCII work folder is already covered by `safety_io::tests::unsupported_paths_refuse_with_the_real_reason`.

**Fix:**

1. **Pick an ASCII default when the profile isn't ASCII.** In `default_work_root`, when `%LOCALAPPDATA%\xampp-toolbox-work` isn't ASCII, fall back to an ASCII folder. Options, best first:
   - `%ProgramData%\XAMPP Toolbox\work` (`C:\ProgramData` is ASCII on every Windows install). Create it with the same private DACL as backups (`safety_io::create_private_dir`), because `ProgramData` lets every user read by default.
   - `<drive of the XAMPP folder>:\xampp-toolbox-work`, also created private. This needs the install root, so it would be a suggestion in the UI rather than a library default.
2. Keep an existing saved work folder as it is. Only the unsaved default changes. A user who already has settings or journals under the old folder must not be moved silently (launch gate: one fixed work folder per install).
3. Make the refusal name where to change it: "… Choose another work folder (the Work folder field on this screen, or Settings), for example D:\xampp-toolbox-work."
4. README Requirements: add "The default work folder is under your Windows profile (`%LOCALAPPDATA%`). If your user name has accented or non-Latin characters, choose another work folder."
5. Tests:
   - `default_work_root` with a non-ASCII `LOCALAPPDATA` returns an ASCII path.
   - The refusal text names the field.
   - A saved non-ASCII work folder isn't replaced.
6. VM checklist: sign in with a local account named, say, `Müller`. Install the MSI and run a backup and the full-upgrade pre-flight with default settings. Both should pass with the fallback folder.

**Optional, narrower rule:** only the operations that run a MariaDB or Apache under the work folder (the test instances, the MariaDB rehearsal and the recovery copy) need an ASCII work path. A backup streams `mysqldump`'s output through the app and copies files with `robocopy`, and neither passes the work path to MariaDB. Narrowing the rule would let backup run from any work folder. It isn't needed once fix 1 is in, and it widens what must be qualified, so it isn't recommended for this release.

---

## Checked and not a finding

- **`fits_ansi_code_page` under Windows' "Use Unicode UTF-8 for worldwide language support":** when that setting is on, the ANSI code page is 65001. The `WideCharToMultiByte` documentation says UTF-8 rejects `WC_NO_BEST_FIT_CHARS` and a non-null `lpUsedDefaultChar`. If it did, any non-ASCII `%TEMP%` would be refused. Tested on this machine (Windows 11 26200): the call with code page 65001 and those arguments **succeeds** (returns 5 for `José`). Not a finding. Worth adding to the VM checklist, because older Windows 10 builds may behave as documented.
- **The ASCII rule and the rollback folder:** `require_supported_paths` doesn't check the rollback folder, and doesn't need to. Only `services.rs` process checks look inside it. No MariaDB or Apache ever runs from it. A rollback renames it back to the (ASCII) XAMPP folder before anything starts.
- **Ungated rollback, recover and finalize:** correct as designed. An install that went through a change must always be able to go back.

## Areas reviewed and found sound

- **The pass 39 remediation (`3cdae93`):**
  - `require_supported_paths` runs before every lock, child process and write at each entry point listed in the pass 39 remediation table, and after `separate`, so a wrong-target refusal still comes first where it applies.
  - It checks `my.ini`'s `datadir` too, so a relocated data folder is caught.
  - Both rollback version reads now tell `None` apart from a mismatch. After the renames the rollback doesn't start an unverified server and leaves the journal open, so a second run finishes. `server_state_phrase` no longer says the folder isn't back.
  - `read_folder_banner` now uses `PROBE_TIMEOUT` (60 s).
- **The 1707 table rebuild** ([rebuild.rs](../src/cutover_wizard/rebuild.rs), [table_sql.rs](../src/cutover_wizard/table_sql.rs)):
  - The target server is checked three times: before the read-only scan, before the safety copy, and again just before the first `ALTER`.
  - The database's files are copied into the work folder before any change. Free space is checked after the copy, so a copy on the same drive is counted. Missing sizes fall back to the folder size, or refuse.
  - SQL goes on standard input and names go in as hex literals and doubled backticks, so accented or odd names can't break quoting or the ANSI command line.
  - A table with no answer counts as unchecked, never OK. A client error (2000 to 2999) or an `ERROR` with no line number marks every later table as unanswered.
  - It stops at the first failed `ALTER`, and reports what was rebuilt, what failed, and what wasn't reached.
- **Recursive deletes:** every non-test `remove_dir_all` in `src/` is confined to the work folder, or to a folder the same operation just made:
  - the isolated test data folder is checked to be under work
  - the assembly preview
  - a partly copied carry-forward destination that didn't exist before
  - `component_swap`'s retained folders, behind their own checks
  
  Rust's `remove_dir_all` doesn't follow junctions.
- **htdocs links** ([htdocs_links.rs](../src/htdocs_links.rs)):
  - Only folder links whose target is another real folder in the same `htdocs` are carried. Anything else is refused.
  - Recorded paths must be plain relative paths.
  - The promote rebuilds the links in the **production** `htdocs` after the copy lands ([steps.rs:1666-1675](../src/cutover_wizard/steps.rs#L1666-L1675)), so the junctions point at the final location, not the preview. A link that can't be made leaves the promote marked incomplete, and it rolls back.
- **MariaDB client names after a component update:** every later operation runs `mysql.exe`, `mysqldump.exe` and `mysqladmin.exe` from the live `mysql\bin`. [release.rs:33-41](../src/mariadb_update/release.rs#L33-L41) `REQUIRED_FILES` refuses a build without them (and without `mariadb-upgrade.exe` and `mariadb-check.exe`) before it is staged. `mysqlcheck.exe` is used only against the old server.
- **Restore guide** ([manifest.rs:142-300](../src/manifest.rs#L142-L300)):
  - It matches the dumps: `--databases` (so each file creates and selects its database), drop-and-recreate per table, `--hex-blob` with the matching `max_allowed_packet` step, and the `mysql` system database kept apart with a same-series warning.
  - Tables made after the backup are correctly described as left in place.
- **Inno wrapper:** `AppMutex=XAMPPToolbox.OperationRunning` matches `keep_awake::OPERATION_MUTEX`, and a unit test enforces that. MSI exit codes 1602, 1618 and 1638, and the reboot codes, are mapped to plain messages.
- **Tauri shell:** the CSP has no `unsafe-inline`, `withGlobalTauri` is off, and capabilities are the `core`, `dialog` and `opener` defaults only.

## Verification

All checks were run on HEAD `c6943bb`, with `CARGO_TARGET_DIR` set to the repo's `target`, from `D:\`. Logs are in `.local-work/audit-pass40/`.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed.** The library gives 1,125 passed, 0 failed, 17 ignored, matching the 2.0.40 build record. All other test binaries passed. |
| `cargo audit` | The same 7 allowed warnings as the 2.0.40 build: `chrono`, `proc-macro-error`, `zbus_names`, `zvariant` and `zvariant_derive` unmaintained, and `glib` and `rustix` unsound. All are transitive and none is a vulnerability. No new advisory. |
| `npm audit` | 0 vulnerabilities. |

`npm run test:ui` and `tests\packaging_regression.ps1` were not re-run. No source or packaging file has changed since the 2.0.40 build, which ran both.

The working tree was left as it was found, apart from this report and its line in [docs/README.md](README.md).

---

## Remediation

These fixes were made in the source on 2026-11-27. The version is now **2.0.41** in all eight places. `THIRD-PARTY-NOTICES.txt` was regenerated and didn't change. Nothing has been committed or built yet.

| Finding | Outcome |
| --- | --- |
| M1 | **Fixed.**<br><br>**The default:** `default_work_root` ([lib.rs](../src/lib.rs)) still returns `%LOCALAPPDATA%\xampp-toolbox-work` when that path is ASCII. When it isn't, and that folder doesn't exist yet, it returns `%ProgramData%\xampp-toolbox-work\<account SID>`. That path is per user, because ProgramData is machine-wide. The SID is always ASCII. The folder is created private with `safety_io::create_private_dir`, because ProgramData's inherited permissions let every user read and create folders.<br><br>**What isn't moved:** an existing non-ASCII `%LOCALAPPDATA%` work folder is kept, so an open recovery journal stays discoverable (rollback and recover aren't ASCII-gated). With `LOCALAPPDATA` unset, the default is still `C:\xampp-toolbox-work`. A saved work folder (the desktop app's last-work-root pointer, or the CLI's `--work-root`) always wins over the default.<br><br>**The refusal** now says where to change the folder: "… such as D:\xampp-toolbox-work: the Work folder field in the app (Settings, or the Automatic screen), or --work-root in the CLI".<br><br>**Docs:** the README's Requirements line, `OPERATOR.md` (backup privacy and uninstall) and the CLI's `--work-root` help describe the fallback.<br><br>**Code:** `safety_io::current_user_sid` is now public, and `restrict_with_inheritance` reuses it instead of an inline copy.<br><br>**Tests:** five unit tests on `default_work_root_from`: ASCII profile; non-ASCII profile falls back to ProgramData per SID; an existing non-ASCII legacy folder is kept; unset `LOCALAPPDATA`; no SID. The refusal test also asserts the new wording. |

**Verification after the fixes** (with `CARGO_TARGET_DIR` set to the repo's `target`, run from `D:\`):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings` | Both passed. |
| `cargo test --workspace --offline --no-fail-fast` | Passed: the library gives 1,130 passed, 0 failed, 17 ignored (up from 1,125). All other test binaries passed. |
| `npm run build` and `npm run test:ui` | Both passed. |
| `tests\packaging_regression.ps1` | Passed. |

**Still to do:** commit, run `scripts\build-gui-release.ps1`, and take 2.0.41 into VM qualification instead of 2.0.40. Add to the VM checklist: sign in with a local account named, say, `Müller`. Install the MSI, check that the app picks `%ProgramData%\xampp-toolbox-work\<SID>`, and check that its permissions list only SYSTEM, Administrators and that account (`icacls`). Then run a backup and the full-upgrade pre-flight with the default settings.
