# Production readiness audit: XAMPP Toolbox 2.0.3

Date: 2026-11-20. Source: HEAD `f3996d4` (clean tree, 2.0.3 plus the Inno Setup wrapper commit).

## Verdict

**Ready for release to the intended audience, with one process gate open.** I found no CRITICAL issues. The two HIGH items concern release qualification and the installer policy. They are not defects in the app code.

The app is for a user with unrestricted access to their own machine who updates part or all of their XAMPP stack. I ranked findings against that use case:

- Hostile local administrators are out of scope.
- In scope: data loss, wrong-target mutation, a stack left broken or unrecoverable, a dishonest "success" message, hangs, LAN exposure of local services, and the integrity of what the app downloads and runs.

Severity meanings:

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or wrong-target mutation in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, or an unlikely trigger. |
| LOW | Hardening or polish. |

## Remediation status (updated 2026-11-20, after the fixes)

All MEDIUM and LOW items were addressed except those marked below. The changes are uncommitted in the working tree. Re-run `scripts\build-gui-release.ps1` to produce a release that contains them. HIGH items H1 and H2 are untouched, because they need a VM run and a decision from you.

Verification after the fixes:

- `cargo test --workspace`: 904 passed, 0 failed, 14 ignored.
- `cargo clippy --workspace --all-targets`: no warnings.
- `npm run build`: passes.
- `npm run test:ui` (from an uppercase `D:\` path): all checks passed.
- Not run: a launch of the real app, or any real-install or VM scenario.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed | `mariadb_update/prepare.rs` `run_with_timeout`. Clients get 120 s. `mariadb-upgrade` and dumps get 30 min. The child is killed at the deadline. |
| M2 | Fixed | `platform::output_with_timeout` (60 s, kills the child, honours cancel) in `services.rs`, `owned_process.rs` and `discover.rs`. The mysql client also gets `--connect-timeout`. |
| M3 | Fixed | `copy_tree` uses `copy_with_retry`. |
| M4 | Partly fixed | A first pin now states that its SHA-256 was computed locally. The CLI has `--expected-sha256`, and the Tauri command accepts the same value. I did not add a GUI input field, and I did not add pinned hashes for new releases, because that needs an independent source. |
| M5 | Fixed | Every managed vhost now gets `Require local` and no `Indexes`, `ExecCGI` or `Includes`. A per-site opt-in lets other devices on the network open a site: `Site.lan`, CLI `--lan`, and a checkbox on the add/edit form. Saved sites without the field load as this-computer-only. |
| M6 | Fixed | Finalize probes `SELECT VERSION()` before deleting the old datadir. If the server answers "Access denied", it counts as running and the version is not checked. |
| M7 | Fixed | New `read_text_file` falls back to Windows-1252 losslessly, and read errors now name the file. The isolate paths and config-pack use it. Other config readers (for example `path_rewrite` callers and `production_config`) still read strictly. |
| L1 | Fixed | `component_swap::restore_set_aside` runs at the start of the MariaDB, PHP and phpMyAdmin rollbacks. It scans for the `xampp-toolbox-deleting-*` sibling instead of adding a journal field. |
| L2 | Fixed | The client password file uses `atomic_write_private`. |
| L3 | Fixed | The `ServerRoot` and `Define SRVROOT` replacements use closures. This also fixed CRLF `httpd.conf` files that the old regexes never matched. |
| L4 | Fixed | `OwnedProcess::stop` propagates identity-query errors. |
| L5 | Fixed | A new empty lock file is treated as live for 5 s. |
| L6 | Fixed | The reuse message and the MariaDB page show the backup's age and the caveat. |
| L7 | Not changed | An attempted fix made atomic writes override a read-only target, which broke the app's deliberate refusal to edit a read-only hosts file (the test `a_read_only_hosts_file_never_stops_the_apache_files_being_restored` caught it). I reverted it. The remaining effect is that a replaced file takes the folder's inherited ACL. This is cosmetic. |
| L8 | Not changed | Replacing `chrono` needs your decision. `cargo audit` shows no vulnerabilities. |
| L9 | Fixed, unconfirmed in the real app | `withGlobalTauri` is false and `style-src` no longer allows `'unsafe-inline'`. Both were checked statically and by the UI smoke test, not by launching the Tauri app. Launch it once to confirm that nothing is blocked. |
| L10 | Fixed | `https_only(true)` on the phpMyAdmin client. |
| L11 | Fixed | Service listing uses a strict under-root check with a path-separator boundary. |
| L12 | Fixed | The root is derived from the service's exe path at any depth. A root folder no longer needs "xampp" in its name. |
| L13 | Fixed | `my.ini` and `php.ini` edits keep the file's line endings, BOM and trailing newline. `[server]` and `[mariadb]` sections are accepted. |
| L14 | Fixed | `read_text_limited` caps metadata responses at 8 MiB. |
| L15 | Not changed | Deleting the catalog file needs your decision. |
| L16 | Not changed | Pruning `release\` deletes old artifacts, which needs your decision. |
| L17 | Partly fixed | "Stop test MariaDB" now confirms the stop. The progress listener is only mitigated with time windows, because the event payload carries no job id. Adding an id needs a change in `src-tauri`. |

Extra bugs found and fixed along the way, all in `isolate.rs`:

- The `Define SRVROOT` and `ServerRoot` regexes never matched CRLF files.
- Those regexes swallowed blank lines before the directive.
- The port 3306 to 3307 regex dropped the final newline when it matched the last line.

## Evidence gathered (original audit, before the fixes)

| Check | Result |
| --- | --- |
| `cargo test --workspace` | **Pass.** 887 unit tests and all integration suites passed, 0 failed. 14 opt-in real-stack tests were ignored. |
| `cargo clippy --workspace --all-targets` | Clean. |
| `npm audit --omit=dev` | 0 vulnerabilities. |
| `cargo audit` | 0 vulnerabilities and 7 warnings (see L8). |
| Release artifact consistency | `release\xampp-toolbox-gui-2.0.3.exe` and `target\release\xampp-toolbox-gui.exe` have the same SHA-256. All four `release-hashes.json` entries match the files on disk. |
| Code review | Three read-only reviews. Update, switch and rollback paths received the deepest review. Security and network surface and the core, UI and Tauri layer were also covered. |

Not done:

- I did not run the app, the Playwright UI smoke tests (`test:ui`), or any real XAMPP or VM scenario.
- Production XAMPP was never touched.
- Several large modules were only skimmed (list below).

## HIGH

### H1. Exact-artifact qualification on a clean Windows VM is not evidenced for 2.0.3

- **Where:** `docs/PRODUCTION-LAUNCH-GATE.md` (release qualification checklist) and the 11-14 recheck documents.
- **What:** The last documents I read list the service-managed VM acceptance gate as open. I found no 2.0.3 qualification record, though I did not search every file.
- **Why it matters:** Unit tests mock the service manager, the filesystem locks and Defender. The real risks (a Windows service-managed MariaDB, antivirus locks, MSI upgrade over an older install) only show up on a real machine.
- **Fix:** Run the 2.0.3 MSI on a disposable VM through fresh install, upgrade from 1.x, uninstall, and one full MariaDB or PHP switch plus rollback with services installed. Record the result next to `release-hashes.json`.

### H2. A self-extracting exe installer is back, which contradicts the repo's own rule

- **Where:** `installer/xampp-toolbox.iss`, `scripts/build-gui-release.ps1:81`, `release-hashes.json`, and `CLAUDE.md` ("Recommending or testing an install"). The latest commit is "Add Inno Setup executable wrapping the verified MSI".
- **What:** `CLAUDE.md` says the MSI is the only installer. It also says not to add a self-extracting exe installer without being asked, because a hash-matched NSIS exe was quarantined by Defender on 2026-11-09. `XAMPP-Toolbox-2.0.3-x64-setup.exe` (Inno Setup) now ships and is listed in the hash manifest.
- **Why it matters:** If you asked for this, `CLAUDE.md` is stale. If you didn't, it reintroduces the antivirus false-positive risk that the MSI-only decision avoided. I found no evidence either way.
- **Fix:** Decide which is true. If the exe stays, scan it on a clean Defender VM before publishing and update `CLAUDE.md` and the README. If not, remove it from the build script and manifest.

## MEDIUM

### M1. Clients run during the MariaDB switch have no timeout and cannot be cancelled

- **Where:** `src/mariadb_update/prepare.rs:672-676` (`run()` calls `.output()`), used at `switch.rs:754`. The switch steps run inside `jobs::uncancellable`.
- **Scenario:** Mid-switch, `mysql.exe`, `mysqladmin` or `mariadb-upgrade` blocks. Possible causes are the new server stuck in recovery, a held metadata lock, or a half-open socket. The switch never returns, the sites stay down, and the journal sits at `NewInPlace` or `DbStarted`. The only exit is to kill the app.
- **Recovery:** The journal is resumable, so a kill and restart recovers the stack. This is why it is MEDIUM and not HIGH.
- **Fix:** Add a wall-clock timeout to the short clients (about 120 s). For `mariadb-upgrade`, allow a longer run but kill the process at a deadline.

### M2. Windows management (WMI) and PowerShell calls have no timeout

- **Where:** `src/services.rs:417, 467, 511`, `src/owned_process.rs:227`, `src/discover.rs:150, 200, 477`.
- **Scenario:** A broken or slow WMI repository makes `Get-CimInstance` stall. `list_services_via_sc` only falls back on error, not on a hang. `processes_under` also runs in the cutover StopProductionServices step, after the services are already stopped. The user sees a hung UI with production down and a Cancel button that does nothing. The same applies to `mysql -e "SHOW DATABASES"` in discovery.
- **Fix:** Use a spawn-and-poll helper with `wait_cancellable` and a roughly 60 s kill timeout. Pass `--connect-timeout` to the mysql client. The error paths are already fail-closed.

### M3. Datadir copy during the switch has no retry on antivirus or indexer locks

- **Where:** `src/php_update/prepare.rs:632, 655` (`copy_tree`), called from `src/mariadb_update/switch.rs:729`. `component_swap::copy_with_retry` exists for this case and `tablespaces::copy_verified` uses it.
- **Scenario:** Defender briefly holds a just-stopped `ibdata1` or `.ibd` file. The single `std::fs::copy` fails, the switch aborts after downtime has begun, and auto-rollback restarts the old database. This is safe, but the user loses the maintenance window to a transient lock.
- **Fix:** Use `copy_with_retry` in `copy_tree`.

### M4. Update trust anchor for new XAMPP releases is trust-on-first-use plus an MD5 from the same host

- **Where:** `src/release_discovery.rs:156-212` (`pin_version`), hash check at `src/stage.rs:221`.
- **What:** The app computes the SHA-256 of whatever it downloads on first pin. The only cross-check is the MD5 in the SourceForge RSS feed, which comes from the same origin as the file. Only the built-in 8.2.12 hash is pre-pinned.
- **Scenario:** A poisoned mirror, or a compromised SourceForge, serves a malicious zip with a matching feed entry. The app pins it and later extracts and runs it.
- **Mitigations already present:** HTTPS only, a size cap, zip-slip protection, and a refusal to pin without a feed MD5 unless `--without-feed-md5` is passed.
- **Fix:** Ship pinned SHA-256s for new releases in the app or the repo, and tell the user in the UI that a first pin is unverified.
- **Not verified:** I did not check whether apachefriends.org publishes a stronger hash.

### M5. Toolbox-managed virtual hosts in htdocs are reachable from the LAN with a permissive config

- **Where:** `src/local_sites/conf.rs:46-61, 106, 112`. The `Directory` block emits `Options Indexes FollowSymLinks Includes ExecCGI`, `AllowOverride All` and `Require all granted`. The vhosts bind `*:{port}` and `Listen` is unchanged.
- **Scenario:** The user adds `mysite.test` for a project in htdocs on an untrusted network. Peers can reach the site by IP with directory listing, CGI and `.htaccess` overrides. Sites outside htdocs correctly get `Require local`.
- **Context:** This is no worse than stock XAMPP, and the code comments say so. It still matters for a tool that sets up local sites.
- **Fix:** Default every managed vhost to `Require local`, with an explicit LAN opt-in. Drop `Indexes`, `ExecCGI` and `Includes`.

### M6. Finalize can delete the only retained pre-upgrade datadir without checking the new MariaDB

- **Where:** `src/mariadb_update/switch.rs:1447-1490` (`finalize_with_version`, `set_aside_for_deletion` at line 1487). The only check is `version_of(&root)`, which is `installed_version`, a file-level value.
- **Scenario:** The new MariaDB crashed or was stopped after the switch. The user clicks finalize and chooses to delete the previous copy. The rollback window closes with the new server never confirmed running. A typed-folder confirmation exists, but there is no live health requirement.
- **Fix:** Before deleting, require the service to be running and a `SELECT VERSION()` probe to succeed.

### M7. A non-UTF-8 config file makes isolate and config-pack fail with an error that names no file

- **Where:** `src/isolate.rs:391, 401, 451`, `src/config_pack.rs:81`, `src/error.rs:40-44`. `isolate.rs:304-305` also swallows the error with `unwrap_or_default`, which produces a misleading "Listen 127.0.0.1:8080 not found" message.
- **Scenario:** A `php.ini` or `httpd-xampp.conf` saved as ANSI by Notepad, with an accented or Cyrillic comment, makes `read_to_string` fail. The user sees "stream did not contain valid UTF-8". The tool fails closed, so nothing is mutated, but it is unusable on that machine.
- **Fix:** Decode with a Windows-1252 or lossy fallback and preserve the original bytes on write. At minimum, include the path in the error.

## LOW

### L1. Crash during finalize makes rollback refuse until a manual rename

- **Where:** `src/component_swap.rs` `set_aside_for_deletion` and `close_then_delete` (about lines 296-340), used at `src/mariadb_update/switch.rs:1487-1499`.
- **Scenario:** The retained folder is renamed to `xampp-toolbox-deleting-*` before the journal is archived. A power loss or kill between those two steps leaves the journal open and `previous_dir` missing. Rollback then refuses on a version mismatch. The data is intact but hard to find.
- **Fix:** Record `doomed_dir` in the journal before the rename, or have rollback also look for a matching `xampp-toolbox-deleting-*` sibling.

### L2. The client password file is written with inherited permissions

- **Where:** `src/production_endpoints.rs:148-166`. It uses `atomic_write`, not `atomic_write_private` (which exists at `src/safety_io.rs:198`).
- **Scenario:** If `%TEMP%` is redirected to a shared folder, or the app runs elevated as a different admin, other users could read the root password during a client call. A crash leaves the file until the stale sweep runs.
- **Fix:** Use `atomic_write_private`.

### L3. A `$` in a work-root path corrupts the staged `httpd.conf`

- **Where:** `src/isolate.rs:415, 418` pass a path as the replacement string to the `regex` crate, which expands `$name`.
- **Scenario:** A work-root path such as `D:\Work$data\...` loses `$data`, so `ServerRoot` points to the wrong place. The later `httpd -t` check likely catches it, so the user sees a confusing failure.
- **Fix:** Wrap the replacement in `regex::NoExpand`.

### L4. `OwnedProcess::stop` silently succeeds when it cannot query process identity

- **Where:** `src/owned_process.rs:315-318`.
- **Scenario:** An elevated process cannot be inspected from a non-elevated one, so `stop()` returns Ok while the process keeps running. Most callers recheck, which bounds the impact.
- **Fix:** Use `matches_checked()` and propagate errors.

### L5. Lock file has a short window where it exists but is empty

- **Where:** `src/cutover_wizard/lock.rs:62-80`.
- **Detail:** The named mutex serializes acquirers, so only read-only foreign-holder checks can see the file as stale. Treat a very new empty file as live.

### L6. Reused SQL backup can be up to an hour old

- **Where:** `src/mariadb_update/switch.rs:19` (`BACKUP_MAX_AGE`).
- **Detail:** Rollback uses the physical datadir, not the SQL dump, so the impact is small. The UI should say how old the reused backup is.

### L7. Atomic replace drops the target's ACL and read-only attribute

- **Where:** `src/safety_io.rs` `atomic_write_with` and `src/production_backup.rs:~204-213`.
- **Detail:** Restored config files take the parent folder's ACL. This is cosmetic in the normal XAMPP layout.

### L8. Dependency hygiene

- **Where:** `cargo audit`.
- **Detail:** There are no vulnerabilities. The 7 warnings are `chrono` (unmaintained), `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib` (unsound) and `rustix` (unsound). Most come from Tauri's Linux-side dependencies and do not affect the Windows build. `chrono` is a direct dependency.
- **Fix:** Re-run `cargo audit` before each release and plan to move to a maintained time crate.

### L9. Tauri webview hardening

- **Where:** `src-tauri/tauri.conf.json`.
- **Detail:** `withGlobalTauri: true` is not needed, and `style-src 'unsafe-inline'` is a minor weakening. There is no shell or filesystem plugin, and the only `innerHTML` use is a constant template, so there is no XSS path I could find.
- **Fix:** Set `withGlobalTauri` to false, and drop `unsafe-inline` if feasible.

### L10. phpMyAdmin download client lacks `https_only`

- **Where:** `src/phpmyadmin_update/artifact.rs:245`.
- **Detail:** It is safe today because the URLs are `https://` constants and redirects are disabled. Add `https_only(true)` as defence in depth.

### L11. Sibling folders are treated as part of the install in service discovery

- **Where:** `src/discover.rs:174-178`.
- **Detail:** A service running from `C:\xampp-old\...` is listed under root `C:\xampp`. It is display-only, because the mutation paths use the stricter check in `services.rs`. Use the same strict under-root check.

### L12. Discovery fallback only finds a root one folder deep

- **Where:** `src/discover.rs:402`.
- **Detail:** The GUI uses an explicit root, so this affects only the convenience fallback.

### L13. Minor config-rewrite edge cases

- **Where:** `src/isolate.rs:469-476`, `src/config_pack.rs:171-189`.
- **Detail:**
  - An LF-only `my.ini` gets mixed line endings.
  - A `my.ini` with only `[mariadb]` or `[server]` is refused (fails closed).
  - `adjust_ini_extensions` drops the trailing newline and breaks on a UTF-8 BOM.

### L14. Unbounded response body reads on release metadata

- **Where:** `src/php_update/release.rs:153` and the MariaDB equivalent (`response.text()`).
- **Detail:** The fetch is HTTPS only with a 30 s timeout. Cap the body size.

### L15. Personal data is present in the source tree

- **Where:** `src/wordpress-rollout-catalog.default.json`.
- **Detail:**
  - It lists real site, database and user names.
  - It is gitignored and not embedded in the binary (no `include_str!`).
  - It would leak only if the folder were shared.
  - Delete or sanitize it.

### L16. Local release folder clutter

- **Where:** `release\`.
- **Detail:** It holds about 190 files and 1.6 GB, including old NSIS `-setup.exe` files up to 1.0.9. The folder is gitignored, so this is local only. Prune old versions so a stale artifact is not picked up by mistake.

### L17. UI polish

- **Where:** `ui/src/main.ts`.
- **Detail:**
  - A single global `job-progress` listener (line 2429) can briefly show stale text from a finished job when the next one starts.
  - "Stop test MariaDB" (lines 2012-2015) reports "Stop signal sent." without confirming the process stopped.

### Acknowledged, not findings

- **Unsigned binaries.** This is a deliberate project decision, with SHA-256 hashes published instead. Users will see SmartScreen prompts.
- **Windows Defender.** The `Behavior:Win32/DefenseEvasion.A!ml` quarantine of the NSIS exe was investigated and attributed to the stub format, not the app. See H2.

## Test coverage gaps worth closing

The suite is strong on interrupted switches, rollback journals, disk-space refusal, atomic writes, non-ASCII install paths, and service paths with spaces. I found no automated test for:

1. A non-UTF-8 config file in isolate or config-pack (M7).
2. A `$` in the work-root path (L3).
3. A hung child process in discovery or the switch (M1, M2).
4. A transient file lock during the datadir copy (M3).
5. A crash between the folder rename and the journal archive in finalize (L1).
6. An XAMPP 7.x stack. The only 7.x coverage I found is one PHP 7 CGI inventory recognition test.
7. A real service-managed install, because the UI smoke tests (`ui-tests/smoke.mjs`) mock the IPC layer entirely.

## Strengths

- **Switch and rollback design.**
  - The new MariaDB never opens the old data. The datadir is cold-copied and hash-verified, and the old folder is renamed aside intact.
  - The journal is written around every step, and rollback is idempotent against what is on disk (`mariadb_update/switch.rs:630-1010`).
  - A clean-shutdown proof (`innodb_fast_shutdown=0`, error-log check, hash re-verified before promote) guards every MariaDB version change (`mariadb_update/shutdown.rs`).
- **Cutover wizard.** A promote-incomplete marker is written before the rename. The stop-recovery record is saved before the first `sc stop`. Services that were stopped before the window stay stopped (`cutover_wizard/steps.rs`, `maintenance.rs`).
- **Correct target and ownership.**
  - GUI mutations require an explicit saved XAMPP root and refuse a mismatched folder (`src-tauri/src/commands.rs:62-96`).
  - `OwnedProcess` checks path plus creation time before `TerminateProcess`.
  - `find_owned_service` fails closed on no match or an ambiguous match (`services.rs:135`).
- **Download integrity.**
  - Downloads are HTTPS only, size-capped and written to `.part` before a rename.
  - The SHA-256 is verified before extraction.
  - PHP, MariaDB and phpMyAdmin each cross-check two sources.
  - Zip extraction blocks absolute paths and `..` entries.
- **Local HTTPS.**
  - A fresh CA is generated per issue (`pathlen:0`, name-constrained) and the CA key is never stored.
  - The server key is written with a restricted ACL.
  - The DER is re-verified before trust or removal.
- **Secrets and logging.**
  - Root passwords go through a short-lived defaults file, never argv, journals or logs.
  - The diagnostics logger redacts secrets, rotates, and prunes after 30 days.
- **Process and Windows hygiene.** System tools resolve from System32, and PowerShell commands are constants with at most a numeric port interpolated. The hosts file is edited only inside the app's marker block, with validated names and an atomic write.
- **Concurrency and honesty.** A single job slot with per-job cancel, and a database discovery failure is a Blocker rather than an empty list.
- **Release provenance.** `build-gui-release.ps1` refuses dirty trees and agent worktrees, and checks the built exe against the published copy.

## Review coverage limits

These areas were skimmed or not read, so absence of findings there is weak evidence:

- `phpmyadmin_update/*` (switch, storage repair, config parser)
- `carry_forward.rs`, `rehearse.rs`
- `autopilot/executor.rs`, `autopilot/preflight.rs`, `autopilot/failed_exports.rs`
- `php_update/{prepare,test_instance,extensions,extension_repair}.rs`
- `mariadb_update/{ini,release,inventory}.rs`
- `local_https` and `local_sites` beyond the files named above
- The CLI (`main.rs`), `verify.rs`, `health.rs`, `config_diff.rs`
- Most of `ui/src/*.ts`

Also not assessed:

- Windows 7 compatibility (the Tauri 2 / WebView2 baseline implies Windows 10 or later).
- The diagnostics bundle export code. Only the log redaction logic was checked.
- Whether Windows and browsers enforce the CA's name constraints. Firefox uses its own trust store and may ignore the CA.
- Whether the `zip` crate's decompressed size is capped against false declared sizes. The archive hash is verified first, which mitigates this.

## Suggested order of work

1. **Before release:** H1 (VM qualification), H2 (installer decision).
2. **Next update:** M1 and M2 (timeouts), M3 (copy retry), M6 (finalize health check), M5 (`Require local` default).
3. **When convenient:** M4, M7, then L1 to L4, then the rest.
