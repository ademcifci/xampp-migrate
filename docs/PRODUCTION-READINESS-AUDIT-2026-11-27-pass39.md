# Production readiness audit: pass 39

> **STATUS: FIXED IN SOURCE** (2026-11-27). Both LOW findings were fixed the same day and the version was bumped to 2.0.40. Nothing was committed or built. See [Remediation](#remediation).

- **Date:** 2026-11-27
- **Application:** XAMPP Toolbox **2.0.39**, source HEAD `b058ae9` on `audit/pass-30`. It differs from the build commit `ee4940e` only in the build record. `scripts\release-status.ps1` reports `release\` as **CURRENT**. The working tree was clean.
- **Method:**
  - Read [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md), [CLAUDE.md](../CLAUDE.md), [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md) and pass 38 first, so nothing already decided or fixed is reported again.
  - Reviewed the code no audit has seen yet: the pass 38 remediation (`ee4940e`), which moved about fifteen child-process calls onto `platform::output_with_timeout` and changed the process error mode. Checked each new deadline against what the call does, and what each caller does with a timeout.
  - Ranked source files by how often passes 1 to 38 cite them. Read the least-cited ones in full: `ui/src/current-stack.ts`, `src/current_stack.rs`, `phpmyadmin_update/storage_probe.php` (no citations) and `ui/src/php-extensions.ts` (one citation).
  - Asked several questions across the whole codebase, each aimed at what the use case puts at risk:
    - Do the database dumps keep everything a site needs (routines, triggers, events, binary data, character set)?
    - Can the cold snapshot miss writes made after it was taken?
    - Can two operations reach the same install at once from different work folders, or from the CLI and the GUI?
    - Does a failed promote or a rollback ever delete rather than move aside?
    - Does the post-upgrade health check report a PHP fatal error page as healthy?
    - How do paths and server replies outside ASCII behave against MariaDB 10.4's ANSI code page?
  - Ran the local gate (see [Verification](#verification)).

Nothing was installed, nothing was built, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 0 |
| LOW | 2 |

**Verdict: 2.0.39 is fit to take into VM qualification as built.** No finding can lose data, write to the wrong target, or report a false success. Both findings concern what the operator is told when the app correctly refuses.

- **L1:** an install whose path isn't plain ASCII can't be backed up, so no upgrade can start. The app does refuse before changing anything, as the launch gate requires, but it blames "another MariaDB answering on the port" or an unreadable client reply. The restriction itself isn't documented anywhere a user would read.
- **L2:** when the version read inside a MariaDB rollback fails or times out, the message reports an empty version as a mismatch. It also tells the operator to start MariaDB "once its folder is back", although the folder is already back.

### Use case and how severity is ranked

This uses the same scale as passes 30 to 38. The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and changing their own databases are all expected. An attacker who already controls the account is out of scope. What counts:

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
- the need for VM testing, including the "still to qualify" items from passes 36 to 38
- documented prerequisites, such as Apache and MariaDB being registered as Windows services
- pass 34 L3 (no axe scan in the UI smoke test), still open and not counted again

---

## LOW

### L1. An install path that isn't plain ASCII can't be backed up, and the refusal blames another database server

**Background:** [PRODUCTION-LAUNCH-GATE.md:55](PRODUCTION-LAUNCH-GATE.md) allows install and work paths to be restricted to ASCII "until non-ASCII paths are qualified", on one condition: "Refuse unsupported inputs before stopping or rewriting anything." Commit `78821d3` (STO S12) records why: MariaDB 10.4 on Windows reports `@@datadir` in the ANSI code page, so a path such as `D:\Développement\xampp` can't match. MariaDB 10.4 is what XAMPP 8.2.12 ships. Only storage repair carries the restriction out, in [storage_repair.rs:283-296](../src/phpmyadmin_update/storage_repair.rs#L283-L296) `ascii_install_path`. It refuses up front and says why.

**Where:** every other check that the server answering is this install's compares the reported `@@datadir` with the expected path, and none of them knows about the restriction:

| Check | Used by | What the operator sees on a non-ASCII path |
| --- | --- | --- |
| [backup.rs:368-407](../src/backup.rs#L368-L407) `require_server_is_the_installs` | Every backup. That is the first live step of the full upgrade (automatic and wizard), and the MariaDB-only and PHP-only flows that require a backup. | The reply's ANSI bytes fail [`decode_utf8_reply`](../src/mariadb_update/prepare.rs#L756-L764): "couldn't ask the database server on port 3306 which data folder it serves (the MariaDB client's reply isn't valid UTF-8 …)". If a lossy conversion happens instead, the message is "Another MariaDB (a second XAMPP copy started by hand, say) is answering there". |
| [storage.rs:163-172](../src/phpmyadmin_update/storage.rs#L163-L172) with [storage_probe.php:29-37](../src/phpmyadmin_update/storage_probe.php#L29-L37), and [storage_create.php:21](../src/phpmyadmin_update/storage_create.php#L21) | The phpMyAdmin check, and the switch at [switch.rs:329](../src/phpmyadmin_update/switch.rs#L329). Stock XAMPP's `config.inc.php` configures `pmadb`, so the check always connects. | "the database answering on 127.0.0.1:3306 is not this XAMPP's MariaDB … Stop the other database server". |
| [repair.rs:410-440](../src/cutover_wizard/repair.rs#L410-L440) `check_repair_target` | 1707 rebuild and table repair | Mismatch or unverifiable target. |
| [recovery_copy.rs:236-255](../src/recovery_copy.rs#L236-L255) `confirm_copy_server` | Recovery copy, under the **work** folder | "the server … serves <garbled>, not the recovery copy". |

**What goes wrong:**

- An operator whose XAMPP sits under an accented or non-Latin folder name can't run any upgrade mode that backs up first, or the phpMyAdmin update. That holds until they move XAMPP.
- Nothing is changed, and nothing is lost: every one of these checks runs before a stop or a write, so the launch gate's safety condition holds.
- The explanation is wrong, and it points the operator at a problem they don't have. They look for a second MariaDB that doesn't exist, or for a client encoding fault. The real answer is "this path isn't supported yet; move XAMPP", and the app already says that sentence, but only in storage repair.
- The README's [Requirements](../README.md#requirements) don't mention the restriction either, so the operator can't know it in advance.

A narrower, related case: the password option file lives in `%TEMP%` ([production_endpoints.rs:155-172](../src/production_endpoints.rs#L155-L172)) and reaches `mysql.exe` and `mysqldump.exe` as `--defaults-extra-file=<path>` on the command line. If the Windows profile folder holds a character outside the system code page, MariaDB 10.4's ANSI `argv` garbles that path. Every database step that uses a root password would then fail with "could not open required defaults file". Stock XAMPP's empty root password takes the `--no-defaults` path and isn't affected.

**Why LOW:** it fails closed, before any change, as the launch gate allows. The cost is one confused operator and a misleading diagnosis: a bounded diagnostic and documentation defect.

**Validation status:** confirmed by reading every call site above, and the decoding and comparison helpers ([switch.rs:338-346](../src/mariadb_update/switch.rs#L338-L346) `datadir_key` compares lower-cased bytes only). The ANSI behaviour is the repository's own recorded finding (`78821d3`). It was not reproduced in this pass.

**Fix:**

1. Move `ascii_install_path` into `safety_io` (say `require_supported_path`) and call it once wherever the install root and the work root are resolved for a live operation: backup, the full-upgrade preflight and wizard start, the MariaDB, PHP and phpMyAdmin prepare steps, and the recovery copy. Use storage repair's existing wording.
2. In `require_server_is_the_installs`, and in `storage::wrong_server`, mention the path as the likely cause whenever the expected data folder isn't ASCII, rather than "another MariaDB".
3. Add one line to the README's Requirements: "The XAMPP folder and the work folder must have plain-ASCII paths (no accented or non-Latin characters) for now."
4. Tests: a non-ASCII root refuses backup and phpMyAdmin prepare with the path wording before any child process runs.
5. Optional, for the `%TEMP%` case: write the password file under a folder with an ASCII path, such as a private folder under `%ProgramData%` or the work root's private folder when it is ASCII, or refuse with a clear sentence when `%TEMP%` isn't ASCII.

---

### L2. A MariaDB rollback whose version read fails reports an empty version as a mismatch, and says the folder isn't back when it is

**Where:** [mariadb_update/switch.rs:1091-1098](../src/mariadb_update/switch.rs#L1091-L1098) (before the stop) and [:1158-1165](../src/mariadb_update/switch.rs#L1158-L1165) (after the renames), both `version_of(...).unwrap_or_default()`. The error is then wrapped by `with_server_state` ([:1051-1066](../src/mariadb_update/switch.rs#L1051-L1066)). The version comes from `read_banner` ([mariadb_update/mod.rs:79-91](../src/mariadb_update/mod.rs#L79-L91)), which since `ee4940e` has a 30-second deadline (`SHORT_TIMEOUT`) and returns `None` on a timeout, a spawn failure or a non-zero exit.

**What goes wrong:**

- Pass 38 named the likely trigger: antivirus scanning a freshly renamed `mysqld.exe`. Here the rollback has already renamed the previous folder back into `mysql`, and MariaDB is stopped. The version read times out and gives `None`, which becomes `""`. The operator reads:

  > after rolling back, mysqld reports , not 10.4.32; check D:\xampp\mysql by hand. MariaDB is stopped, so sites that use it are down; start it once its folder is back

- Both halves mislead:
  - Nothing reported a different version. The version couldn't be read.
  - The folder **is** back. It is the right one, and the step that's left is the start.
- An operator who believes the message may start rummaging in `mysql\` by hand. The safe action is to press **Recover previous MariaDB** again: the journal stays open, and a second pass re-reads the version, stops (a no-op), skips the renames, and starts the server.
- The same blank appears before the stop ("reports MariaDB , not …; nothing was stopped"). That case is harmless, but just as unclear.

**Why LOW:** pass 38 chose fail-closed on purpose ("A timed-out version read there should take the existing 'version doesn't match' refusal, not hang"), and that remains right: the rollback must not start an unidentified server. The in-app recovery works. Only the wording is wrong, and it is wrong at a moment when the database is down.

**Fix:**

- Tell `None` apart from a real mismatch at both sites: "the version of `<dir>\bin\mysqld.exe` couldn't be read within 30 s (antivirus may still be scanning it)".
- After the renames, say what is true: "The previous MariaDB folder is back in place and MariaDB is stopped. Choose **Recover previous MariaDB** again to check it and start it."
- Consider `PROBE_TIMEOUT` (60 s) for this one read, since the step is uncancellable and a longer wait costs nothing that a refusal wouldn't.
- Test: `rollback_with` with a `version_of` that returns `None` after the renames gives the "couldn't be read" and "choose Recover again" wording, and the journal is not set to `RolledBack`.

---

## Areas reviewed and found sound

- **The pass 38 remediation (`ee4940e`):**
  - The deadlines fit each call. `sc start` and `ipconfig /flushdns` return at once (30 s). Version and syntax probes get 30 to 60 s, and each pass of `mysqld --help --verbose` gets 60 s.
  - Each timeout maps to the site's existing refusal, and a spawn `NotFound` still gives `ToolMissing`.
  - `set_process_error_mode` runs first in both binaries. A child inherits the error mode (no site passes `CREATE_DEFAULT_ERROR_MODE`), and setting it once removes the per-call race.
  - `clippy.toml` bans `Command::output` and `Command::status`, and clippy passed with `-D warnings`.
- **Dump fidelity** ([jobs.rs:889-939](../src/jobs.rs#L889-L939), [mariadb_update/switch.rs:1333-1338](../src/mariadb_update/switch.rs#L1333-L1338)):
  - The flags are `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4 --databases`, with `--comments` forced, because the completeness check needs the closing `-- Dump completed` line.
  - A database name that starts with `-` is refused.
  - Output streams through the bounded writer, and only a complete dump replaces an earlier file.
  - Accounts and grants aren't dumped per schema in the full upgrade, and don't need to be: `mysql\data` itself is carried forward from the cold snapshot.
- **The cold snapshot and the promote** ([cutover_wizard/steps.rs:1485-1581](../src/cutover_wizard/steps.rs#L1485-L1581), [:1998-2080](../src/cutover_wizard/steps.rs#L1998-L2080)):
  - The snapshot needs a live stop in this session and a stopped production MariaDB. Its inventory is checked against the source afterwards, and it is refused as stale if production was stopped again after it was taken.
  - The promote checks free space on the XAMPP drive just before the rename, and refuses if the space can't be read.
  - It writes an incomplete marker before the rename and runs uncancellably after it.
- **Rollback never deletes** ([steps.rs:2478-2567](../src/cutover_wizard/steps.rs#L2478-L2567)):
  - A partly copied production is moved aside to `xampp-displaced-promoted-<random>` on the same drive, checked by directory identity on both sides, and journalled before and after.
  - Finalize keeps the old install by default, and deletes it only when it looks like XAMPP.
- **Concurrency:**
  - `safety_io::operation_lock` is a named `Global\` mutex keyed on the normalized path, with a DACL for SYSTEM, Administrators and the user.
  - It is taken on the **install** root as well as the work root in every live mode, including the PHP switch, extension repair, HTTPS and local sites (which also lock the hosts file), so two work folders can't reach one install at once.
  - Windows mutexes are owned per thread, so two jobs in one process are excluded too.
- **Extension repair from the UI:**
  - [php-extensions.ts](../ui/src/php-extensions.ts) calls the backend directly, but both commands wrap the work in `run_job`, so the change runs as a job ([php_update_commands.rs:314-360](../src-tauri/src/php_update_commands.rs#L314-L360)). It is cancellable at its safe points, logged, and holds shutdown.
  - `guard_live_php` refuses any `new_php_root` other than the install's own `php` folder, so a path supplied by the UI can't redirect the write.
- **Health after the upgrade** ([health.rs:65-110](../src/health.rs#L65-L110)): a 2xx page whose bounded body shows a PHP fatal or parse error counts as a failure. That covers `display_errors` on and off, the CLI log format and Xdebug's HTML. XAMPP's `display_errors = On` therefore can't hide a broken site behind a 200.
- **Credentials:**
  - The password reaches clients through a private, randomly named option file that is removed on drop, never through `MYSQL_PWD` (removed from the child's environment) or the command line.
  - Values are quoted, so `#` and spaces are kept.
  - Files left by a crashed process are swept on the next start, and command lines in errors are redacted.
- **Least-cited files:**
  - `current_stack.rs` reads file versions only, with no process or network access, and doesn't infer the bundle version from a component. `current-stack.ts` discards replies that arrive after an operation starts.
  - `storage_probe.php` caps its input, accepts loopback only, disables `LOCAL INFILE`, checks the server's identity on the same connection before reading, quotes identifiers, and never echoes error text.
- **Packaging:**
  - The Tauri CSP has no `unsafe-inline`, `withGlobalTauri` is off, and capabilities are `core`, `dialog` and `opener` defaults only.
  - The Inno wrapper waits on the operation mutex (`AppMutex`) and maps the MSI's exit codes. Restart Manager and end-session handling for the plain MSI were covered in passes 9 to 35.

## Verification

All checks were run on HEAD `b058ae9`, with `CARGO_TARGET_DIR` set to the repo's `target`. Logs are in `.local-work/audit-pass39/`.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `cargo test --workspace --offline --no-fail-fast` | **Passed.** The library gives 1,119 passed, 0 failed, 17 ignored, matching the 2.0.39 build record. All other test binaries passed. |
| `cargo audit` | The same 7 allowed warnings as the 2.0.39 build (unmaintained or unsound transitive crates, none a vulnerability). No new advisory. |
| `npm audit` | 0 vulnerabilities. |
| `scripts\release-status.ps1` | `release\` is CURRENT (2.0.39 at `ee4940e`; HEAD `b058ae9` changes no source). |

`npm run test:ui` and `tests\packaging_regression.ps1` were not re-run. No source or packaging file has changed since the 2.0.39 build, which ran both.

The working tree was left as it was found, apart from this report and its line in [docs/README.md](README.md).

---

## Remediation

These fixes were made in the source on 2026-11-27. The version is now **2.0.40** in all eight places, and `THIRD-PARTY-NOTICES.txt` didn't change. Nothing has been committed or built yet.

| Finding | Outcome |
| --- | --- |
| L1 | **Fixed.** `safety_io::require_supported_paths(install, work)` refuses a non-ASCII install folder, `my.ini` data folder or work folder, each with its own sentence ("XAMPP Toolbox supports only XAMPP folders whose path is plain ASCII for now, and … isn't; nothing was changed. Move XAMPP to …"). It runs before any lock, child process or change.<br><br>**Where it runs:** backup (`begin_backup_session`), the wizard start, the automatic upgrade's `validate_inputs` (shown as the failing "Folders" pre-flight check), the MariaDB prepare, switch, export-failure resolution and tablespace repair, the full upgrade's export-failure resolution, the PHP prepare and switch, and the phpMyAdmin prepare, storage check and switch. Storage repair uses it in place of its own `ascii_install_path`. The recovery copy checks its work folder (`require_ascii_work_root`).<br><br>**Not added, on purpose:** rollback, recover and finalize paths. An install that already went through a change must always be able to go back.<br><br>**`%TEMP%`:** the password file refuses, naming the folder and the TEMP/TMP fix, when its path doesn't fit the ANSI code page (`platform::fits_ansi_code_page`, `WideCharToMultiByte` with `WC_NO_BEST_FIT_CHARS`). This isn't an ASCII rule, so `é` on a Windows-1252 system still works.<br><br>The README's Requirements now state the restriction. Fix item 2 (path wording inside the server-identity messages) wasn't needed, because the data folder is now checked up front too. |
| L2 | **Fixed.** Both version reads in the MariaDB rollback tell "couldn't be read" apart from a mismatch. Before the stop: "… couldn't be read (it may have timed out while antivirus scans it); nothing was stopped. Wait a minute, then run the rollback again". After the renames: "the previous MariaDB folder is back in …, but the version of its mysqld.exe couldn't be read …, so it wasn't started. Run the rollback again (Restore or Recover previous MariaDB in the app, or `xampp-toolbox mariadb rollback --approve --confirm-root <root>` in the CLI) …".<br><br>`server_state_phrase` no longer adds "start it once its folder is back". The version read now has 60 s (`PROBE_TIMEOUT`).<br><br>**Tests:** an unreadable version before the stop refuses with no stop. After the renames it refuses with no start and the journal not `RolledBack`, and a second run with a readable version finishes and starts MariaDB. |

**Verification after the fixes** (with `CARGO_TARGET_DIR` set to the repo's `target`, run from `D:\`):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --offline -- -D warnings` | Both passed. |
| `cargo test --workspace --offline --no-fail-fast` | Passed: the library gives 1,125 passed, 0 failed, 17 ignored (up from 1,119). All other test binaries passed. |
| `npm run build` and `npm run test:ui` | Both passed. |
| `tests\packaging_regression.ps1` | Passed. |

**Still to do:** commit, run `scripts\build-gui-release.ps1`, and take 2.0.40 into VM qualification instead of 2.0.39. Worth adding to the VM checklist: point the app at a copy of XAMPP under an accented folder name, and check that backup, the full upgrade's pre-flight and the phpMyAdmin update each refuse with the path sentence before stopping anything.
