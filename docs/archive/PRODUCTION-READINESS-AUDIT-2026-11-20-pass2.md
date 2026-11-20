# Production readiness audit, pass 2: XAMPP Toolbox 2.0.3

Date: 2026-11-20. Source: HEAD `6b31023` on `fix/audit-2026-11-20-medium-low` (clean tree).

This is a second pass. It follows [PRODUCTION-READINESS-AUDIT-2026-11-20.md](PRODUCTION-READINESS-AUDIT-2026-11-20.md) and does not repeat it. Its job is to check the fixes that report's follow-up commit made (`04ca889`), which no one had reviewed yet. It also covers a few areas that report only skimmed.

## Verdict

**The code is in good shape. The release is not ready to publish as it stands.** I found no CRITICAL issues. The three HIGH items are about what is shipped and how it was qualified. None is a defect in the Rust code.

Severity is ranked for the intended use: one person with unrestricted access to their own machine, updating part or all of their XAMPP stack. Hostile local administrators are out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or wrong-target mutation in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, or a safeguard weaker than it claims. |
| LOW | Hardening, hygiene or polish. |

## Evidence gathered

| Check | Result |
| --- | --- |
| `cargo test --workspace` (run today at HEAD) | Pass. 906 unit tests plus every integration suite, 0 failed, 14 opt-in real-stack tests ignored. |
| `cargo clippy --workspace --all-targets` | Clean, 0 warnings. |
| `npm audit` | 0 vulnerabilities. |
| `cargo audit --target-os windows` | 0 vulnerabilities, 7 informational warnings. Same list as the first pass (`chrono`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib`, `rustix`). |
| Diff review of `04ca889` | Read the process, timeout, finalize, rollback, lock, vhost, pin and update-check changes. |
| Release artifacts vs source | Compared `release-hashes.json` (commit `c5fa554`) with HEAD. See H1. |

Not done: I did not launch the app, run `npm run test:ui`, or run any real-install or VM scenario. Production XAMPP was not touched.

## Remediation status (MEDIUM and LOW, after the fixes)

The HIGH items are untouched: they need a rebuild, a decision and a VM run. The changes below are uncommitted in the working tree.

Verification: `cargo test --workspace` 907 passed, 0 failed, 14 ignored. `cargo clippy --workspace --all-targets` is clean. `npm run build` and `npm run test:ui` pass. Not run: the real Tauri app, or any VM scenario.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed, then reversed by decision | Default flipped to match stock XAMPP: managed sites are open to the network (`Require all granted`), and a per-site "Only this computer can open this site" checkbox (`local_only`, CLI `--local-only`) restricts one to `Require local`. Saved sites keep the access they had: no field means open inside `htdocs` and this-computer-only outside it, and a state written by a build with the short-lived `lan` field maps to its opposite (`local_sites/mod.rs` `migrate_legacy_access`, with a test). `Indexes`, `ExecCGI` and `Includes` are still removed from every site. |
| M2 | Fixed | An "Access denied" reply now also requires a MariaDB process running from the new install (`switch.rs` `probe_new_server`). Finalize still does not receive the root password. |
| M3 | Fixed | `sc.exe`, `tasklist`, `httpd -t` (two places), `php -v`, the process listing in `isolate.rs` and the test instance's `mysqladmin shutdown` now go through `output_with_timeout` (30 s, 60 s for PowerShell and `mysqladmin`). |
| M4 | Fixed | An optional "Expected SHA-256" field next to both pin buttons (Autopilot and the staging page), passed to the existing command. Shipping known-good hashes for new releases still needs an independent source. |
| L1 | Fixed | New `platform::drain_pipe` and `collect_pipe`: after the child exits, the wait for its output is capped at 5 s. Used by `output_with_timeout` and `run_with_timeout`. |
| L2 | Fixed | The runs of spaces in the pin trust notes are gone. |
| L3 | Fixed | All six agent worktrees were clean and had no commits missing from HEAD. They were removed with `git worktree remove` (about 53 GB). The branches are kept. |
| L4 | Fixed | `release\` keeps versions 2.0.1, 2.0.2 and 2.0.3 plus the unversioned `xampp-toolbox.exe`. 179 older files were deleted (1.6 GB to 123 MB). |
| L5 | Fixed | The personal catalog was moved out of the source tree to `D:\dev\XAMPP-Upgrade\personal-data-archive\`. Nothing referenced it. Delete that folder when you no longer need it. |
| L6 | Fixed | A 404 from the update check now says the project may have moved to another repository. |
| L7 | Not changed | `chrono` is used in 57 files and in the saved journal formats, so replacing it risks in-flight rollback journals for a warning that is not a vulnerability. The CSP change still needs one launch of the built app, which I could not do. |

`vm-logs\` (part of L4) was left alone because you asked only about releases.

## HIGH

### H1. The published 2.0.3 artifacts do not contain the 2026-11-20 fixes

- **Where:** `release-hashes.json` (`"commit": "c5fa5546..."`, generated 2026-11-17), `release\`, `Cargo.toml` and `tauri.conf.json` (still `2.0.3`).
- **What:** Four commits sit after the build commit: `3c31b3c`, `f3996d4`, `04ca889`, `6b31023`. `04ca889` alone changes 33 files under `src`, `src-tauri` and `ui` (about 990 lines added). It includes the child-process timeouts, the datadir copy retry, the finalize probe, the crash-recovery rollback, the config encoding fallback, the `Require local` vhost default and the CSP change. The binaries in `release\` and the hashes in the manifest were built before all of that. The version number is unchanged.
- **Why it matters:** Anything tested, scanned or handed out under the name "2.0.3" today runs the older code. Two different binaries would share one version, so a bug report or a hash cannot be tied to a build by version alone. A VM qualification run on the existing files would also qualify code you are no longer shipping.
- **Fix:** Bump the version, rebuild only with `scripts\build-gui-release.ps1` (no `-SkipTests`), and make that rebuilt set the thing that gets qualified (H3). Keep the old 2.0.3 hashes out of any release notes.

### H2. An exe installer is shipped again, and the repo disagrees with itself about it

- **Where:** `installer/xampp-toolbox.iss`, `scripts/build-gui-release.ps1` (Inno step), `release-hashes.json`, `README.md` lines 56 and 93, `CLAUDE.md` § "Recommending or testing an install".
- **What:** `CLAUDE.md` says the MSI is the only installer, and not to add another self-extracting exe installer without being asked. The README, the build script and the manifest now treat the Inno Setup EXE as a normal release artifact. The README itself says the EXE "still needs VM installation and antivirus qualification". The 2026-11-09 Defender quarantine of the NSIS exe was the reason for the MSI-only rule.
- **Why it matters:** If the EXE was your decision, `CLAUDE.md` is stale and will mislead future sessions. If it was not, it brings back the antivirus false-positive risk that the MSI-only decision removed. Either way, the EXE has not been scanned on a clean Defender machine, and it asks for admin rights.
- **Fix:** Decide. If it stays, scan it on a clean Defender VM before publishing, then update `CLAUDE.md` and the memory note. If it goes, remove it from the build script, the manifest and the README. The MSI is unaffected either way.

### H3. None of the new timeout, kill and finalize logic has run against a real service-managed stack

- **Where:** `src/platform.rs` `output_with_timeout`, `src/mariadb_update/prepare.rs` `run_with_timeout`, `src/mariadb_update/switch.rs` finalize probe and `restore_set_aside`, `src/component_swap.rs`.
- **What:** These changes touch the part of the product that does the most damage when wrong: the MariaDB switch, rollback and finalize. The unit tests use `ping.exe` and `cmd.exe` as stand-ins, and the real-stack tests are `#[ignore]`d. The 11-20 follow-up says outright that no real-install or VM scenario was run. The earlier VM acceptance gate in `docs/PRODUCTION-LAUNCH-GATE.md` is also not recorded as passed for any 2.0.x build.
- **Why it matters:** Defender locks, a Windows-service MariaDB, MSI upgrade over an older install and a stalled WMI repository only show up on a real machine.
- **Fix:** On a disposable VM with the rebuilt MSI: fresh install, upgrade from 1.x, uninstall, and one complete MariaDB switch, finalize (with and without deleting the old folder) and rollback with services installed. Record the result beside `release-hashes.json`.

## MEDIUM

### M1. Existing local sites silently change behaviour the next time the vhost file is regenerated

- **Where:** `src/local_sites/conf.rs:57-69` (`directory_block`), `Site.lan` defaults to `false` (`conf.rs:22-25`).
- **What:** Sites saved before 2.0.3 load with `lan = false`. On the next add, edit or remove, every managed site is rewritten with `Require local` and without `Indexes`, `ExecCGI` or `Includes`. Nothing tells the user.
- **Scenario:** A site is reached from a phone, another PC, a VM or Docker, or a WSL2 shell. Those requests come from a non-loopback address and get a 403 after an unrelated edit. A project that relied on `Options +ExecCGI`, SSI or directory listing breaks the same way. I expect WSL2 NAT traffic to be refused by `Require local`, but I did not test that.
- **Fix:** Show a one-time notice listing sites that were network-reachable before, or preserve their old setting on first load. Mention WSL, VM and phone testing next to the checkbox.

### M2. The finalize safety probe is weaker than its message says

- **Where:** `src/mariadb_update/switch.rs:1436-1460` (`probe_new_server`); the entry point is `finalize()` at line 1425, which passes `None` as the password.
- **What:** Any reply containing "Access denied" counts as "the new server is running", and the version is not checked. Most production roots have a password, and finalize is never given one. So for those installs the check only proves that something answers on the port in `my.ini`. A different server, or an old MariaDB that was never stopped, would pass. The match is also on English client text.
- **Why it matters:** It is still better than the previous no-check behaviour, and rollback stays possible until the old folder is deleted. The gap is that the user is told the check protects them when, for most installs, it checks little.
- **Fix:** Pass the saved root password to finalize, or read the version from the service's `mariadbd.exe` file version when the login is denied. Say in the UI when only reachability was confirmed.

### M3. Several child processes still have no timeout

- **Where:** `sc.exe` (`src/services.rs` `request_service_state`, `run_sc`; `src/cutover_wizard/maintenance.rs` `run_sc`), `tasklist.exe` (`services.rs:402`), `httpd -t` (`cutover_wizard/steps.rs:1923`, `src/isolate.rs`), `php.exe -v` (`php_update/inventory.rs:219`), the test instance's `mysqladmin shutdown` (`mariadb_update/control.rs:283`).
- **Scenario:** A wedged service manager or antivirus hold makes one of these block. Several run inside `jobs::uncancellable`, so the Cancel button does nothing. `tasklist` runs in the cold-copy guard.
- **Mitigation present:** The first pass fixed the WMI, PowerShell and `mysql` probes. These are the rest. They are far less likely to hang.
- **Fix:** Route them through `platform::output_with_timeout`. Keep `sc stop/start` calls short (about 30 s), since the wait loops already handle slow service transitions.

### M4. A first pin of a new XAMPP release is still trust-on-first-use

- **Where:** `src/release_discovery.rs:156-300`.
- **What:** Carried over from the first pass. The app now says plainly that a first pin is unverified, and the CLI and Tauri command accept `--expected-sha256`. The GUI has no field for it, and no hashes for new releases ship with the app, so GUI users can only pin whatever the host served.
- **Fix:** Add an optional hash field to the pin dialog. Ship known-good hashes for each XAMPP release you test.

## LOW

### L1. A grandchild process holding a pipe can defeat the new timeout

- **Where:** `src/platform.rs:140-143`, `src/mariadb_update/prepare.rs` (`run_with_timeout`).
- **Detail:** After the child exits normally, the code joins the reader threads. If a grandchild inherited the pipe and is still running, `join` waits for it. The kill path is not affected. Unlikely for `mysql`, `mysqldump` and PowerShell. A bounded wait on the readers would close it.

### L2. The pin trust notes contain long runs of spaces

- **Where:** `src/release_discovery.rs:137` and the strings at lines 143-150, 163-165.
- **Detail:** A line continuation was lost, so the text the user reads has about 17 spaces in the middle of sentences. It is cosmetic, and the first line is the one most users will see.

### L3. 53 GB of agent worktrees sit inside the project folder

- **Where:** `xampp-migrate\.claude\worktrees\` (six full copies, with their own `target\` folders).
- **Detail:** The folder is gitignored and the release script refuses to build from it. It still costs 53 GB and makes folder-wide searches and IDE indexing slow and noisy. Remove the worktrees you no longer need with `git worktree remove`.

### L4. Local release and log clutter

- **Where:** `release\` (190 files, 1.6 GB, including old NSIS `-setup.exe` files and 1.0.x to 0.5.0 builds), `vm-logs\` (240 MB, contains paths and user names).
- **Detail:** Carried over from the first pass (L16). Keep only the current version's four artifacts so the wrong file is not picked up by mistake. `vm-logs\` is gitignored, so it only matters if the folder is shared or zipped.

### L5. The personal rollout catalog is still on disk

- **Where:** `src/wordpress-rollout-catalog.default.json`.
- **Detail:** Carried over from the first pass (L15). Gitignored and not embedded in the binary (no `include_str!` of that file). Delete or sanitize it before anyone receives the source tree as a zip.

### L6. Update check is tied to one repository name

- **Where:** `src/update_check.rs:10-13`.
- **Detail:** The URL hard-codes `ademcifci/xampp-migrate`. Renaming or moving the repository makes "Check for updates" fail with a generic network error. Failing closed here is correct, but the error does not say the repository moved.

### L7. Dependency warnings and an unverified CSP change

- **Where:** `cargo audit` output and `src-tauri/tauri.conf.json`.
- **Detail:**
  - The 7 warnings are informational and mostly come from Tauri's Linux-side dependencies. `chrono` is the one direct dependency, and the first pass left replacing it as your decision.
  - The tightened CSP (`style-src 'self'`, `withGlobalTauri: false`) was checked by static review and the mocked UI test only. Launch the built app once and click through every screen to confirm nothing is silently blocked.

## Checked and found sound

- **New process helpers.** `output_with_timeout` drains both pipes on threads, honours cancel, and `jobs::uncancellable` sections correctly ignore cancel. Its `TimedOut` and `Interrupted` kinds are distinct.
- **`OwnedProcess::stop`.** An identity-query failure now propagates as an error instead of reporting success, and the "exited in the meantime" case (error 87) is handled.
- **Crash-safe finalize.** `restore_set_aside` only acts when the retained folder is missing and exactly one hex-named sibling matches, and it runs before every rollback source check.
- **Lock file.** A brand-new empty lock counts as live for 5 s, and an older empty one counts as stale. Both cases have a test.
- **Metadata reads.** `read_text_limited` caps the body at 8 MiB and rejects non-UTF-8.
- **Local sites.** `apache_quoted_path` rejects `"`. `Require all granted` appears only when `lan` is set. The default no longer grants `Indexes`, `ExecCGI` or `Includes`.
- **Settings.** Production opt-ins are held in memory only, even if the file is edited. A corrupt settings file is moved aside, never overwritten. The GUI refuses mutations unless the saved XAMPP root matches the action's folder.
- **Update check.** It sends nothing about the machine, is HTTPS only with a 15 s timeout, and opens only URLs under the project's release page prefix.

## Review coverage limits

Absence of findings is weak evidence in these areas, which I did not read in depth: `phpmyadmin_update/*`, `carry_forward.rs`, `autopilot/*`, `php_update/{prepare,test_instance}.rs`, `local_https/*`, `health.rs`, `verify.rs`, `config_diff.rs`, most of `ui/src/*.ts`, and the PowerShell and shell scripts in the parent `XAMPP-Upgrade` folder (the historical cutover scripts and the Lightsail migration scripts, which are not part of this app).

## Suggested order of work

1. **Before publishing:** H2 (installer decision), then bump the version and rebuild (H1), then run the VM qualification on that rebuilt set (H3).
2. **Next update:** M1 (notice for existing sites), M2 (finalize probe), M3 (remaining timeouts).
3. **When convenient:** M4, then L1 to L7.
