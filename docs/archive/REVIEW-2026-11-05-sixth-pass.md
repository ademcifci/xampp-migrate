# Production-readiness audit, sixth pass (2026-11-05)

The review ran against `97baaa9`. Findings were then re-checked against `63c24e1`, after the ten fix batches recorded in [PASS6-FIX-PROGRESS-2026-11-05.md](../PASS6-FIX-PROGRESS-2026-11-05.md).

Documentation reconciliation after `e3e4f36`: all ten source reports are now available and have been integrated into the [complete finding ledger and next-session triage](../PASS6-FINDINGS-2026-11-05.md). The implementation remains the code at `63c24e1`; this intake adds no application fixes or new test runs. The ledger is the current count/pickup reference: **141 numbered findings, 30 implemented, 17 partial, 94 open**. The earlier 82-finding count covered only six reports. Report 07 is the existing descriptively named wizard report in the results folder.

The [recommended production launch gate](../PRODUCTION-LAUNCH-GATE.md) separates release blockers from the full audit backlog for a local trusted-admin app: 61 unresolved IDs in eight must-address work packages, 32 limited-support cases that need enforced/qualified contracts, and 18 deferrable residual improvements. The audit's OPEN/PARTIAL status is unchanged. A restricted, correctly enforced supported profile can ship before every compatibility enhancement is implemented; the destructive-operation and VM gates still apply.

Ten reviewers each read one group of write paths in full, following the method in [AUDIT-PROMPT.md](AUDIT-PROMPT.md). Their complete reports are in [results-2026-11-05/](results-2026-11-05/). Each report has the evidence for its findings: file:line references, coverage rows, fallbacks, untested branches, files read and VM checks. Finding IDs below are prefixed by report:

| Prefix | Report |
|---|---|
| PHP | 01, PHP |
| MDB | 02, MariaDB switch, rollback and tablespaces |
| PREP | 03, MariaDB prepare and shared service plumbing |
| PMA | 04, phpMyAdmin |
| STO | 05, storage repair |
| HTTPS | 06, Local HTTPS, domains and hosts |
| WIZ | 07, cutover wizard |
| AP | 08, automatic upgrade |
| BAK | 09, backup, staging and recovery copy |
| ENT | 10, entry points |

No real XAMPP install, database, service, hosts file or Windows trusted-root store was changed. The existing local gate uses its private certificate test store; this documentation reconciliation did not operate on any store.

## Verdict

**Not production ready.** The two critical findings are fixed:

- STO S1: storage recovery overwrote newer data.
- WIZ F1: Promote restored a stale snapshot.

Four reports (04, 06, 08 and 09) were not available during the ten implementation batches. They have now been read and triaged; no new fixes were implemented in this documentation update. AP #4 is already partially covered by shared WIZ F4 resource checks, while its remaining causes and the other new findings stay open. Six open finding groups would leave production down, or report success for something that didn't happen:

- HTTPS #1
- HTTPS #2
- AP #1
- BAK F2
- BAK F3
- PREP F7 / AP #6

Medium findings that fail only after a stop also remain. Some fixes still need the VM to confirm them.

The next implementation is **BAK F3 (recovery-copy client endpoint binding)**, followed by certificate/hosts/exposure safety, automatic-run reconciliation and backup/content preservation as ordered in the ledger. PHP F3/F4 reporting remains open but no longer leads the backlog.

## Gate results

| Command | `97baaa9` (audited) | `63c24e1` (implementation baseline) |
|---|---|---|
| `cargo test --workspace` | 633 passed, 0 failed, 11 ignored | 682 passed, 0 failed, 11 ignored |
| `cargo clippy --workspace --all-targets -- -D warnings` | Clean | Clean |
| `npm run build` | Pass | Pass |
| `npm run test:ui` | 672 ok, "All UI smoke checks passed" | 684 ok, "All UI smoke checks passed" |

The current 682 total workspace tests include 613 xampp-toolbox library tests, 20 desktop-library tests and the remaining CLI/integration tests. The progress document's 613 count is the main library subset, not a conflicting total. Existing stored gate logs support these current counts; no executable tests were rerun for the report reconciliation.

## Status of findings at `63c24e1`

| Status | Meaning |
|---|---|
| FIXED | Implemented in the code at `63c24e1`, with local validation recorded below or in the fix progress log; vendor/service/crash VM qualification is separate. |
| PARTIAL | Part fixed; the progress log names what remains. |
| OPEN (verified) | The reviewer re-read the code at `63c24e1` and the finding still applied. The ledger names additional source spot checks made during intake. |
| OPEN | Sufficient closure has not been established; unless marked otherwise, source re-validation remains necessary. Line numbers are from `97baaa9`. |

The reviewer confirmed these fixes by their tests passing at `63c24e1`:

- `recovery_refuses_newer_database_writes_before_restoring_any_file` (STO S1)
- `rollback_journal_write_failure_cannot_remove_the_live_mysql_folder` (MDB F1)
- `predictable_stop_refusals_are_checked_before_the_maintenance_window` (WIZ F4)
- `table_inventory_uses_sql_names_and_skips_server_schemas` (PREP F1)
- `database_rechecks_keep_the_baselines_ipv6_endpoint_after_reload` (PREP F5)

The other FIXED entries rely on the progress log's evidence. The recorded full workspace run at `63c24e1` passed. These implementation statuses do not certify production readiness.

**Fixed since the audit:**

- STO S1, S4, S5, S6, S7, S8, S9, S13, S14
- WIZ F1, F3, F4, F13, F14
- MDB F1, F2, F6
- PREP F1, F2, F3, F4, F5, F11
- PHP F2, F5, F6, F7, F8, F9
- ENT F4

**Partly fixed:**

- STO S2, S3, S10, S11
- WIZ F2, F10
- MDB F5, F10
- PREP F10, F15
- PHP F1, F11, F12
- ENT F1, F2, F3
- AP #4 (shared Stop resource/backup/volume checks; remaining automatic preflight/layout/qualification work stays open)

## Open findings, most severe first

Severities follow the audit prompt:

- **Critical:** data loss, or an install left unrecoverable.
- **High:** production left down, or a wrong result reported as success.
- **Medium:** blocks a common setup, or fails safe only after a stop.
- **Low:** everything else.

I raised five reviewer ratings to High under those definitions: AP #1, BAK F2, BAK F3, PREP F7 / AP #6, and WIZ F7.

"Why missed" is short here; each report has the full test-gap analysis.

### High

| ID | Where | Scenario → outcome | Why earlier reviews and tests missed it | Smallest fix |
|---|---|---|---|---|
| HTTPS #1 · OPEN (verified) | [local_https/mod.rs:897-912](../../src/local_https/mod.rs#L897-L912); `apache_conf.rs:253-289` | A vhost the user copied without our marker still points at `xampp-toolbox-https\server.crt`. Remove restores only the marked lines, `httpd -t` passes because the files still exist, Apache restarts, then the certificate folder is deleted. Remove reports success. At the next service restart Apache won't start and every site is down. | Earlier passes marked Remove "OK" having read only lines 560-930. No test runs `remove()` end to end, and the fixtures are always fully marked. | Rename the certificate folder aside before `config_test` and rename it back on failure, or refuse when any SSL config or `httpd.conf` still references it. |
| HTTPS #2 · OPEN (verified) | [local_sites/hosts.rs:54](../../src/local_sites/hosts.rs#L54); `:85-94` | An ANSI (CP1252) hosts file of even length with an `é` in it is decoded as UTF-16LE (confirmed with a scratch test) and rewritten with a UTF-16 BOM. Add reports success. Windows resolution of the user's entries is then at risk (VM), and rollback never restores the original bytes. | The 11-01 fix added the UTF-16 guess. `invalid_bytes_are_refused` only tests odd lengths. | Without a BOM, accept UTF-16LE only when most odd-offset bytes are `0x00`. Otherwise refuse ("save as UTF-8"). |
| AP #1 · OPEN (verified) | `autopilot/cutover.rs` `accept_site_regressions_with` (checks only the run state); `component_swap.rs:125-130`; no reference to the autopilot run anywhere in `cutover_wizard/` | The automatic upgrade's own text sends the user to Advanced mode's Rollback production. Afterwards the run still says "Completed / installed and running" while the old version runs. Finalize, recover and new preparation are refused, and the open run blocks every component update and Local HTTPS/domains change, also from other work folders. The only way out is deleting `autopilot-run.json`. "Keep the new version" after such a rollback records Completed for a version that isn't installed. | The `FakeExecutor` never models a rollback done outside the automatic run. 11-02 #3 added the text without tracing what the run file does afterwards. | Reconcile the run with the session (`rolled_back_displaced`) before recover, accept and finalize, and in `open_full_upgrade`. Accept must require `point_of_no_return_passed`. |
| BAK F2 · OPEN (verified) | [discover.rs:411-425](../../src/discover.rs#L411-L425) via `backup.rs:50`; `manifest.rs:106-114` | The standalone backup leaves out `test`, `phpmyadmin` and `mysql` (accounts and grants), and `mysql\data` isn't in the file copy. It still reports "COMPLETE BACKUP VERIFIED". Restoring loses those databases. There is also no documented or tested way to restore a standalone backup. | The "user databases" filter from the discovery report was reused for backup. No test checks what a backup covers. | Back up everything except `information_schema`, `performance_schema` and `sys`, as the MariaDB switch already does (`switch.rs:69-77`). At minimum, label the backup PARTIAL and list what was skipped. |
| BAK F3 · OPEN (verified; trigger plausible) | `recovery_copy.rs:509-535` and its stop/export calls → [switch.rs:219-221](../../src/mariadb_update/switch.rs#L219-L221) → `configure_client(root(work))` → [production_endpoints.rs:115](../../src/production_endpoints.rs#L115) `unwrap_or(3306)` | If the recovery copy's `my.ini` is missing or edited, its client commands go to 127.0.0.1:3306 with the moved-aside install's root password, which usually matches production's. Stop sends `SHUTDOWN` to production MariaDB. Export dumps production's data, presented as the rolled-back data. | The shared client was written for production roots, where 3306 is a sensible default. The recovery-copy tests never run a client. | For recovery-copy clients, pass `--no-defaults` (or the password file) plus `--host=127.0.0.1 --port=<source.port>` taken from `source.json`. |
| PREP F7 / AP #6 · OPEN | `health.rs:98-100`, `:395`, `:255-297` | Any 3xx counts as healthy, and HTTPS is never probed. A site that redirects HTTP to HTTPS, or WordPress answering 302 to `install.php` because its tables are missing, passes the post-upgrade check. The result is Completed with no automatic rollback while the site is broken. | The probe test asserts that redirects aren't followed but never tests what that means for a regression. | Record status and `Location`. A 2xx baseline must stay 2xx; a 3xx must keep its `Location`. Probe the SSL `Listen` port without certificate checks. |
| WIZ F7 · OPEN | `steps.rs:1107-1137`; `config_diff.rs:18-19`, `:111-130` | Content outside htdocs, `mysql\data` and the compared configs is not carried over or reported. Examples: `D:\xampp\projects`, `php\ext\php_xdebug.dll`, extra Apache modules, `sendmail.ini`. The report says nothing will be lost. That content then exists only in the rollback folder, which finalize can delete. | The `config_diff.rs` header claims everything else is reported. The fixtures have no extra content. | List entries that exist only in production (top level, `php\ext`, `apache\modules`) and require them in the review, or block. |

### Medium

Each row gives the ID, where, scenario → outcome, and the smallest fix. Every report explains why its findings were missed.

| ID | Where | Scenario → outcome | Smallest fix |
|---|---|---|---|
| AP #2 · OPEN (verified) | [steps.rs:1788-1804](../../src/cutover_wizard/steps.rs#L1788-L1804) has no weak-baseline check; `:898-913` | When every probe returns 401/403/5xx or Apache is down, each automatic attempt stops production, copies the data, is refused at Promote and restarts. The automatic upgrade can't acknowledge a weak baseline. | Refuse before Stop when the baseline is weak and not acknowledged, or MariaDB was down. Add the acknowledgement to the automatic upgrade. |
| AP #3 · OPEN | `autopilot/cutover.rs:721-735`, `:317-336`; `preflight.rs:208-233` | With Apache disabled or IIS holding port 80, the restart after a failure can never succeed. The run stays Interrupted or NeedsRollback forever and blocks all updates. WIZ F3 now records pre-stop service states for wizard recovery, but the automatic `restart_production` wasn't re-checked. | Restart only the services that were running before. Pre-flight should refuse a disabled service or a port held by another program. |
| AP #5 · OPEN | `steps.rs:455-470`; `cutover.rs:661-691`; `component_swap.rs:116-136` | Production edits made during the test pause (`php.ini`, vhosts, a new local domain, a PHP-only update) are silently replaced by the stale preview, and the report says "nothing will be lost". | Hash the carried-over files at Assembly preview and refuse in `check_ready`, or block those changes while the run is paused. |
| HTTPS #3 · OPEN | `production_backup.rs:70-85`; `local_sites/mod.rs:577-580` | With a read-only hosts file, rollback stops before restoring `httpd.conf`, so an untested sites Include (and the HTTPS certificate) stays live. The intent stays pending and blocks every update. | Restore non-hosts files first, collect errors, skip the write when the text is unchanged, and make a read-only hosts file a Blocker in `check()`. |
| HTTPS #4 · OPEN | `local_config.rs:123-130`, `185-189` | Rollback and recovery require `httpd -t` and a service start to pass, with no baseline. A config that was already broken, a disabled service, Apache started from the Control Panel, or 443 in use makes the change permanently pending. | Test the config and record the service state before `begin`. Clear the intent once files are restored, and report Apache's state separately. |
| HTTPS #5 · OPEN (plausible) | `store.rs:209-216`; `mod.rs:816` | When a standard user elevates with an admin's credentials, "trusted for your account" goes to the admin's store and is reported as trusted. Remove reports a CA as removed when it's still in the user's store. | Record the account SID, and refuse CurrentUser trust and untrust when the SID differs. |
| HTTPS #6 · OPEN | `main.rs:2105-2111`; `mod.rs:286-299` | CLI `https apply` without `--name` renews the certificate without the HTTPS local domains, so those sites get certificate errors. | Include the HTTPS sites' names, or refuse. |
| HTTPS #7 · OPEN | `local_sites/mod.rs:309-316`; `hosts.rs:194-198` | A user's own hosts line for the name is only a warning in Check. Add then refuses after reissuing the certificate and restarting Apache twice. Remove and recovery break the same way. | Use the same rule in `check()` as a Blocker, and run the hosts dry run before `apply`. |
| HTTPS #8 · OPEN | `local_sites/mod.rs:326-345`; `conf.rs:46-51` | "Outside htdocs" accepts the XAMPP root, `apache\conf` or `mysql\data`, served with `Require all granted` on every interface. That exposes private keys, phpMyAdmin passwords and database files to the LAN. | Refuse those folders, and use `Require local` for folders outside htdocs. |
| HTTPS #9 · OPEN (plausible) | `local_sites/mod.rs:600-639` | Add never checks that Windows resolves the name and never flushes the DNS cache, so "added" is reported for a name the browser can't find. | Flush the cache, resolve the name, and warn unless it resolves to loopback. |
| PMA F1 · OPEN (verified) | [phpmyadmin_update_commands.rs:203](../../src-tauri/src/phpmyadmin_update_commands.rs#L203) | Finalize in the app without "delete the retained copy" always fails on the empty typed path. The open phpMyAdmin journal then blocks the PHP and MariaDB updates until the user deletes the only rollback copy. | Check the typed folder only when `delete_old` is set. |
| BAK F1 · OPEN | `backup.rs:137-153`, `239-316`; `jobs.rs:707-721` | The standalone backup has no free-space check. With the work folder on the install drive it can fill the drive under live MariaDB and Apache, and it leaves partial dumps behind. | Estimate the size and refuse when there isn't enough space or free space can't be read. Delete a failed dump. |
| MDB F3 · OPEN | `tablespaces.rs:501` | When the journal write after the files are taken out fails, MariaDB is left stopped and the user sees a raw I/O error. The UI doesn't refresh to show recovery. | Handle it like the remove-failure branch, and call `refreshStatus` in the catch. |
| MDB F4 · OPEN | `tablespaces.rs:490`, `:283`, `:593` | A plain `remove_file`/`copy` with no retry fails on antivirus locks after the stop. | Use the retry helpers. |
| MDB F7 · OPEN | `switch.rs:632-658`; `mariadb-update.ts:588`, `:626` | When a rollback fails after the stop, the message never says MariaDB is stopped. | Append `running_state()` and instructions to start it. |
| MDB F8 · OPEN (plausible) | `tablespaces.rs:604-606`, `:467-471` | The re-import undo ignores its errors, and the repair closes as Complete while MariaDB may be down. | Check the undo, and check the running state before Complete. |
| PREP F6 · OPEN | `mariadb_update_commands.rs:75` | The GUI hard-codes rehearsal port 3307. With production on 3307 or the test DB using it, prepare is impossible, and the message names a CLI-only flag. | Pick a free port automatically. |
| PREP F8 · OPEN | `owned_process.rs:35-43` | Rehearsal servers outlive a crashed app (cleanup runs on Drop only), and can hold production's `mysqld.exe` and port. | Use a kill-on-close job object, sweep every process record, and check from the switch. |
| PREP F9 · OPEN (plausible) | `prepare.rs:671-675` | `mariabackup` runs against live production with no lock-wait limit and can't be cancelled, so production writes can stall for minutes. | Add `--ftwrl-wait-timeout`/`--ftwrl-wait-query-type`, and spawn with cancellation. |
| WIZ F5 · OPEN (plausible) | `steps.rs:1343-1356`; `file_inventory.rs:189-196` | A case-only rename in htdocs after the backup blocks Promote after the stop, with no way to fix it. | Compare case-insensitively. |
| WIZ F6 · OPEN | `config_diff.rs:98`, `:142` | A non-UTF-8 config (for example an ANSI `php.ini`) is silently left out of the differences report. | List it as "couldn't compare" and count it as not carried over. |
| WIZ F8 · OPEN (plausible) | `production_config.rs:64-65` | Drive-relative `\xampp\...` paths in the vendor `php.ini` aren't rewritten. With production at `D:\dev\xampp`, extensions fail after the swap. | Use `dir_reference_forms`, and check `php.ini` in the root check. |
| WIZ F9 · OPEN | `production_config.rs:67-91` | Production's Apache and MariaDB ports aren't carried over (for example 8080 or 3307), so Start fails or the health check regresses after the swap. | Carry `Listen` and the ports over, or block at Review. |
| PHP F1 · PARTIAL | progress log, third batch | A console whose current folder is inside `php`, or another program holding a file handle, still fails the rename only after Apache stops. | Map error 32 to a message that names the cause. VM checks. |
| ENT F2 · PARTIAL | progress log | Different admin credentials give a different `%APPDATA%`. The launch prompt doesn't use the install registry, so the user's open journals aren't shown. | Discover open journals through the install registry at launch. |
| WIZ F2/F10 · PARTIAL | progress log | Control Panel-started services, orphaned rehearsal children, and pending states. | VM qualification. |

### Low

All low findings are still open except where the status list above marks them fixed. Full detail is in each report.

| Report | Open low findings |
|---|---|
| PHP | F3 (switch "verified" text with no baseline), F4 (rollback drops the stop error), F10 (startup-message gate without a baseline), F11 cleanup reporting, F12 ANSI and CRLF |
| MDB | F9 (`innodb_fast_shutdown` left changed), F11 (half-done re-import), F12 (UI messages), F13 (no launch prompt without a saved folder), F14 (writes discarded silently by auto-rollback), F15 (lock order), F16 (non-UTF-8 `my.ini`) |
| PREP | F12 (PowerShell restricted or ConstrainedLanguage), F13 (`DB_HOST` forms), F14 (no timeout or cancel for child tools), F15 remainder |
| PMA | F2 (live change during the copy wedges the journal), F3 (restore error dropped), F4 (live check stricter than validation), F5 (password not checked before the swap), F6 (`?>` inside a comment), F7 (`tmp/` user files), F8 (opcache), F9a-d |
| STO | S12 (non-ASCII datadir), plus the remainders of S2, S3, S10 and S11 |
| HTTPS | #10 to #22 |
| WIZ | F11 (checkpoints after the rename), F12, F15 (rewrite order), F16 (Complete without confirmation, or after a rollback) |
| AP | #7 (corrupt probe file replaced), #8 (other work folder; settings changed first), #9 (finalize authorization only in the command layer), #10 (launch and status messages), #11 (scan outside a job), #12 (resume reads a missing count as 0) |
| BAK | F4 (drive-relative paths in isolate), F5 (absolute `WP_CONTENT_DIR`), F6 (junctions below scan depth), F7 (database-only backup becomes latest), F8 (failed-export fallback), F9 (`file_copy` dropped), F10 (corrupt catalog or pins overwritten), F11 (database names), F12 (live tmp files), F13 (wrong "verified" texts), F14, F15 (unknown-path processes), F16 |
| ENT | F5 (CLI wizard auto-detects production and needs no typed folder), F6, F7, F8 (install registry bypass), F9 (access-denied mutex message), check-then-act gaps, skipped steps reported as done |

### Why earlier reviews missed these (common causes)

- **Code nobody read.** Before this pass, `local_https` lines 1-560, `cert.rs`, `store.rs`, `config.rs`, `assembly.rs`, `autopilot.ts`, `owned_process.rs`, `production_backup.rs` and the first 380 lines of `mariadb_update/prepare.rs` had never been read. HTTPS #1, #2 and #5, PMA F1, AP #1, BAK F2 and BAK F3 are all in code read for the first time in this pass.
- **Fixes for one cause.** The same symptom kept reappearing from other causes:
  - "Unreadable free space counts as enough" or "no space check": PREP F4, BAK F1, AP #4 / WIZ F4.
  - "Any `mysqld` on the machine": WIZ F2.
  - "Unknown path counts as not running": BAK F15.
  - "Corrupt probe file": AP #7.
  - "Silently left out of the backup": BAK F2 and F6.
- **Fixtures too clean.** Clean UTF-8 and fully marked files, writable hosts, tiny htdocs, no hyphenated database names, fakes that always restart, and smoke mocks that accept any argument (PMA F1).
- **No end-to-end tests of orchestration.** No test drives `run_php_switch` past preparation, `run_switch` with a fake controller, `local_https::apply/remove`, `local_sites::add`, or `tablespaces::reimport`.

## Coverage map

Every cell's reference is in the named report's coverage rows. Those rows give file:line for each OK and the reason for each NOT CHECKED. ISSUE cells name findings; "fixed" marks ones closed at `63c24e1`.

| Write path | Report | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|---|
| PHP prepare | 01 | n/a (work folder only) | OK | ISSUE PHP F10 | ISSUE PHP F2 (fixed), F12 | OK | OK | n/a | OK |
| PHP switch | 01 | OK | ISSUE PHP F1 (partial), F11 (partial) | ISSUE PHP F9 (fixed) | ISSUE PHP F1, F2 (fixed) | OK | OK | OK | ISSUE PHP F3 |
| PHP rollback | 01 | ISSUE PHP F5 (fixed) | ISSUE PHP F4 | n/a | ISSUE PHP F1 | OK | OK | OK | ISSUE PHP F4 |
| PHP finalize | 01 | OK | OK | OK | ISSUE PHP F6 (fixed) | OK | OK | n/a | OK |
| PHP test instance | 01 | n/a | NOT CHECKED (test folder only) | n/a | ISSUE PHP F7 (fixed) | ISSUE PHP F7 (fixed) | ISSUE PHP F8 (fixed) | ISSUE PHP F7 (fixed) | OK |
| Component-swap guards | 01 | OK | OK | n/a | OK | OK | OK | n/a | OK |
| MariaDB prepare / rehearsal | 03 | ISSUE PREP F8 | ISSUE PREP F4 (fixed), F6, F9 | ISSUE PREP F1, F2, F3 (fixed) | ISSUE PREP F13, F12 | ISSUE PREP F2 (fixed) | OK | ISSUE PREP F3 (fixed) | ISSUE PREP F6, F14 |
| MariaDB switch | 02 | ISSUE MDB F5 (partial), F9 | OK | OK | ISSUE MDB F6 (fixed), F16 | OK | OK | OK | ISSUE MDB F7, F14 |
| MariaDB rollback | 02 | ISSUE MDB F1 (fixed), F7 | ISSUE MDB F1 (fixed) | n/a | OK | OK | OK | n/a | ISSUE MDB F7, F12 |
| MariaDB finalize | 02 | OK | OK | OK | OK | OK | OK | n/a | OK |
| phpMyAdmin pin / prepare / validate | 04 | OK | ISSUE PMA F9a | OK | ISSUE PMA F4, F6, F7, F8 | OK | n/a (work folder only) | OK | OK |
| phpMyAdmin switch | 04 | ISSUE PMA F2 | OK | ISSUE PMA F4, F5 | ISSUE PMA F4 | ISSUE PMA F3 | OK | OK | ISSUE PMA F3, F9d |
| phpMyAdmin rollback / recover | 04 | ISSUE PMA F2 | OK | n/a | OK | OK | OK | OK | ISSUE PMA F9c |
| phpMyAdmin finalize | 04 | OK | NOT CHECKED (shared set-aside code) | OK | OK | OK | ISSUE PMA F1 | n/a | ISSUE PMA F1 |
| phpMyAdmin test instance | 04 | NOT CHECKED (a partial destination is left; the destination must be new) | OK | n/a | n/a | OK | NOT CHECKED (shortcut that skips approval when a marker file is present) | OK | n/a (CLI only) |
| Storage check | 05 | n/a (read-only) | OK | OK | OK | OK | n/a | n/a | OK |
| Create missing tables | 05 | OK | OK | OK | OK | OK | OK | OK | OK |
| Storage repair, online | 05 | OK | OK | ISSUE STO S4 (fixed) | ISSUE STO S12 | OK | OK | OK | ISSUE STO S9 (fixed) |
| Storage repair, offline | 05 | ISSUE STO S3 (partial), S6 (fixed), S2 (partial) | ISSUE STO S3 | ISSUE STO S4 (fixed) | ISSUE STO S12 | OK | OK | OK | ISSUE STO S7, S13 (fixed) |
| Storage recover | 05 | ISSUE STO S1 (fixed), S2 (partial), S5 (fixed) | ISSUE STO S11 (partial) | ISSUE STO S1 (fixed) | ISSUE STO S12, S10 (partial) | ISSUE STO S1 (fixed) | OK | ISSUE STO S1 (fixed) | ISSUE STO S7 (fixed) |
| Tablespace repair | 02 | ISSUE MDB F3, F8, F11 | ISSUE MDB F4 | OK | NOT CHECKED (partitions are left for manual repair by design) | ISSUE MDB F8, F10 (partial) | OK | ISSUE MDB F2 (fixed) | ISSUE MDB F3, F8 |
| Tablespace recovery | 02 | ISSUE MDB F2 (fixed), F11 | NOT CHECKED (does a copy that fails on a full disk clean up its partial file?) | n/a | OK | ISSUE MDB F10 (partial) | OK | ISSUE MDB F2 (fixed) | ISSUE MDB F12, F13 |
| Local HTTPS apply | 06 | ISSUE HTTPS #4 | ISSUE HTTPS #4 | ISSUE HTTPS #4 | ISSUE HTTPS #5, #16, #19 | ISSUE HTTPS #13 | OK | ISSUE HTTPS #6 | ISSUE HTTPS #12 |
| Local HTTPS trust | 06 | OK | OK | n/a | ISSUE HTTPS #5 | OK | OK | OK | ISSUE HTTPS #12 |
| Local HTTPS remove | 06 | ISSUE HTTPS #1 | ISSUE HTTPS #11 | ISSUE HTTPS #1, #4 | ISSUE HTTPS #1, #5, #11 | ISSUE HTTPS #13 | OK | ISSUE HTTPS #1 | ISSUE HTTPS #1, #5 |
| Local configuration recovery | 06 | ISSUE HTTPS #3, #4 | ISSUE HTTPS #3 | ISSUE HTTPS #4 | ISSUE HTTPS #15, #20 | OK | OK | OK | ISSUE HTTPS #3 |
| Local domains add | 06 | ISSUE HTTPS #3 | ISSUE HTTPS #3 | ISSUE HTTPS #4, #9 | ISSUE HTTPS #7, #8, #10, #16, #22 | ISSUE HTTPS #19 | ISSUE HTTPS #15 | ISSUE HTTPS #2 | ISSUE HTTPS #7, #9 |
| Local domains remove | 06 | ISSUE HTTPS #3 | ISSUE HTTPS #3 | ISSUE HTTPS #4 | ISSUE HTTPS #7 | OK | OK | ISSUE HTTPS #2 | OK |
| Hosts edit | 06 | OK | ISSUE HTTPS #3 | n/a | ISSUE HTTPS #2, #7 | OK | OK | ISSUE HTTPS #2 | ISSUE HTTPS #9 |
| Full-upgrade prepare (automatic) | 08 | OK | OK (staging) | OK | OK | ISSUE AP #12 | ISSUE AP #8 | OK | OK |
| Full-upgrade pre-flight | 08 | n/a | ISSUE AP #4 (partial, via WIZ F4) | OK (warns only; AP #2 covers the effect) | ISSUE AP #3 | OK | ISSUE: checked in the UI only | n/a | OK |
| Cutover (automatic) | 08 | ISSUE AP #3 | ISSUE AP #4 (partial) | ISSUE AP #2, #6 | ISSUE AP #3, #5 | ISSUE AP #7 | OK | ISSUE AP #5 | ISSUE AP #10b |
| Recover (automatic) | 08 | ISSUE AP #1C | ISSUE AP #3 | OK | ISSUE AP #3 | OK | OK | n/a | ISSUE AP #1C |
| Accept site regressions | 08 | OK | n/a | ISSUE AP #1B | n/a | n/a | OK | n/a | ISSUE AP #1B |
| Finalize (automatic) | 08 | OK | OK | n/a | OK | OK | ISSUE AP #9 | n/a | ISSUE AP #1A |
| Wizard: assembly and review | 07 | n/a | OK | OK | ISSUE WIZ F6, F8, F15 | ISSUE WIZ F6 | n/a | ISSUE WIZ F7, F8, F9 | ISSUE WIZ F6 |
| Wizard: baseline | 07 | n/a | n/a | OK | OK | ISSUE WIZ F14 (fixed) | OK | n/a | ISSUE WIZ F13 (fixed) |
| Wizard: stop | 07 | ISSUE WIZ F3 (fixed) | ISSUE WIZ F2 (partial), F4 (fixed) | ISSUE WIZ F2 (partial) | ISSUE WIZ F2, F10 (partial) | OK | OK | n/a | ISSUE WIZ F2, F3 |
| Wizard: snapshot | 07 | OK | ISSUE WIZ F4a (fixed) | ISSUE WIZ F2 | OK | OK | ISSUE WIZ F4b (fixed) | n/a | ISSUE WIZ F3 (fixed) |
| Wizard: promote | 07 | ISSUE WIZ F1 (fixed), F11 | ISSUE WIZ F4c (fixed), F12 | ISSUE WIZ F5 | ISSUE WIZ F5, F7, F8, F9 | OK | OK | ISSUE WIZ F7, F8, F9 | ISSUE WIZ F11 |
| Wizard: validate | 07 | n/a (read-only) | n/a | OK | ISSUE WIZ F8 | OK | OK | n/a | OK |
| Wizard: start | 07 | OK | NOT CHECKED (port held by IIS; see WIZ F9) | n/a | ISSUE WIZ F9 | OK | OK | n/a | ISSUE WIZ F3 |
| Wizard: health check | 07 | n/a | n/a | OK; ISSUE PREP F7 | OK | ISSUE WIZ F14 (fixed) | OK | n/a | OK |
| Wizard: rollback / restart | 07 | OK | ISSUE WIZ F12 | n/a | OK | OK | OK | OK | OK |
| Wizard: complete | 07 | OK | n/a | n/a | n/a | n/a | n/a | n/a | ISSUE WIZ F16 |
| Recovery on launch | 10 | ISSUE ENT F1, F2, F3 (partial) | n/a | n/a | ISSUE ENT F3 | ISSUE ENT F1 (partial) | n/a | n/a | ISSUE ENT F1, F3; MDB F13; AP #10a |
| Recovery copy | 09 | OK | OK (work folder only; unreadable free space counts as enough) | n/a | ISSUE BAK F15 | ISSUE BAK F3 | OK | OK | ISSUE BAK F3 |
| Backup: files and SQL | 09 | ISSUE BAK F1 | ISSUE BAK F1, F12 | OK | ISSUE BAK F2, F6, F11, F12 | ISSUE BAK F9 | OK | n/a | ISSUE BAK F2, F13 |
| Backup pointer, verify | 09 | OK | n/a | OK | ISSUE BAK F7 | ISSUE BAK F8 | OK | n/a | ISSUE BAK F7, F8 |
| Service backup | 09 | n/a (`sc qc` is read-only) | NOT CHECKED (`run_sc` not read) | n/a | NOT CHECKED (translated `sc` output) | OK | OK | n/a | OK |
| Staging (stage, isolate, test DB, smoke, WordPress, config package) | 09 | OK | OK | ISSUE BAK F4 | ISSUE BAK F4, F5, F14, F16 | ISSUE BAK F10 | OK | ISSUE BAK F4 | ISSUE BAK F13 |
| Entry layer: GUI and CLI authorization, locks, registry, settings, elevation | 10 | OK | NOT CHECKED (ProgramData full or ACL-refused; needs a VM) | n/a | ISSUE ENT F2, F5, F6, F8, F9 | ISSUE ENT F3, F8 | ISSUE ENT F5, F8 | n/a | ISSUE ENT F2, F3, F9 |

Report 10 has the full entry-point table (every Tauri command and CLI subcommand mapped to the library call and write path), the CLI-versus-GUI comparison, and the concurrency and launch-recovery analysis.

Rows not re-audited after the fixes: the ten batches changed many of these paths, and only the fixes named above were checked. A seventh pass should re-read the code changed since `97baaa9` (12 commits, mainly `storage_repair.rs`, `steps.rs`, `session.rs`, `mariadb_update/*`, `php_update/*`, `services.rs`, `health.rs`), in particular WIZ F3's new maintenance and stop-recovery state machine and STO's no-damage outcome.

## Files not read in full

Every source file was read in full by at least one reviewer, except these. Each report's "Files" section has the exact line ranges.

- **Test files:**
  - Read by test name only, or in part: `switch_tests.rs` (MariaDB), `inventory_tests.rs`, `release_tests.rs`, `ini_tests.rs`, `prepare_tests.rs`, `artifact_tests.rs`, `web_check_tests.rs`, `login_tests.rs`, `storage_tests.rs` (1-389 by name).
  - Read for failure-branch coverage: `php_update/prepare.rs` tests (1404-1691) and `ui-tests/smoke.mjs` (relevant sections only).
- **Assets and styles:** `ui/src/styles.css` and `ui/src/assets/*` (no logic).
- **Read only for a call trace:** `services.rs` `run_sc` / `extract_image_path` (the service-backup row), the shared set-aside code in `component_swap.rs` for phpMyAdmin finalize (`component_swap.rs` itself was read in full by report 01), and `mariadb_update/shutdown.rs` internals within report 07 (read in full by report 02).
- **Code added after `97baaa9`:** not re-read beyond the spot checks above (see the coverage map).

## Fallbacks judged acceptable

Each report lists its acceptable fallbacks with file:line and reason. These fallbacks are not acceptable:

- `test_instance.rs:114`, `:121`, `:136` (PHP F7, fixed)
- `inventory.rs:331` (PHP F12, partial)
- `local_https/mod.rs:61` (HTTPS #13), `:273` (HTTPS #19)
- `local_sites/mod.rs:573` (HTTPS #19)
- `config_diff.rs:98`, `:142` (WIZ F6)
- `backup.rs:101-103` (BAK F9)
- `production_endpoints.rs:115` used for the recovery copy (BAK F3)
- `ui/src/main.ts:1648` `.catch(() => null)` (ENT F1, partial)
- `autopilot.ts:766`, `:1094`, `:1136` `.catch(() => run)` (AP #10b)
- `tablespaces.rs:604-606` `let _` undo (MDB F8)
- `switch.rs:363` (phpMyAdmin) `Err(_) =>` (PMA F3)

## VM checks to add to the end-to-end plan

These are in addition to items 1 to 17 of the fifth pass. Each report's last section has the full list. The ones that decide release:

1. **HTTPS #1:** an unmarked vhost uses `server.crt`. Run Remove HTTPS, then `sc stop`/`sc start Apache2.4`. Apache must still start, or Remove must refuse.
2. **HTTPS #2:** an ANSI hosts file of even length containing `é`. Add a site, then compare the bytes and check that the existing entries still resolve.
3. **HTTPS #3:** `attrib +r` on hosts, then add a site. Check `httpd.conf` and the pending state.
4. **HTTPS #4:** a config that already fails `httpd -t`; a disabled Apache service; Apache started with `apache_start.bat`; IIS on 443. Run Apply, then recovery.
5. **HTTPS #5:** a standard user elevating with admin credentials, then the trust store and the browser.
6. **AP #1:** after a finished automatic upgrade, use the wizard's Rollback production, then finalize, a PHP update and a new preparation.
7. **AP #2, AP #3:** all probes 401/403, or Apache stopped; Apache disabled, or IIS on port 80. Count the stops, then Recover.
8. **AP #5:** edit `php.ini` or add a domain during the testing pause, then upgrade.
9. **PREP F7 / AP #6:** a site redirecting HTTP to HTTPS, with `mysqli` removed from the new `php.ini`. The site check must fail.
10. **BAK F2:** a backup with real tables in `test`, then a restore drill. A documented restore must work.
11. **BAK F3:** remove the recovery copy's `port` line and run Stop with only a dummy listener on 3306 (never a real server). It must not connect to 3306.
12. **BAK F1:** a nearly full install drive during a standalone backup.
13. **PMA F1:** in the app, finalize phpMyAdmin with "delete" unticked, then start a PHP update.
14. **WIZ F7, F8, F9:** production with `projects\`, `php_xdebug.dll`, `D:\dev\xampp` (drive-relative `php.ini` paths) and Apache on 8080. Check the differences report and the sites after the swap.
15. **Re-qualification of the fixes:** STO S1/S2 recovery on a throwaway datadir; WIZ F1 snapshot drift; WIZ F3 stop recovery at each checkpoint; MDB F1 rollback with an unwritable journal; PREP F3 output isolation with absolute log and binlog paths.
