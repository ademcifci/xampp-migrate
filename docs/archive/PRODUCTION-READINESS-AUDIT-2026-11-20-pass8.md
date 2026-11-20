# Production readiness audit, pass 8: XAMPP Toolbox 2.0.7

Date: 2026-11-20. Source: HEAD `70712dd` (clean working tree). The release files were built from `aea3286`. Since then only `release-hashes.json` has changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that isn't true, exposure of local services to the network, the integrity of what the app downloads and runs with administrator rights, and whether the app works for the XAMPP setups people actually have.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL issue found.** One HIGH finding: the app doesn't work, and gives the wrong advice, for the most common customized XAMPP setup (Apache on 8080 or MariaDB on 3307). Nothing is damaged when this happens, because every path refuses before it changes anything. But in the GUI a user with this setup can't complete a full upgrade or a MariaDB update, and the PHP update tells them to stop their own web server. One MEDIUM finding is the missing third-party license notices in the shipped binaries. Two LOW findings cover sleep and shutdown during long operations, and release-build verification of the MSI's contents.

The safety-critical code (promote, rollback, finalize, switches, backups, credential handling) is in very good shape. I found nothing new there after seven earlier passes.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 1 | H1 |
| MEDIUM | 1 | M1 |
| LOW | 2 | L1, L2 |

## Scope

**Left out on purpose.**

- Testing on a disposable VM (install, upgrade, a real switch, rollback, antivirus scans including the Inno exe, clicking through the built app). You've said that's your job.
- Items in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repo, and AR-3 manual-only CI.
- The decision not to sign releases.
- The `chrono` replacement, which is already planned in [CHRONO_REPLACEMENT_PLAN.md](../CHRONO_REPLACEMENT_PLAN.md).
- The missing panic guards on the phpMyAdmin switch and finalize, tablespace repair and storage repair. Pass 7 M2 judged these could wait, and `NEXT_SESSION.md` records the decision.
- Full support for custom ports (carrying them through the full upgrade, a GUI port picker). The 2026-11-05 backlog put this out of launch scope. H1 is not a request to build it. H1 is about where the app refuses and what it tells the user when it does.

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad, so neither the repo's `target\` nor `D:\xampp` was touched.

- `cargo test --workspace`: 1,023 passed, 0 failed, 18 ignored (the real-stack tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm audit --audit-level=moderate`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, 7 warnings. This is the same set as pass 7: `chrono`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib` and `rustix`. The only one that reaches a Windows build is `chrono`, which is already planned.
- I recomputed the SHA-256 of every file in `release\`. All four entries in `release-hashes.json` match. `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.7.exe`. The manifest records `dirty: false` at `aea3286`.
- The version is 2.0.7 everywhere: `Cargo.toml`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json` and `package.json`.

**Checked by reading.** I focused on areas earlier passes hadn't covered, and on the setups real XAMPP users have:

- Port handling across the full-upgrade preflight, the wizard's pre-stop checks, PHP prepare and MariaDB prepare.
- The Inno Setup script, `tauri.conf.json` (CSP, bundle targets), capabilities, and `scripts/build-gui-release.ps1` with `release-guards.ps1`.
- Every registered Tauri command, looking for any that writes or deletes without a backend-side gate. In particular `cutover_wizard_run_step_forced` and `break_work_root_lock_cmd`.
- The window-close guard, mutex-poison handling, process termination (`owned_process.rs`) and the elevated relaunch.
- Directory walks that drop unreadable entries (`filter_map(|e| e.ok())` and similar), looking for any that feed a safety decision.
- The diagnostics log's redaction, the shared downloader's timeouts and redirect limit, the htdocs size limits against the preflight check, and the differences report's coverage of shared folders (`sendmail`, `MercuryMail`, `xampp-control.ini`).
- The MariaDB finalize "discard newer writes" path in `ui/src/mariadb-update.ts`, and the confirmation flows in the PHP, MariaDB and phpMyAdmin screens.
- `ui/index.html` for labels, live regions and focus targets.

**Not read closely.** I didn't read line by line most of `local_https/mod.rs`, `carry_forward.rs` beyond its rules, `isolate.rs`, `wordpress_rollout.rs`, `health.rs`, `recovery_copy.rs`, or most of `ui/src/main.ts` and `ui/src/autopilot.ts`. Earlier passes read several of these. A clean result here doesn't mean they're sound.

## HIGH

### H1. A setup with Apache on 8080 or MariaDB on 3307 can't be upgraded from the GUI, and the app tells the user to stop their own server

- **Where:**
  - `src/autopilot/preflight.rs`, `port_checks_for_production` (line 269). The test-copy port checks at lines 328 to 356 treat any listener on 8080 or 3307 as a stranger.
  - `src/cutover_wizard/steps.rs`, `port_mismatch` (line 2487), called from the pre-stop checks at line 2400.
  - `src-tauri/src/mariadb_update_commands.rs` line 101: the GUI always uses `DEFAULT_REHEARSAL_PORT` (3307).
  - `src/php_update/prepare.rs` line 31 (`TEST_PORT = 8080`) and the message at line 1417.
- **Why this setup matters:** Port 80 is often taken by IIS, Skype or another web server, and port 3306 by a standalone MySQL service. The usual fix, which XAMPP tutorials and forum answers recommend, is to move Apache to 8080 and MariaDB to 3307. Those are exactly the ports this app's test copy uses. So the users most likely to hit this are ordinary users who followed the standard advice.
- **What happens, path by path:**
  1. **Full upgrade, MariaDB on 3307.** Preflight reads production's port from `my.ini`, finds it listening, and passes `production_db`. It then checks 3307 for the test copy, finds it busy, and fails `test_ports` with: "Port 3307 is in use by something other than this tool's test database. Stop it and run the checks again." That "something" is the user's production MariaDB. If they stop it, `production_db` fails with "Start MariaDB". The two checks contradict each other and the user can't get past them.
  2. **Full upgrade, Apache on 8080.** `test_ports` fails with "Port(s) 8080 are in use … stop whatever is using them". `production_web` is only a warning, so a user who follows this advice and stops production Apache can get through preflight. The whole preparation then runs (backup, download, test copy, rehearsal), which can take an hour or more. They then hit the refusal in point 3. They've also lost the before-and-after site health comparison, because Apache was down when the baseline was taken.
  3. **Full upgrade, any other custom port (for example Apache on 81 or 8000).** Preflight passes and preparation runs to the end. Only the pre-stop check at `steps.rs:2400` refuses: "The full upgrade doesn't carry custom ports; set production back to XAMPP's ports first, or update PHP, MariaDB and phpMyAdmin separately (those keep your ports)." The refusal is correct and safe, because nothing is stopped. But it comes after all the preparation work, and nothing earlier says custom ports aren't supported.
  4. **The fallback that refusal suggests doesn't work for 3307 or 8080 in the GUI.**
     - MariaDB update: the GUI always rehearses on 3307. With production on 3307, `rehearsal_port_problem` refuses and says to use `--rehearsal-port` "from the command line". The GUI has no port field.
     - PHP update: the test web server is fixed on 8080. With production Apache on 8080, prepare refuses with "port 8080 is already in use (the automatic upgrade's test site, or another program); stop it and prepare again". Again, the "other program" is the user's own production Apache.
- **What's documented:** The README's requirements (line 22) list a standard install with registered services and say Portable XAMPP isn't supported. They don't mention ports. The UI tells the user the test copy uses 8080 and 3307 (`ui/index.html` lines 1188 to 1189), but not that production can't use them.
- **Why HIGH, not MEDIUM:** Nothing is damaged. Every path refuses before it changes anything, and the late refusal says "Nothing was stopped". I'd still rate it HIGH because it shuts out a large, ordinary group of users, and twice tells them to stop their own production server. For a first public release, these are the people most likely to try the tool and report it broken. If you think this group is smaller than I've assumed, MEDIUM is defensible.
- **Fix (smallest first):**
  1. **Recognise production's own listeners.** In `port_checks_for_production`, compare the busy test port with production's configured ports (`production_endpoints::parse_mariadb_endpoint` and `parse_apache_listen_endpoints`, which are already in use there). If production owns 8080 or 3307, say so plainly: "Your current MariaDB uses port 3307, which the test copy needs. The full upgrade only supports XAMPP's standard ports (80, 443, 3306)." Never say "stop it" in that case. Do the same in the PHP prepare message and in `rehearsal_port_problem`.
  2. **Refuse custom ports in preflight, not after preparation.** Add a blocking preflight check that runs the same comparison as `port_mismatch`. Production's ports are compared with stock XAMPP's (80/443 and 3306), since the preview doesn't exist yet. The user then learns in seconds, not after an hour.
  3. **Make the suggested fallback work in the GUI.** Choose the test ports at run time: try 3307 for the MariaDB rehearsal, and if production owns it, take the next free port that isn't production's (3308, 3309, …). Do the same for PHP's test web server (8080, then 8081, …). Both already take the port as a value internally (`PrepareOptions.rehearsal_port`, `TEST_PORT`), so this means picking a value, not redesigning. If that's too much for this release, at least make the refusal text correct: say that these updates need the CLI with `--rehearsal-port` and don't claim "those keep your ports".
  4. Add one line to the README requirements: "The full upgrade needs XAMPP's standard ports (Apache 80/443, MariaDB 3306)."
  5. **Tests:**
     - A preflight test with `my.ini` on 3307 that expects a blocking check naming production's port and no "stop it" text.
     - The same with `httpd.conf` on `Listen 8080`.
     - A `rehearsal_port_problem` test whose message doesn't send the user to stop production.
     - If you do fix 3, a test that the rehearsal moves to 3308 when production is on 3307.

## MEDIUM

### M1. The shipped binaries don't include the license notices of the code they're built from

- **Where:** The repo root has only `LICENSE`, the app's own MIT license. `release\` holds the four artifacts and nothing else. `tauri.conf.json` bundles no license file. Neither `scripts/build-gui-release.ps1` nor the installer scripts generate a notices file.
- **What:** The desktop exe, the CLI exe and the MSI statically link about 530 Rust crates (Tauri, reqwest, rustls, ring, zip, regex, serde and so on). The frontend bundle in `dist\` includes the `@tauri-apps/*` npm packages. Most of these are under MIT, Apache-2.0, ISC, BSD-3-Clause or Unicode-3.0. Each requires its copyright notice and license text to go with copies of the software, binaries included. Apache-2.0 also requires any `NOTICE` file to be passed on. `ring` has its own ISC- and OpenSSL-style terms. None of these texts ship today.
- **Why it matters:** This doesn't touch anyone's XAMPP. It matters for a public release: distributing binaries without these notices doesn't meet the terms of the licenses you're relying on. The practical risk is small, but this is the kind of gap that's easy to fix before release and awkward to explain afterwards.
- **Fix:**
  - Generate a `THIRD-PARTY-NOTICES` file at build time. For Rust, use `cargo about generate` with a small template, or `cargo-bundle-licenses`, over the whole workspace. For the npm side, use `npx license-checker --production` or similar.
  - Run it from `build-gui-release.ps1`, put the file in `release\`, and record its hash in `release-hashes.json`.
  - Have the MSI install it next to the app: in Tauri 2, list it under `bundle.resources` and set `bundle.licenseFile` for the installer's license page.
  - Make the build fail if a dependency's license isn't on an allow-list (`cargo deny check licenses`). Then a new dependency with an incompatible license (GPL, for example) is caught at build time.
  - Add an "About / licenses" link in the app's footer that opens the installed file.

## LOW

### L1. Nothing stops Windows from sleeping, or warns before a restart or sign-out, while a long operation runs

- **Where:** `src-tauri/src/lib.rs` lines 45 to 66 (the close guard). No `SetThreadExecutionState` or `ShutdownBlockReasonCreate` call anywhere in `src` or `src-tauri/src`.
- **What:** Closing the window during an operation is blocked, and the message explains why. That's good. A Windows shutdown or restart (including a scheduled Windows Update restart), a sign-out, or the machine going to sleep isn't covered. The full upgrade's backup, preview build and promote can each run a long time. On a laptop, the default sleep timeout can fall inside that window.
- **What still protects the user:** The design already handles interruption. The run file saved as `Running` loads as `Interrupted`, and recovery decides what to do from the disk. The promote marker survives. Each component switch keeps a journal that its recover screen reads. Sleep only suspends the process, so the cost is a longer outage. A forced restart mid-promote leaves production down until the user reopens the app and recovers. That's why this is LOW.
- **Fix:**
  - While a job holds the job slot, call `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` and clear it when the slot is released. The `run_job` wrapper is the natural place.
  - While a non-cancellable section runs, call `ShutdownBlockReasonCreate` on the main window with a short reason ("Updating XAMPP: Apache and MariaDB are stopped"), and destroy it afterwards. Windows then shows that reason on its "apps are preventing shutdown" screen, instead of the app just disappearing.
  - Add one line to `OPERATOR.md`: plug the laptop in, and don't schedule a restart during a full upgrade.

### L2. The release build checks the portable exes against `target\`, but not the exe inside the MSI or the Inno exe

- **Where:** `scripts/build-gui-release.ps1`. Lines 58 to 66 compare the copied exes' SHA-256 with `target\release`. Line 72 copies the MSI with no comparable check, and the Inno exe is hashed only after it's built.
- **What:** The `CLAUDE.md` incident was an installer that didn't contain the tested binary. The script now prevents that for the portable exe. The MSI is consistent by construction (Tauri builds it from `target\release` in the same run), but no check confirms it. The only end-to-end check is your VM run.
- **Fix:**
  - After the MSI is copied, extract it with an administrative install, `msiexec /a "<msi>" /qn TARGETDIR=<temp>`, into a temporary folder.
  - Hash the `xampp-toolbox-gui.exe` found there, and fail the build unless it equals `SHA256(target\release\xampp-toolbox-gui.exe)`. Record that in `release-hashes.json`, for example as `"msi_payload_matches_exe": true`.
  - Optionally, in `installer/xampp-toolbox.iss`, map the common Windows Installer exit codes to plain messages. Today 1602 (the user cancelled), 1618 (another installation is already running) and 1638 (another version is installed) all appear as "installation failed (Windows Installer code N)". Only 1618 really needs words ("Another installation is running. Wait for it to finish and run setup again").

## Checked and found sound

- **Webview and installer.** `withGlobalTauri` is false. Capabilities are `core`, `dialog` and `opener` defaults only. The CSP has no `unsafe-inline` or `unsafe-eval`, and includes `base-uri 'none'` and `form-action 'none'`. Only the MSI target is bundled. The Inno script runs `{sys}\msiexec.exe` by full path from `{tmp}`, waits for it, treats 3010 and 1641 as success with a restart, and fails on anything else.
- **Command surface.** I found no command that writes to or deletes from production without a backend gate.
  - `cutover_wizard_run_step_forced` only lifts the step-order rule (`steps.rs:340`). Each step's own gates, including every promote gate, still apply.
  - `break_work_root_lock_cmd` removes only the two named lock files, and refuses while another live process holds one.
- **Process control.** `owned_process::stop` re-checks the image path and start time while it holds the process handle, so a reused PID can't redirect the kill. Nothing kills by image name.
- **Resilience.** Closing the window during an operation is blocked, with an explanation. Desktop state mutexes recover from poisoning (`sync_util.rs`), and the logger does too. Release builds keep unwinding, so the panic guards work.
- **Elevated relaunch.** The work folder is quoted to Windows' argument rules (tested with a trailing backslash and non-ASCII). Only three non-secret environment variables can be passed through, the allow-list is checked on both ends, and the database password never goes on a command line.
- **Directory walks that skip unreadable entries.** Each one I checked either feeds a display or a best-effort lookup, or has a stricter check behind it. For example, the promote's top-level `htdocs` comparison (`steps.rs:1791`) comes after a robocopy integrity check and before a full nested inventory, both of which fail closed. The MariaDB zip layout check refuses anything but exactly one expected folder.
- **Downloads.** The shared downloader sets a 30-second connect timeout, a 60-second per-read timeout, at most 10 redirects, and HTTPS-only where required. Cancel takes effect within a minute.
- **Size limits.** The htdocs reconcile limit (100,000 files, depth 12 by default) is checked in preflight (`htdocs_size`), not first discovered during the outage.
- **MariaDB series changes.** `mariadb-upgrade` runs on the rehearsal copy, after a component switch, and in the full upgrade after a series change. Downgrades are refused.
- **Shared folders in the full upgrade.** The differences report now covers changed and nested content in folders both trees have (`sendmail\sendmail.ini`, new mail under `MercuryMail\MAIL`), with `xampp-control.ini` and similar files listed for review. This closes the 2026-11-07 WIZ-N2 scenario.
- **MariaDB finalize, "discard newer writes".** Deleting a rolled-back copy that may hold newer writes needs a second, explicit confirmation ("Delete and discard" / "Keep it"). The backend still checks the typed path.
- **Diagnostics.** Registered secrets are redacted longest first, along with database-password environment values and `password=`/`token=`/`cookie`-style assignments. Arguments, SQL, HTTP bodies and settings aren't logged.
- **Accessibility of the main page.** `lang="en"`, a skip link, a visually hidden `h1`, every form input labelled, 57 live regions or `role="status"`/`role="alert"` elements, and native dialogs for confirmations.

## Suggested order of work

1. **Before publishing:** H1. Parts 1, 2 and 4 are message and check changes with tests. Part 3 can follow if time is short, as long as the refusal text stops saying "those keep your ports". Then M1, which is a build-script addition plus an MSI resource.
2. **When convenient:** L1, then L2.

H1, M1 and L1 change code or the bundle, so bump the version and rebuild with `scripts\build-gui-release.ps1` before the build you take to your VM run, as `CLAUDE.md` requires. When this report is accepted, point `docs/README.md` at it and move pass 7 to `archive/`.

## Remediation status (after the audit)

All four findings are fixed, and the version is bumped to **2.0.8**: `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json`, `package.json`, `package-lock.json` and `Cargo.lock` all say so. The fixes are committed (`735933b`), and 2.0.8 is built from `0952623`. The first build attempt failed at the new MSI check: msiexec can't open a path containing `..`, and the release folder's default is `scripts\..\release`. Nothing was published by that attempt. `0952623` normalises the path and adds a regression case, and the rebuild passed every check. `release-hashes.json` lists all five release files and records `"msi_payload_matches_exe": true`.

Verification: `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\` with a scratch `CARGO_TARGET_DIR`, passed every step.

- `cargo test --workspace`: 1,031 passed, 0 failed, 18 ignored (8 new tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- UI typecheck and build: clean.
- The new third-party notices check: current, with every license allowed.
- `npm audit`: 0 vulnerabilities. `cargo audit`: 0 vulnerabilities, the same 7 warnings.
- The packaging regression passed, including new MSI payload cases.
- The Playwright UI smoke test passed, including a new license-notices check.

Separately:

- The new MSI payload check, run against the shipped 2.0.7 MSI and `target\release\xampp-toolbox-gui.exe`, passes. Only Tauri's bundle-type marker (`UNK` → `MSI`) differs.
- The edited Inno script compiles with ISCC.

The built app and a real stack haven't been run.

| ID | Status | What changed |
| --- | --- | --- |
| H1 | Fixed | **Preflight** (`autopilot/preflight.rs`): a new blocking `standard_ports` check reads production's Apache `Listen` ports (including `httpd-ssl.conf`) and MariaDB port. Anything other than 80/443 and 3306 is refused before preparation, naming the ports and pointing to the component updates. The `test_ports` check now recognises 8080, 8443 or 3307 held by production itself, says so, and says not to stop the server. "Stop that program" now appears only for a listener that isn't this XAMPP's. The duplicated test-only copy of this logic now shares one function. **MariaDB update**: `PrepareOptions.rehearsal_port` is now optional. The GUI, and the CLI without `--rehearsal-port`, use 3307, or the first free port from 3308 when production uses 3307 (`choose_rehearsal_port`). The refusal messages no longer tell the user to stop their own server. **PHP update**: the test web server uses 8080, or the first free port from 8081 that production Apache doesn't use (`choose_test_port`). Its "in use" message now says the program isn't this XAMPP's Apache. The pre-stop refusal's "those keep your ports" is now true. **Docs**: README requirements and `OPERATOR.md` "Supported installs" describe the port rules. **Tests**: production MariaDB on 3307 and Apache on 8080 are named rather than reported as strangers; custom ports block preflight; ports are read from a fixture install's configs; the rehearsal port moves only when production holds 3307; the PHP test port moves only when production Apache holds 8080. |
| M1 | Fixed | **Generator**: `scripts/third-party-notices.mjs` writes `THIRD-PARTY-NOTICES.txt` (333 components, 213 distinct license texts). It covers every crate the Windows build links (from `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc`, normal and build dependencies only) and the npm production packages bundled into the UI. The output is deterministic, with no paths or dates. Identical texts are printed once. The 8 crates that ship no license file get the standard text from `scripts/license-texts/`. **Allow-list**: the generator refuses any license not on its allow-list, which does the job of `cargo deny`'s license check without a new tool. **Enforcement**: `check.ps1` and `build-gui-release.ps1` run it with `--check` and fail on a stale file. **Shipping**: the file is committed, bundled into the MSI (`bundle.resources`), copied to `release\` and recorded in `release-hashes.json`. **App**: the footer has an "Open-source licenses" button (`open_third_party_notices`) that opens the installed file, or says where to find it for the portable app. `docs/README.md` and `CLAUDE.md` say to regenerate it when a lockfile changes. |
| L1 | Fixed | **Sleep**: new `src-tauri/src/power.rs`. Every job's worker thread holds `KeepAwake` (`SetThreadExecutionState(ES_CONTINUOUS \| ES_SYSTEM_REQUIRED)`), and its drop clears the state again, including on a panic. **Shutdown**: the main window is subclassed. While a job runs, `WM_QUERYENDSESSION` is refused, and `ShutdownBlockReasonCreate` registers "XAMPP Toolbox is still working…" for Windows' shutdown screen. The reason is removed when the job ends, and blocked attempts are logged. **Docs**: `OPERATOR.md` covers sleep, restarts and forced restarts. **Tests**: only the end-session query is refused, and only during a job; the guard can be taken and released repeatedly. |
| L2 | Fixed | **MSI contents**: `build-gui-release.ps1` hash-checks the MSI copy, unpacks the MSI with an administrative install (`Expand-MsiPayload`), and fails unless its `xampp-toolbox-gui.exe` equals `target\release\xampp-toolbox-gui.exe` byte for byte, apart from Tauri's three-byte bundle-type marker (`Assert-SameBuildExceptBundleMarker` in `release-guards.ps1`). It also checks that the bundled notices match the repo's. `release-hashes.json` records `"msi_payload_matches_exe": true`. `packaging_regression.ps1` covers a match, a changed byte, an unpatched marker and a missing marker. **Inno**: exit codes 1602, 1618 and 1638 now get plain messages. |

**Also done:** pass 6 moved to `docs/archive/` with `git mv`, with its relative links fixed, and `CHRONO_REPLACEMENT_PLAN.md` points there. `docs/README.md` points at this report. `NEXT_SESSION.md` records the 2.0.8 state and what to check on the VM.

**Before the VM run:** commit, then build with `scripts\build-gui-release.ps1`. On the VM, set MariaDB to 3307 and Apache to 8080 and confirm: pre-flight refuses at once, naming both ports; the MariaDB rehearsal uses 3308; PHP's test server uses 8081. Then check "Open-source licenses" opens the installed file, and try a Windows restart during a long job (XAMPP Toolbox should be listed with its reason).
