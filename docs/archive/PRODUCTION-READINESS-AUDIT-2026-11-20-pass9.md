# Production readiness audit, pass 9: XAMPP Toolbox 2.0.8

Date: 2026-11-20. Source: HEAD `b2628b8` (clean working tree). The release files were built from `0952623`. Since then only `release-hashes.json`, `NEXT_SESSION.md` and the pass 8 report have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that isn't true, exposure of local services to the network, the integrity of what the app downloads and runs with administrator rights, and whether the app works for the XAMPP setups people actually have.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL issue found.** Two HIGH findings, both about what ordinary XAMPP users will meet on their first run:

- **H1.** A default XAMPP install has no Windows services. The app tells these users that their install is "portable" and to reinstall with the standard installer, which doesn't help. The fix is to tick two boxes in the XAMPP Control Panel, and the app never says so.
- **H2.** The after-switch site check can't see a PHP fatal error. XAMPP ships with `display_errors = On`, and with that setting a fatal error returns HTTP 200. So a PHP update that breaks a site reports "the pages that loaded before still load", and automatic rollback doesn't happen.

There is one MEDIUM finding: a terminal, editor or Explorer window open inside the XAMPP folder makes the production swap fail during the outage, and nothing warns about it beforehand. Four LOW findings follow.

The safety-critical code (promote, rollback, finalize, journals, credential handling, the local certificate authority) is again in very good shape. Each new finding is about the gap between what the app assumes and what a typical XAMPP machine looks like.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 2 | H1, H2 |
| MEDIUM | 1 | M1 |
| LOW | 4 | L1 to L4 |

## Scope

**Left out on purpose.**

- Testing on a disposable VM. You've said that's your job.
- Items in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repo, and AR-3 manual-only CI.
- The decision not to sign releases, and the `chrono` replacement already planned in [CHRONO_REPLACEMENT_PLAN.md](../CHRONO_REPLACEMENT_PLAN.md).
- The phpMyAdmin, tablespace-repair and storage-repair panic guards that pass 7 deferred (recorded in `NEXT_SESSION.md`).
- Full support for custom ports in the full upgrade. That's out of launch scope, and pass 8 H1 dealt with the messaging.

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was changed. I only read `D:\xampp`'s `httpd.conf` and `php.ini`.

- `cargo test --workspace`: 1,031 passed, 0 failed, 18 ignored (the real-stack tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm audit --audit-level=moderate`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 warnings as pass 8. Only `chrono` reaches a Windows build, and its replacement is already planned.
- I recomputed the SHA-256 of all six files in `release\`. All five manifest entries match `release-hashes.json`. `xampp-toolbox-gui-2.0.8.exe` and `xampp-toolbox-2.0.8.exe` are byte-identical to `target\release`, and `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.8.exe`. The manifest records `dirty: false` and `"msi_payload_matches_exe": true` at `0952623`.

**Checked by reading.** I covered the 2.0.8 changes, and the areas pass 8 listed as not read closely, from the point of view of a typical XAMPP machine:

- The 2.0.8 code: `standard_ports_check`, `test_ports_check`, `choose_rehearsal_port`, `choose_test_port`, `power.rs`, and the Apache `Listen` parser they all share.
- The service discovery and its messages (`services.rs`, the preflight `services` check, the start screen's note).
- The site health probe and how the PHP switch and the full upgrade use it (`health.rs`, `php_update/switch.rs`, `ui/src/php-update.ts`, `ui/src/autopilot.ts`).
- The promote's production rename and its pre-checks for programs running from the folder.
- `local_https`: certificate issue, trust and removal, and the `cert.rs` authority design.
- The hosts-file handling in `local_sites/hosts.rs`.
- How `recovery_copy.rs`, `isolate.rs` and `test_db.rs` bind their servers.
- How `wordpress_rollout.rs` limits its writes.
- The webview's HTML sinks, the CSP, the Inno script, `tauri.conf.json`, and the database-password relaunch.
- What the repo tracks, ahead of a possible public release.

**Not read closely.** Most of `carry_forward.rs`, `config_diff.rs`, `ui/src/main.ts`, `ui/src/autopilot.ts`, and the phpMyAdmin modules. Earlier passes read several of these. A clean result here doesn't mean they're sound.

## HIGH

### H1. A default XAMPP install has no services, and the app tells the user to reinstall instead of how to fix it

- **Where:**
  - `src/services.rs` lines 151 to 157 (`find_owned_service`, the "found none" message). The full upgrade, wizard, audit, PHP switch and PHP inventory all reach this.
  - `src/autopilot/preflight.rs` lines 507 to 518 (`services_check`, the preflight message).
  - `ui/index.html` lines 29 to 33 (the start screen's "Portable XAMPP is not supported" note).
  - `README.md` line 22, `docs/OPERATOR.md` line 15, `docs/GUI.md` line 6.
- **What:** The XAMPP installer doesn't register Apache or MariaDB as Windows services. Out of the box they're started as ordinary programs from the XAMPP Control Panel. Registering them is a separate, optional step: run the Control Panel as administrator and tick the **Service** ("Svc") box next to Apache and MySQL. Most XAMPP users never do that.

  The app needs both services, which is a reasonable design choice. But every message about it treats "no services" as "portable XAMPP":

  > No Windows services run from C:\xampp. Portable XAMPP is not supported — use the standard Windows XAMPP installer so Apache and MariaDB are registered as services for this folder.

  For a user with an ordinary installer-based XAMPP, this is wrong twice. Their XAMPP isn't portable, and reinstalling with the standard installer still won't register services. The start screen's note says the same, so a user with a normal install may decide the app isn't for them before they try anything.
- **Two smaller problems in the same messages:**
  - `services_check` discards the error from `resolve_services_from_list` (`unwrap_or_default`). When only one service is registered (a common half-done state: Apache ticked, MySQL not), or when two services point at the folder, the user still sees "No Windows services run from …". The real reason, already in that error, is lost.
  - The PHP-only update needs only the Apache service (`resolve_production_apache_service`), but it gets the same "portable" message.
- **Why HIGH:** Nothing is damaged. Every path refuses before it changes anything. But this is the first thing most XAMPP users will hit, in every mode, and the advice they get doesn't work. That matches the reason pass 8 rated its custom-port finding HIGH, and this group is larger. The fix is wording only.
- **Fix:**
  1. Replace the "found none" text in `find_owned_service` with steps that work, naming the service that's missing. For example: "Apache isn't registered as a Windows service for C:\xampp. Open the XAMPP Control Panel as administrator (right-click › Run as administrator), stop Apache, tick the box in the Service column next to Apache, then start it again. Do the same for MySQL. Then run the checks again." Keep "Portable XAMPP (on a USB stick, or unpacked from the .zip or .7z) isn't supported" as a separate sentence.
  2. In `services_check`, show the error text from `resolve_services_from_list` instead of discarding it. Then "Apache found, MariaDB missing" and "two registrations" each get their own message.
  3. Reword the start screen note along the same lines: "Apache and MariaDB must be installed as Windows services. In the XAMPP Control Panel (run as administrator), tick the Service box next to each. Portable XAMPP isn't supported."
  4. Make the same change in README, `OPERATOR.md` and `GUI.md`.
  5. **Tests:** a `find_owned_service` test that expects "Control Panel" and the missing component's name, and doesn't say "installer". A `services_check` test with only the Apache service that expects MariaDB to be named.

### H2. The site check can't see a PHP fatal error, so a PHP update that breaks a site reports success and doesn't roll back

- **Where:**
  - `src/health.rs` lines 217 to 225 (`probe_passes`) and 631 onwards (`probe_http`). Without an operator-configured `body_contains`, a probe passes on status alone.
  - `src/php_update/switch.rs` lines 297 to 298 and 408 to 412: the PHP switch's automatic rollback is driven by `http_regressions` on those probes.
  - `ui/src/php-update.ts` line 905: "the N page(s) that loaded before still load".
  - The full upgrade's `health_check` task uses the same comparison (`health::regressions_http`). Its message appears in `ui/src/autopilot.ts` around lines 1553 and 1686.
- **What:** PHP only turns a fatal error into HTTP 500 when `display_errors` is off. XAMPP ships `display_errors = On` and `error_reporting = E_ALL` (checked in `D:\xampp\php\php.ini`, lines 489 and 506). So on a stock XAMPP, a page that dies with an error like the one below still returns 200 and passes the probe.

  > Fatal error: Uncaught Error: Call to undefined function create_function()

  This is exactly the failure a PHP update is most likely to cause: removed functions, stricter type checks, and changed defaults between 7.x, 8.x and 8.4. WordPress usually escapes this, because its own fatal-error handler sets 500 while XAMPP's `output_buffering = 4096` still holds the headers. Plain PHP sites, older frameworks and most student or legacy projects don't.
- **What the user sees:** "Your XAMPP now runs PHP 8.x … the 4 page(s) that loaded before still load." No automatic rollback happens. If they then finalize with "delete the old folder", the retained copy is gone and rollback is no longer one click. The full upgrade, which also changes PHP version, reports success the same way.
- **Why HIGH:** The core promise of the PHP and full-upgrade modes is "try it, and roll back automatically if your sites break". For a stock XAMPP, that check is blind to the most likely kind of breakage, and the success message says the opposite. No data is lost, and rollback stays available until finalize, so MEDIUM is defensible if you expect most users to run WordPress.
- **Fix:**
  1. In `probe_http`, read the bounded body (the existing `bounded_body_contains` pattern, at most 256 KB) for every 2xx response, not only when `body_contains` is set. Record whether it shows a PHP error signature: `Fatal error</b>:`, `Fatal error: `, `Parse error`, `Uncaught Error`, `Uncaught TypeError`, `Uncaught ArgumentCountError`. Store this as a new field such as `php_fatal: bool` on `HttpProbe`. Use `#[serde(default)]`, so baselines saved by older versions still load.
  2. In `regressions_http_probes`, count it as a regression when the baseline page had no fatal error and the new one does: "http://localhost/shop/ now shows a PHP fatal error". A page that already failed before the update isn't a regression, which matches how status codes are compared today.
  3. Change the success wording from "still load" to something the check can stand behind: "still load without a PHP error".
  4. Optional, and cheap for the PHP-only update: in prepare, run the new `php.exe -l` over the `.php` files of each probed site, bounded by count and time. Show parse errors as review items before the switch. This catches removed syntax before anything is stopped.
  5. **Tests:** a 200 response whose body contains `<b>Fatal error</b>:` after a clean baseline is a regression. The same body in both baseline and after isn't. A baseline JSON without the new field still loads.

## MEDIUM

### M1. A terminal, editor or Explorer window open inside the XAMPP folder makes the swap fail during the outage, with no warning beforehand

> **Correction (during remediation):** the shared rename helper (`component_swap::still_in_use`) already names the usual holders in its error: a command prompt or PowerShell in the folder, an editor, Explorer and antivirus. The wizard's "close what holds files" text wraps that message. So the failure message wasn't as vague as this section says. What was missing is the warning beforehand, and sync apps in the list.

- **Where:**
  - `src/cutover_wizard/steps.rs` lines 1466 to 1477: the production rename, retried for 30 seconds (`RENAME_TIMEOUT`, line 44), then "close what holds files in …".
  - `src/services.rs` lines 595 to 616 (`tree_block_message`) and `production_tree_block_reason`: the pre-check lists only processes whose program file is inside the folder.
  - The PHP and MariaDB switches rename `php\` and `mysql\` the same way (`RENAME_TIMEOUT` in `php_update/switch.rs` line 43 and `mariadb_update/switch.rs` line 33).
- **What:** Windows won't rename a folder while any process holds a handle anywhere inside it. The pre-check catches programs launched from the folder (the Control Panel, Mercury, a PHP console). It doesn't catch the far more common handles on a developer's machine:
  - a Command Prompt, PowerShell or Git Bash window whose current folder is `C:\xampp\htdocs\mysite` or `C:\xampp\php`
  - VS Code or another editor watching a project in `htdocs`
  - an Explorer window open on the folder
  - OneDrive or Dropbox syncing `htdocs`
  - Windows Search indexing it

  The promote waits 30 seconds, then fails, and the full upgrade restarts the services, which is correct and safe. But this happens after the full preparation (an hour or more on a big install) and inside the outage. The message only says "close what holds files", without saying what that could be. Nothing on Ready to upgrade, or in `OPERATOR.md`, mentions it. I searched `ui/index.html`, `ui/src/autopilot.ts` and `docs/OPERATOR.md` for "terminal", "editor", "Explorer", "VS Code", "OneDrive" and "Dropbox", and found none of them.
- **Why MEDIUM:** Nothing is damaged, and the services come back. But for this app's audience the trigger is very likely, it costs a failed attempt and an outage, and the user doesn't learn how to avoid it next time.
- **Fix:**
  1. On Ready to upgrade, and in the PHP and MariaDB switch confirmations, add one line: "Before you start, close any terminal, code editor or File Explorer window that's open inside C:\xampp, and pause OneDrive or Dropbox if they sync it."
  2. Extend the failure text with the same list: "Windows wouldn't let C:\xampp be renamed because a program has a file or folder open inside it. Usually that's a terminal, a code editor, a File Explorer window, or a sync app. Close them and try again." Keep the existing "Production wasn't changed" part.
  3. Optional: before stopping services, use the Restart Manager API (`RmStartSession`, `RmRegisterResources`, `RmGetList`) on a bounded sample of files under `htdocs` and the component folder to name the processes holding them. It won't see a shell's working folder, but it names editors and sync clients that keep files open. Report them as a warning, not a block.
  4. Add the same advice to `OPERATOR.md`, next to the sleep and restart guidance that pass 8 added.

## LOW

### L1. Quoted `Include` lines aren't followed when reading Apache's ports

- **Where:** `src/production_endpoints.rs` lines 86 to 110 (`direct_include_paths`).
- **What:** A stock XAMPP `httpd.conf` writes some includes with quotes, for example `Include "conf/extra/httpd-xampp.conf"`, `httpd-default.conf`, `httpd-proxy.conf` and `httpd-ajp.conf` (lines 529 to 560 in `D:\xampp`'s copy). The parser keeps the quotes as part of the path, so the read fails and these files are skipped without any error. A `Listen` in any of them isn't seen by any of these:
  - the new `standard_ports` preflight check
  - `port_mismatch`
  - PHP's `choose_test_port`
  - `health_targets`

  `Listen` in those files is unusual (people normally edit `httpd.conf` or `httpd-ssl.conf`, which are read), and the differences report and site check would still flag the result. So this is LOW.
- **Fix:** Strip one pair of surrounding quotes from `path_str` (`trim_matches('"')`, as `health.rs` line 562 already does). Add a test with `Include "conf/extra/x.conf"` containing `Listen 8081`.

### L2. The CLI has no sleep or shutdown guard

- **Where:** `src-tauri/src/power.rs` is the only caller of `SetThreadExecutionState`. Nothing in `src/` calls it.
- **What:** Pass 8 L1 added keep-awake and a shutdown reason to the desktop app. The CLI ships too, and runs the same long jobs (`backup`, `cutover wizard run`, `php switch`, `mariadb switch`), but has neither. Recovery covers an interruption, as it did before pass 8, so this is LOW.
- **Fix:** Move `KeepAwake` into the library (for example, `src/platform.rs`) and hold it in `main.rs` around each command that changes something. The CLI has no window, so it can't register a shutdown reason. Keep-awake alone covers the laptop case.

### L3. Nothing stops an installer from replacing the app while a job runs

- **Where:** `installer/xampp-toolbox.iss` (`CloseApplications=no`, no `AppMutex`), and the MSI as Tauri generates it.
- **What:** If someone runs a new XAMPP Toolbox installer while the old one is mid-switch, Windows Installer's Restart Manager tries to close the running app to replace its files. The app now refuses `WM_QUERYENDSESSION` during a job, so Windows may ask for a restart instead, or force the app closed. I haven't confirmed which, and it depends on msiexec's `MSIRMSHUTDOWN` handling. The update check is still hidden, so this needs a deliberate manual install mid-job. Recovery handles the result.
- **Fix:** Have the app create a fixed named mutex (for example, `Local\XAMPPToolbox.JobRunning`) while a job holds the job slot, and add `AppMutex=XAMPPToolbox.JobRunning` to the Inno script. Inno then refuses to start until the job ends. For the MSI, add one line to the release notes: "Don't install an update while XAMPP Toolbox is running an operation."

### L4. The repo contains names from your own machine, which matters only if the source is or becomes public

- **Where:**
  - `docs/archive/NEXT-SESSION-2026-11-09-cutover-blocked-on-backup-verify.md` line 83: a list of real database names.
  - `src/mariadb_update/inventory_tests.rs` lines 397 to 431 and `src/backup.rs` line 1170: real database and table names as test fixtures.
  - `docs/archive/audit-2026-11-11/README.md` line 14: your Windows profile path.
- **What:** No secrets, passwords or site content are tracked. `.gitignore` already keeps the WordPress catalog, VM logs and work folders out, and the catalog was never committed. But the MIT license, and an update check that reads GitHub releases, suggest the repo may be published. If it is, these names identify your projects and clients.
- **Fix:** Before publishing, replace the fixture names with neutral ones (`site_a`, `shop`), and drop or redact the name list and profile path in the archived notes. These files are already in the history, so publishing the existing repo would expose them even after an edit. To keep history clean, publish from a fresh history or rewrite those files with `git filter-repo`. If the repo stays private, ignore this.

## Checked and found sound

- **2.0.8 port handling.** `standard_ports_check` and `port_mismatch` use the same parser, so the early refusal and the late one agree. `choose_rehearsal_port` and `choose_test_port` move off only a port production itself holds, and fall back to a port that the next check names. The "stop that program" wording appears only for a listener that isn't this XAMPP's.
- **Sleep and shutdown guard (desktop app).** `KeepAwake` is per-thread, and its drop also runs on a panic. Only `WM_QUERYENDSESSION` is refused, and only while a job runs. The reason calls run on the window's thread.
- **The local certificate authority.**
  - It's limited to the chosen local names and loopback addresses (`NameConstraints`), with path length 0.
  - Its private key is never written out (`cert.rs` line 147). Even a trusted root left behind after uninstall can't be used to sign anything else.
  - The server key is written with `atomic_write_private`.
  - Trusting for the current user is refused unless it's the desktop account.
- **Hosts file.** UTF-8 and UTF-16 (with and without a byte-order mark) are detected and written back in the same encoding. A legacy ANSI file is refused rather than rewritten. A read-only file is refused. Changes stay inside the app's marked block, and a damaged block is refused instead of being "repaired".
- **Servers the app starts.** The recovery copy, the isolated test MariaDB and the test Apache all bind to `127.0.0.1` and refuse a config that doesn't. A copy of real data is never exposed to the network.
- **WordPress rollout.** Writes stay inside the staged test copy. Path defines that point outside it are refused.
- **Webview.** The only `innerHTML` is a static template (`ui/src/component-pages.ts` line 15). The CSP has no `unsafe-inline` or `unsafe-eval`.
- **Password relaunch.** `relaunch_with_db_password` passes the password in the child's environment, never on its command line.
- **State files.** Journals, sessions and manifests carry a `schema_version`, and are refused or migrated when it doesn't match. So an app upgrade with something still open fails safe.
- **Release files.** Hashes, MSI payload and version all match (see Scope).
- **PHP builds needing a newer Visual C++ runtime** (`vs17`) are checked against the system's `vcruntime140.dll` before use.
- **A work folder on another drive** is detected and explained in preflight.

## Suggested order of work

1. **Before publishing:**
   - **H1:** text only, plus two tests. This is the cheapest change with the largest effect on first-run success.
   - **H2:** a probe field, one regression rule, the wording change, and tests.
   - **M1:** parts 1, 2 and 4 are text only. Part 3 can follow.
2. **When convenient:** L1 (one line plus a test), L2, then L3.
3. **Before making the repo public:** L4.

H1, H2 and M1 change code, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the build you take to the VM, as `CLAUDE.md` requires. When this report is accepted, point `docs/README.md` at it and move pass 7 to `archive/`.

For the VM run, it's worth adding:

- Install XAMPP with the default installer (no services) and confirm the new H1 message.
- Introduce a removed function into a plain PHP page, run a PHP update, and confirm that H2 rolls back.
- Leave a terminal open in `htdocs` and confirm the M1 message.

## Remediation status (after the audit)

All seven findings are fixed, and the version is bumped to **2.0.9** in `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json`, `package.json`, `package-lock.json` and `Cargo.lock`. `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. The fixes are committed (`81f723f`), and 2.0.9 is built from that commit with `scripts\build-gui-release.ps1`. `release-hashes.json` records `dirty: false` and `"msi_payload_matches_exe": true`, and both portable exes are byte-identical to `target\release`.

Verification, with a scratch `CARGO_TARGET_DIR` and nothing in `D:\xampp` touched:

- `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\`, passed every step: tests, clippy, the UI build, notices, both audits, packaging and Inno regressions, and the Playwright smoke test.
- `keep_awake.rs` was changed during that run, so `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` were run again on the final source. Tests: 1,038 passed, 0 failed, 18 ignored (7 new). Clippy: clean.
- The edited `installer/xampp-toolbox.iss` compiles with ISCC (built against a dummy MSI in a scratch folder).

| ID | Status | What changed |
| --- | --- | --- |
| H1 | Fixed | `services::not_registered_message` names the missing component (Apache or MySQL) and gives the Control Panel steps: run as administrator, stop it, tick the Service column, start it. Portable XAMPP is a separate sentence, and "use the standard installer" is gone. The PHP update gets the same message (only Apache is needed). The preflight `services` check now shows the real reason (one service missing, or duplicates) instead of "No Windows services". The start-screen note, README, `OPERATOR.md` and `GUI.md` all say the same. Tests: the missing-Apache and missing-MySQL messages, and preflight with only Apache registered. |
| H2 | Fixed | `HttpProbe.php_error` (optional; older baselines still load) records whether a 2xx page's bounded body shows a PHP fatal or parse error, with `html_errors` on or off. One body read serves both this and the operator's `body_contains`. A page showing such an error no longer passes. So a page that loaded cleanly before and shows one now is a regression ("HTTP 200 but the page shows a PHP fatal error"), which triggers the PHP switch's and the full upgrade's automatic rollback. Pages already broken in the baseline aren't compared. Warnings and deprecations don't count. Wording: "still load without a PHP error" (PHP update), and "answering without a PHP error" (wizard health step). Tests: the markers, the regression rule, an old baseline, and a real local server answering 200 with a fatal error. `php -l` before switching (optional part 4) was not added. |
| M1 | Fixed (parts 1, 2, 4) | Notes before the start on Ready to upgrade and on the PHP and MariaDB "Ready to switch" steps: close terminals, editors and Explorer windows inside the folder, and pause OneDrive or Dropbox. The shared rename-failure message now also names Git Bash, code editors with a project open, File Explorer windows and sync apps. `OPERATOR.md` has a "Close what's open inside the folder" section. The optional Restart Manager probe (part 3) was not added. |
| L1 | Fixed | `direct_include_paths` strips one pair of surrounding quotes and skips an empty path, so `Include "conf/extra/httpd-xampp.conf"` is read. Test added. |
| L2 | Fixed | `KeepAwake` moved from the app into the library (`src/keep_awake.rs`). The CLI holds it, through `OperationGuard`, for the whole command. The desktop job runner uses the same guard. `OPERATOR.md` notes the CLI can't hold a shutdown. |
| L3 | Fixed | `OperationRunning` keeps the named mutex `XAMPPToolbox.OperationRunning` in existence while the app runs a job, or while a CLI command runs. `installer/xampp-toolbox.iss` sets `AppMutex` to the same name, so the Inno exe waits. A test keeps the two names in step, and another checks that the mutex exists while held. The MSI can't check, so `OPERATOR.md` says not to install mid-operation. |
| L4 | Fixed in the tree | Real database, table and folder names in test fixtures, the UI smoke mocks and archived notes were replaced with neutral ones (`blogdb2017`, `crm`, `eventsite`, `agency`) or redacted. The profile path in `audit-2026-11-11/README.md` now uses `$env:USERPROFILE`. **The old names are still in git history:** publish from a fresh history, or rewrite it, if the repo goes public. |

**Also done:** pass 7 moved to `docs/archive/` with `git mv`, with its relative links fixed. `docs/README.md` points at this report. `NEXT_SESSION.md` records the 2.0.9 state and the VM checks above.
