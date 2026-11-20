# Production readiness audit, pass 7: XAMPP Toolbox 2.0.6

Date: 2026-11-20. Source: HEAD `6bf9590` (clean working tree). The release files were built from `c647d53`. Since then only `NEXT_SESSION.md` and `release-hashes.json` have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that isn't true, exposure of local services to the network, and the integrity of what the app downloads and runs with administrator rights.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, or a safeguard weaker than it claims. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found.** Two MEDIUM findings: one is a quiet loss of a folder you chose to keep, and the other is the remaining half of last pass's panic-guard fix. Three LOW findings cover confirmation wording and documentation. The code, tests and release files are in good order.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 2 | M1, M2 |
| LOW | 3 | L1 to L3 |

## Scope

**Left out on purpose.** Testing on a disposable VM (install, upgrade, a real switch, rollback, antivirus scans including the Inno exe, clicking through the built app) is your job, and it isn't raised here. Items in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md) (AR-1 first-pin trust, AR-2 update check tied to one repo, AR-3 manual-only CI) and the decision not to sign releases aren't raised either. The `chrono` replacement is already planned in [CHRONO_REPLACEMENT_PLAN.md](../CHRONO_REPLACEMENT_PLAN.md).

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad, so neither the repo's `target\` nor `D:\xampp` was touched.

- `cargo test --workspace`: 1,017 passed, 0 failed, 18 ignored (the real-stack tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm audit --audit-level=moderate`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, 7 warnings (the same set as pass 6; the only one that reaches a Windows build is `chrono`, which is already planned).
- I recomputed the SHA-256 of all five files in `release\`. All four manifest entries match `release-hashes.json`, and `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.6.exe`. The manifest records `dirty: false` at `c647d53`.

**Checked by reading.** Pass 6 listed these areas as not read closely, so I focused on them:

- The full upgrade driver (`autopilot/cutover.rs`: `drive`, `fail`, `roll_back`, `recover_with`, `finalize_with`) and its crash handling in `autopilot/run.rs`.
- The wizard's promote (`run_promote_tree`, `promote_after_rename`) and Rollback production (`run_rollback_with`, `restore_rollback_files`).
- `verify.rs` (backup verification), the differences report and drift checks in `config_diff.rs`, and the header and safety rules of `carry_forward.rs`.
- How the database password reaches `mysql` and `mysqldump`, the mysqldump flags, and the dump-completeness check.
- The Tauri command layer's job runner, the deletes in non-test code, the elevated relaunch, the capabilities and the CSP.
- The phpMyAdmin switch and finalize, the tablespace repair and storage repair point-of-no-return sections, and the Local domains vhost generator with its UI default.

**Not read closely.** Most of `local_https/mod.rs`, `carry_forward.rs` beyond its rules, the PHP and MariaDB `prepare.rs`, `isolate.rs`, `wordpress_rollout.rs`, and most of `ui/src/*.ts`. A clean result in those areas doesn't mean they're sound.

## MEDIUM

### M1. "Also delete my old install" quietly deletes retained copies from earlier component updates, and no other copy exists

- **Where:**
  - `src/autopilot/cutover.rs`, `finalize_with` (lines 650 to 749): the old install is renamed to `__deleting…` and removed with `remove_dir_all`.
  - `src/config_diff.rs`, `OWN_PREFIXES` (line 357): left out of the differences report.
  - `src/jobs.rs`, `xampp_copy_exclusions` (lines 639 to 663): left out of the backup.
  - `ui/src/autopilot.ts`, `finalize` (lines 1573 to 1595): the confirmation text.
- **What:** When you finalize a PHP, MariaDB or phpMyAdmin update without deleting the old folder, the folder stays at the top of the XAMPP install as `php-previous-*`, `mysql-previous-*` or `phpMyAdmin-previous-*`. A rolled-back switch can leave `*-failed-*` the same way. A later full upgrade then handles these folders as follows:
  1. The backup skips them (`xampp_copy_exclusions`).
  2. The differences report skips them (`OWN_PREFIXES`), so they never appear as a "Carry or Leave" candidate.
  3. The promotion preview doesn't contain them.
  4. The production rename moves them into the rollback folder with everything else.
  5. "Also delete my old install" then removes the rollback folder. That folder is now the only place they exist.

  No check in the full upgrade looks for them. I searched `src/autopilot` and `src/cutover_wizard` for `previous_dirs` and the prefixes and found nothing. `component_swap::ensure_no_component_update_open` checks only for open journals. The confirmation says "Delete your old install at …" and doesn't mention them.
- **Why it matters:** `mysql-previous-*` holds the old MariaDB together with its data folder as it was at that switch. You kept it on purpose, and it's in no backup. Deleting it is permanent, and nothing tells you it's part of the delete. Severity is bounded: the delete needs the typed folder path plus a confirmation, you had already finalized that component (so the folder was no longer a working rollback), and the current databases are in the SQL exports the full upgrade requires. That's why this is MEDIUM, not HIGH.
- **Fix (pick one):**
  - Simplest: add a pre-flight check to the full upgrade that lists any `*-previous-*` or `*-failed-*` folder in the production root. It should say they'll end up only in the rollback folder and won't be in the backup. Then either block the upgrade until you delete or move them (the component finalize screens already do this), or require an explicit acknowledgement.
  - Also: in `finalize_with`, when `delete_old_install` is set, list any such folders inside the rollback root in the confirmation (pass them back from a status call so the UI can name them).
  - Add one line to `OPERATOR.md` under "Before you uninstall" or the full-upgrade section.
  - Test: build a fixture production root with a `mysql-previous-x` folder, run preflight, and expect the check (or the refusal).

### M2. The full upgrade's post-swap work, its rollback, and the wizard promote aren't panic-guarded

- **Where:**
  - `src/autopilot/cutover.rs` line 255 (`drive`, every step after the point of no return), line 450 (`roll_back`) and line 466.
  - `src/cutover_wizard/steps.rs` line 280 (Rollback production) and line 1423 (`promote_after_rename`).
  - The shared helper is `jobs::uncancellable_guarded`, which 2.0.6 added for the MariaDB and PHP switches only.
- **What:** This is the same gap pass 6 M1 fixed for the two component switches, on the path where the most is at stake. `promote_after_rename` renames the whole production folder away and copies the new tree and the data snapshot in. After that, `drive` validates, starts and checks the new install. Any `Err` from those steps goes to `fail()`, which (with automatic rollback on, the default: `ui/index.html` `ap-auto-rollback` is `checked`) puts the old install back. A panic skips `fail()`:
  1. The worker unwinds.
  2. The job runner turns it into "task panicked" (`src-tauri/src/commands.rs:138`) and releases the job slot.
  3. Apache and MariaDB stay stopped, with production half-swapped.

  The promote is the clearest case. `drive` doesn't wrap the PromoteTree step itself (the point of no return is still false when that step starts), so a panic inside `promote_after_rename` unwinds straight through `drive`.
- **What still protects you:** the run file was saved as `Running` before the step. `autopilot/run.rs` (lines 470 to 491) turns `Running` into `Interrupted` the next time the run is loaded, and `recover_with` then offers Rollback. The promote marker file also survives. So the stack is recoverable, just not automatically. As in pass 6, I found no panic that can actually be triggered here. This is a gap in a safeguard, not a reproduced failure.
- **Why it matters:** For the operation with the largest blast radius (the whole XAMPP tree and both services), the code promises "the switch runs to the end or rolls back", and a panic breaks that promise. Your `NEXT_SESSION.md` leaves this for "if a panic ever shows up". The cost of waiting is that the first such panic happens to a user, mid-upgrade.
- **Fix:**
  - Swap `uncancellable` for `uncancellable_guarded` at `cutover.rs:255` and `steps.rs:1423`. Both closures already return `Result`, so a caught panic becomes an ordinary `Err`. At line 1423, `drive` then updates `point_of_no_return_passed` from the disk (line 260), and `fail()` rolls back.
  - Do the same at `cutover.rs:450` and `steps.rs:280`, so a panic during rollback leaves `NeedsRollback` with a message instead of a bare "task panicked".
  - Test: give the `drive` tests' fake `CutoverExecutor` a step that panics after the point of no return, and expect a `RolledBack` or `NeedsRollback` outcome instead of a panic.
  - The other unguarded sections (phpMyAdmin switch and finalize, tablespace repair, storage repair) don't stop both services, and each keeps a journal that its own recover screen reads, so they can wait.

## LOW

### L1. The finalize delete confirmation doesn't recall what you chose to "Leave"

- **Where:** `ui/src/carry.ts:47` ("Anything you leave stays in the rollback folder") and `ui/src/autopilot.ts` lines 1581 to 1585 (the delete confirmation).
- **What:** Items you mark "Leave" in the carry review (a top-level folder such as `mailoutput` or `sendmail`, a certificate folder, an extension DLL) stay only in the rollback folder. The finalize delete removes that folder without naming them, and by then the review may be days old.
- **Why only LOW:** Unlike M1, these items are in the backup, which copies the whole tree except `mysql\data`, `tmp` and the tool's own folders. They can be recovered. The cost is a manual restore from the backup folder.
- **Fix:** When "Also delete my old install" is ticked, list the count and the first few "Leave" decisions from `carry-decisions.json` in the confirmation. This can share the status call that M1's fix adds.

### L2. Unreadable entries are skipped silently when listing `apache\conf`, `php\ext` and `apache\modules`

- **Where:** `src/config_diff.rs`, `relative_files` (lines 817 to 829: `filter_map(|e| e.ok())`), used for the Apache config comparison (line 229) and for `extensions_only_in` (line 741).
- **What:** A file or subfolder there that can't be read (because of its permissions, or because it's held open) drops out of the differences report. It is never offered for Carry and ends up only in the rollback folder. Elsewhere this code fails closed on read errors (`production_fingerprint`, `load_decisions`), so this is the odd one out.
- **Why only LOW:** The item is still in the rollback folder and in the backup, and an elevated process rarely meets an unreadable file in these folders.
- **Fix:** Collect walk errors and list them in the report as "couldn't be read; check by hand", or refuse the preview with the path.

### L3. Documentation pointers lag one pass behind, and two documents are both called "pass 6"

- **Where:**
  - `docs/PRODUCTION-LAUNCH-GATE.md` line 27: "Status 2026-11-20: the latest readiness audit is … pass5".
  - `README.md` line 15: "[sixth-audit backlog](../PASS6-FINDINGS-2026-11-05.md)", which is not the same document as `PRODUCTION-READINESS-AUDIT-2026-11-20-pass6.md`.
  - `src/local_sites/conf.rs` lines 74 to 75: the doc comment on `sites_conf` has a garbled sentence ("Every site is served to this open to the network unless…").
- **Fix:**
  - Point the launch gate's status line at this pass (or say "the latest pass listed in docs/README.md", so it stops going stale).
  - In the README, call the 2026-11-05 ledger "the 2026-11-05 audit backlog".
  - Fix the comment.
  - Add this report to `docs/README.md` and move pass 5 to `archive/`.

## Checked and found sound

- **Promote gates.** Before production is renamed, the promote requires all of the following: the stop step completed in this session, a rollback path that doesn't exist yet, a reviewed and current preview, no failed or stale cold snapshot, a fully verified latest backup, MariaDB confirmed stopped, enough free space (an unreadable free-space figure also refuses), and a durable "promote incomplete" marker. A failed rename deletes the marker and says production was not changed.
- **Rollback production.** It writes a journal before anything moves and keys on directory identity, not path. It refuses to restore files until both services are confirmed stopped, moves the promoted tree to a random sibling on the same volume instead of deleting it, and resumes after a crash at either rename. Once the upgrade has been accepted, rollback is refused, and the message explains why.
- **Finalize delete (full upgrade).** It needs the typed production path. It refuses when the rollback folder matches production, is nested in it, overlaps the work folder, or doesn't look like XAMPP. It renames the folder to a `__deleting` name before deleting, so a partial delete never leaves a half XAMPP at the rollback path.
- **Crash handling.** A run file left at `Running` loads as `Interrupted`, and an interrupted rollback loads as `Interrupted` too. Recovery decides from the disk, not from the run file.
- **Backup verification.** Each dump is checked for safe paths, size and SHA-256 against the manifest. A whole-server backup with no exports, an unreadable robocopy summary, or any failed file all refuse. Quick checks never override a mismatch.
- **Dumps.** `--single-transaction --routines --triggers --events --hex-blob`, with a check for the `-- Dump completed` trailer.
- **Database password.** It's passed through a private temp `--defaults-extra-file`, removed when the dump finishes, and swept after a crash (by the PID in the file name). `MYSQL_PWD` is removed from child environments. The CLI has no `--password` flag. Redacted command lines go into errors. The elevated relaunch never puts the password on a command line and passes only allow-listed environment variables.
- **Deletes.** None of the Tauri command modules deletes anything outside tests. Snapshot pruning stays inside `work\production-snapshots` and deletes nothing when its record can't be read. phpMyAdmin finalize refuses to delete a retained copy whose `tmp` holds anything other than its Twig cache.
- **Webview.** `withGlobalTauri: false`; capabilities are `core`, `dialog` and `opener` defaults only. The CSP has no `unsafe-inline` or `unsafe-eval`, and includes `base-uri 'none'` and `form-action 'none'`.
- **Local domains.** The UI default matches the code: a site inside `htdocs` starts open to the network, as in stock XAMPP, and a site outside it starts on this computer only. Saved sites keep their access. Paths containing `"` are refused.
- **Defaults that favour recovery.** Automatic rollback is on by default for the full upgrade, and the MariaDB and PHP switches are panic-guarded since 2.0.6.

## Suggested order of work

1. **Before publishing:** M1 (a pre-flight check plus a test is a small change), then M2 (four call-site swaps and one test).
2. **When convenient:** L1 (it can share M1's status call), L3, then L2.

M1 and M2 change code, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the build you take to your VM run, as `CLAUDE.md` requires.

## Remediation status (after the audit)

All five findings are fixed. Nothing is committed and the version isn't bumped. The files in `release\` are still the 2.0.6 build without these fixes.

Verification, in a scratch `CARGO_TARGET_DIR`:

- `cargo test --workspace`: 1,023 passed, 0 failed, 18 ignored (7 new tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm run build` (TypeScript and Vite): clean.
- `npm run test:ui`, run from `D:\`: all checks passed, including 3 new ones.

The built app and a real stack haven't been run.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed | New `component_swap::retained_component_dirs` lists `php-`, `mysql-` and `phpMyAdmin-` `previous-*` and `failed-*` folders. A missing install folder counts as having none, and an unreadable one is an error. It is enforced in three places: a blocking pre-flight check (`retained_component_copies`), the wizard's pre-stop checks (so production isn't stopped for nothing), and the promote itself before the rename. The promote covers Advanced mode too. `finalize_with` also refuses to delete an old install that still holds such a copy, which covers upgrades made before this fix, and names the copies. `OPERATOR.md` has a new section, "Copies kept by earlier component updates". Tests: a pre-flight test, a promote refusal test (nothing moves), and a finalize refusal-then-success test. |
| M2 | Fixed | `cutover.rs`: post-swap steps and the rollback run under `uncancellable_guarded`, and so does the after-rollback site check. The PromoteTree step in a live run is wrapped in the new `jobs::catch_panic`, so a panic before or after its rename reaches `fail()`. `steps.rs`: `promote_after_rename` and Rollback production use `uncancellable_guarded`, so the Advanced-mode wizard records the failure too. Tests use a fake executor that panics: inside the promote after the rename (rolled back), after the swap (rolled back), and during the rollback (`NeedsRollback` with a failed rollback record, no bare panic). The phpMyAdmin, tablespace and storage-repair sections are still unguarded, for the reason given in M2. |
| L1 | Fixed | `carry_forward::left_items` and `autopilot::finalize_notice` feed a new read-only command, `autopilot_finalize_notice`. Before deleting the old install, the UI fetches it. It refuses (with the names) while a kept copy is there, and otherwise lists up to five "Leave" items in the confirmation. If the decisions file can't be read, the confirmation says so instead of passing over it. There's a smoke test for each. |
| L2 | Fixed | `config_diff::relative_files` now reports each entry it couldn't read. Those entries go into the report's existing "couldn't be compared" list (`files_not_compared`), for both the `apache\conf` comparison and the `php\ext` / `apache\modules` check. A missing folder still has no files. |
| L3 | Fixed | The launch gate's status line points at the newest pass in `docs/README.md` and records that the Inno decision was made. The README calls the 2026-11-05 ledger "2026-11-05 audit backlog" and says it's a separate series. The comment in `local_sites/conf.rs` is fixed. `docs/README.md` points at pass 7, and pass 5 moved to `archive/` with `git mv`, with its relative links fixed. |

## Review of the areas pass 7 hadn't read closely

These areas are the ones listed under "Not read closely" above. **No new findings.** What I checked, and what I found sound:

- **Local HTTPS (`local_https/mod.rs`, `store.rs`).**
  - Apply: the certificate files and config edits run inside a `local_config` transaction. Apache's config is checked before the restart. Any error (including the served-certificate check) rolls the configs and certificate back, and a crash leaves a recovery record that the next run finishes first.
  - Remove: before anything changes, it checks every `.conf` under `apache\conf` for references to the certificate folder that it didn't mark. It moves the folder aside (not deleted) and deletes it only after Apache restarts cleanly without it. Store removal matches the exact certificate bytes, and only after `check_tool_authority` confirms the certificate is this tool's. The server key is written private. The private key of the certificate authority is never written to disk.
- **Carry-forward (`carry_forward.rs`).** Carried content is copied into the preview only, never into production. Links are refused. An existing file is overwritten only when you chose "use my copy", and `.key` files keep private permissions. A damaged decisions file is an error, not "no decisions".
- **PHP prepare (`php_update/prepare.rs`, `release.rs`).**
  - It only reads production. The archive name is checked, the pin must be a real SHA-256, and downloads go only to windows.php.net's own URLs. The hash is checked before extraction, and extraction goes through a `.partial` folder.
  - The test web server needs port 8080 free, and the port must be owned by the test Apache process. If the PHP version the test server reports isn't the target release, that blocks. The prepared files and the source `php.ini`, `httpd-xampp.conf` and extras are hashed, so the switch refuses anything that changed since.
- **MariaDB prepare (`mariadb_update/prepare.rs`).** The data copy is made by the running server's own `mariabackup`, which gets the password through a temporary defaults file. The rehearsal servers' `my.ini` is rewritten with a loopback `bind-address`. The test database and the recovery copy also bind only to `127.0.0.1` (the recovery copy refuses to start otherwise).
- **Test stack (`isolate.rs`).** Changes apply to the staged tree only. Apache is moved to `127.0.0.1:8080`, and the SSL, vhosts and AJP includes are turned off. Validation refuses a staged `httpd.conf` without that `Listen` line. A non-standard production `Listen` (for example `Listen 8081`) is left as it is, so the test Apache fails to start: a failed test, not a safety problem.
- **WordPress rollout (`wordpress_rollout.rs`).** It works only on the staged test copy's `wp-config.php` and the isolated test database. The test account is dropped again if its grant fails, `wp-config.php` is changed only after the new login works and the edited file passes PHP's syntax check (`php -l`), and the original is kept in the report folder. The promote resyncs `htdocs` from production, so none of this reaches the live sites.
- **UI (`ui/src/*.ts`).**
  - The only `innerHTML` writes a constant template. Links open only for `http:` and `https:` (`safe-open.ts`). No `eval` or `document.write`.
  - Every command that changes or deletes production passes the typed install path, and the backend checks it again (`component_allow_production_writes`, `resolve_production_authorization`, `finalize_authorization`). The UI isn't trusted for this.
  - The one destructive command without a typed path, `recovery_copy_remove`, deletes only the recovery copy inside the work folder (and refuses if it isn't directly there). The rolled-back install it was made from is untouched, and exports are kept.

**Still not reviewed line by line:** most of `ui/src/main.ts`, `mariadb-update.ts` and `php-update.ts` beyond their destructive flows, and `ui/index.html` beyond the finalize and site-access controls. The UI smoke test covers those screens against a mocked backend.

**Observed, not raised:** the downloaded archive and the prepared folders sit in the work folder under `%LOCALAPPDATA%`, which processes running as you without elevation can write to. Hashes are checked before each use, but a file could be swapped between the check and the read. Exploiting that needs malware already running as you, racing a check that lasts milliseconds, to cross UAC, which Microsoft doesn't treat as a security boundary. For one person updating their own machine, that's outside the threat model.
