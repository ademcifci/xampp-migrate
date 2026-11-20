# Production readiness audit, pass 3: XAMPP Toolbox 2.0.3

Date: 2026-11-20. Source: HEAD `9ad8f6a` (clean tree, branch `fix/audit-2026-11-20-medium-low`).

This is an independent third look. It reads the two earlier reports from today ([first pass](PRODUCTION-READINESS-AUDIT-2026-11-20.md), [pass 2](PRODUCTION-READINESS-AUDIT-2026-11-20-pass2.md)), re-checks which of their findings are still open at HEAD, reviews the commit that closed pass 2 (`9ad8f6a`), and reads some of the areas pass 2 listed as not covered. It does not repeat findings that were fixed.

## Verdict

**The application code is in good shape and I found no CRITICAL issue. The release is not ready to publish.** The blockers are about what is shipped and whether it was ever run on a real machine, not about defects in the Rust code. All three HIGH items were already raised earlier today and none has been acted on.

Severity is ranked for the intended use: one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator is out of scope. In scope: data loss, changes to the wrong target, a stack left broken or unrecoverable, a "success" message that is not true, hangs, exposure of local services to the network, and the integrity of what the app downloads and runs.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, or a safeguard weaker than it claims. |
| LOW | Hardening, hygiene or polish. |

## Summary

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 3 | H1, H2, H3 |
| MEDIUM | 3 | M1 (fixed after the audit), M2, M3 |
| LOW | 5 | L1 to L5 |

## Remediation status (after the audit)

All changes are uncommitted in the working tree. Verification: `cargo test --workspace` 1,011 passed, 0 failed, 18 ignored; `cargo clippy --workspace --all-targets` clean; `npm run build` and `npm run test:ui` pass. Not run: the real Tauri app or any VM scenario.

| ID | Status | What changed or what is needed |
| --- | --- | --- |
| H1 | Open | Needs a version bump, a commit and a rebuild with `scripts\build-gui-release.ps1`. Not done: a release build is yours to trigger, and the VM run (H3) has to follow it. Every change below is also absent from the shipped files until then. |
| H2 | Open | Needs your decision on the Inno Setup EXE. `CLAUDE.md`, the README and the build script still disagree. |
| H3 | Open | Needs a disposable VM. |
| M1 | Fixed | Follows stock XAMPP: open inside `htdocs`, this computer only outside it, with a "Let other devices on the network open this site" checkbox and CLI `--allow-network`. |
| M2 | Fixed | Finalize now reports what it confirmed (`FinalizeReport.server_check`, shown in the app and the CLI JSON): either the version it read, or that a MariaDB from this install answered but needed the root password, so the version and data were not checked. It still does not receive the password, so the check itself is no stronger. The wording now matches it. Tested in `the_finalize_check_says_what_it_confirmed`. |
| M3 | Deferred by decision (2026-11-20); see "Deferred: M3" below |  No SHA-256 source exists for XAMPP, and no GPG signatures. Checked 2026-11-20 against the raw `https://www.apachefriends.org/download.html`: it carries md5 and sha1 (in tooltip `title` attributes), but only for the installer `.exe` of the three newest releases (8.3.36, 8.4.27, 8.5.12 that day), not for the `.zip` this app downloads. SourceForge's per-file page also shows only SHA1 and MD5. So Apache Friends is an independent origin, but it cannot verify the app's file. The GUI field for an expected hash exists. |
| L1 | Fixed | A saved sites file with no `xampp_root` now restricts sites to this computer instead of opening them. An explicit old `lan` setting is still honoured. Test added. |
| L2 | Fixed | The 2.0.1 and 2.0.2 files moved to `release\archive\`. `release\xampp-toolbox.exe` stays: `installer\build-release.ps1` rewrites it on every build. |
| L3 | Fixed | Added `docs/README.md` naming the current documents and marking the dated ones as history. No file was moved, because other documents link to them by path. |
| L4 | Left as is | CI is manual-only by your earlier decision until release prep. The workflow file says how to restore the triggers. |
| L5 | Partly | `cargo audit --target-os windows` re-run today: 0 vulnerabilities and the same 7 informational warnings. The CSP still needs one launch of the built app, which I can't do here. |

## Deferred: M3 (first pin of a new XAMPP release is trust on first use)

**Decision (2026-11-20):** accepted as a known limit for now. No code or process change. Rated LOW in practice for one person updating their own machine over HTTPS. The "unverified first pin" note and the optional "Expected SHA-256" field in the GUI and CLI stay as the mitigation.

**Why it cannot be closed today:** XAMPP publishes no SHA-256 and no signatures. SourceForge shows only SHA1 and MD5, from the same host as the file. Apache Friends (`https://www.apachefriends.org/download.html`, an independent origin) lists md5 and sha1 in tooltip `title` attributes, but only for the installer `.exe` of the three newest releases, never for the `.zip` this app downloads.

**Pick it up when any of these becomes true:**
1. Apache Friends or SourceForge publishes a SHA-256 or a signature for the Windows `.zip` (check the download page and the SourceForge file pages again).
2. Apache Friends starts publishing hashes for the `.zip`, or the app is changed to download and unpack the installer `.exe` instead.
3. You decide to attest hashes yourself.

**Design ready to build for case 3:** a script reads the SourceForge RSS feed (as `src/release_discovery.rs` does), downloads each new `.zip` twice through different mirrors, computes SHA-256, cross-checks the feed MD5 and the SourceForge SHA1/MD5, refuses to record any disagreement, and writes `known-hashes.json` (version, file name, SHA-256, size, date, sources compared). The app embeds that file at build time and `src/release.rs` checks a first pin against it. A human reviews and commits each entry. Open choices: embed in the binary or read a file beside the exe (embed is safer), and whether the MariaDB, PHP and phpMyAdmin pins get the same treatment. This only moves the trust step from each user to you. It does not make the host's file verifiably genuine.

**Related fact:** the only built-in pinned hash is for XAMPP 8.2.12, which is no longer on the Apache Friends download page. Every current release goes through the first-pin path.

## Evidence gathered

| Check | Result |
| --- | --- |
| `cargo test --workspace` at HEAD | Pass. 1,007 tests passed, 0 failed, 18 ignored (the opt-in real-stack tests). |
| `cargo clippy --workspace --all-targets` at HEAD | Clean, 0 warnings. |
| Release files vs `release-hashes.json` | All four 2.0.3 artifacts on disk match their recorded SHA-256. The manifest says `dirty: false`, `commit: c5fa554`, generated 2026-11-17. |
| Release commit vs HEAD | HEAD is 5 commits and 37 files (about 1,100 lines added under `src`, `src-tauri` and `ui`) past the commit the manifest names. `Cargo.toml`, `package.json` and `tauri.conf.json` still say `2.0.3`. |
| Secrets and personal data in the tree | No credentials, `.env` files or catalog in `git ls-files` or in the history. Paths like `D:\xampp` appear only in test fixtures. The disposable-database credential is DPAPI-encrypted (`src/test_secret.rs`). |
| Webview surface | One `innerHTML` use, on a constant template (`ui/src/component-pages.ts:15`). Capabilities are `core:default`, `dialog:default`, `opener:default`. CSP is `default-src 'self'; script-src 'self'; style-src 'self'`. |
| Destructive deletes | Read the non-test `remove_dir_all` calls in `autopilot/cutover.rs`, `autopilot/executor.rs` and `carry_forward.rs`. Each is bounded: a renamed `xampp-toolbox-deleting-*` sibling, a scratch folder checked to sit under the work root, or a copy the tool just made. |

Not done: I did not launch the app, run `npm run test:ui`, or run any VM or real-install scenario. Production XAMPP was not touched. Tests and clippy ran in a scratch `CARGO_TARGET_DIR` so the repo's `target\` (the release build source) was not modified.

## HIGH

### H1. The shipped 2.0.3 files do not contain the current code, and the installer EXE's provenance is weaker than the others

- **Where:** `release-hashes.json`, `release\`, `Cargo.toml`, `src-tauri/tauri.conf.json`.
- **What:** The manifest names commit `c5fa554`. Since then 5 commits changed 37 files under `src`, `src-tauri` and `ui`. They include the process timeouts, the finalize probe, the rollback recovery, the vhost access change and the CSP change. The version number did not change, so two different programs would both be "2.0.3". Separately, `XAMPP-Toolbox-2.0.3-x64-setup.exe` was added to the manifest in the same commit as the Inno Setup script (`f3996d4`), but the manifest still says `commit: c5fa554, dirty: false`. The script did not exist at that commit, so that EXE was not produced by a clean build of the commit the manifest names. It wraps an MSI from an earlier build.
- **Why it matters:** A hash, a bug report or a VM test result cannot be tied to a build by version number. Anything qualified today qualifies code you are no longer shipping.
- **Fix:** Bump the version, then run only `scripts\build-gui-release.ps1` (no `-SkipTests`) from a clean tree so every artifact comes from one commit. Qualify that set (H3). Do not quote the old 2.0.3 hashes in release notes.

### H2. The repo still disagrees with itself about the exe installer

- **Where:** `CLAUDE.md` § "Recommending or testing an install", `README.md` (Installers paragraph), `installer/xampp-toolbox.iss`, `scripts/build-gui-release.ps1`.
- **What:** `CLAUDE.md` says the MSI is the only installer and that no self-extracting exe installer may be added without being asked. The build script, the README and the manifest ship an Inno Setup EXE. The README admits it "still needs VM installation and antivirus qualification". Defender quarantined the earlier NSIS exe on a clean VM on 2026-11-09. The Inno exe is unsigned and runs as administrator.
- **Why it matters:** If you chose the EXE, `CLAUDE.md` and the memory note are stale and will steer future sessions wrongly. If you did not, you may be about to publish the same kind of file that was already flagged. Nothing in the repo shows it was scanned.
- **Fix:** Decide. To keep it, scan it on a clean Defender VM before publishing and update `CLAUDE.md`. To drop it, remove the Inno step from the build script, the manifest and the README. The MSI is unaffected.

### H3. The VM qualification checklist is entirely unticked, and the newest code has never run on a real stack

- **Where:** `docs/PRODUCTION-LAUNCH-GATE.md` (every box under the release qualification checklist is `[ ]`), `src/platform.rs`, `src/mariadb_update/{prepare,switch}.rs`, `src/component_swap.rs`.
- **What:** The gate asks for supported-path VM runs, restore proof, interruption proof, preservation proof, scope-boundary proof and an install/uninstall check. None is recorded as done for any 2.x build. The real-stack tests are `#[ignore]`d. The timeout and finalize code written today uses `ping.exe` and `cmd.exe` as stand-ins in its tests.
- **Why it matters:** The product's job is to stop services, move a data directory and start a different MariaDB. Defender file locks, a service-managed MariaDB, an MSI upgrade over an older install and a stalled WMI repository only appear on a real machine. A failure here costs the user their stack, which is the worst outcome for this app.
- **Fix:** On a disposable VM with the rebuilt MSI: fresh install, upgrade from 1.x, uninstall, then one full MariaDB switch, finalize (with and without deleting the old folder) and rollback with services installed, plus one PHP and one phpMyAdmin update. Record the result next to `release-hashes.json`.

## MEDIUM

### M1. New local sites outside `htdocs` are now open to the network by default, which removes a protection they had before

**Status: fixed in the working tree (uncommitted), after this audit.** A new site now follows stock XAMPP: inside `htdocs` it is open to the network, and a folder outside it is this-computer-only until the operator ticks "Let other devices on the network open this site". The form sets the box from the folder and stops changing it once the user touches it. `AddOptions.local_only` is now `Option<bool>` (`None` follows the folder, via `default_local_only` in `src/local_sites/mod.rs`), and the CLI has `--local-only` and `--allow-network`. Saved sites keep the access they had, so no migration. Verified: `cargo test --workspace` 1,009 passed, 0 failed, 18 ignored; clippy clean; `npm run build` and `npm run test:ui` pass. Not verified: the checkbox behaviour in the real Tauri app. The optional dotfile deny below was not added. The finding text that follows is the original.

- **Where:** `src/local_sites/conf.rs:17-26` (`local_only` defaults to `false`) and `directory_block` (`Require all granted`, `AllowOverride All`), changed in `9ad8f6a`. UI text at `ui/index.html:633-636`.
- **What:** You chose to match stock XAMPP, and the checkbox and its hint explain it. Stock XAMPP serves `htdocs`, though. This tool lets you point a site at any folder, such as a project under `Documents`. Before `9ad8f6a`, a site outside `htdocs` got `Require local`. Now it is reachable by any device that can reach the PC, with `.htaccess` overrides on, and nothing blocks dotfiles. A `.git`, `.env` or backup file in that folder is downloadable by address.
- **Why it matters:** Bounded, because it needs an untrusted network and a sensitive file in the folder. But a user who adds a project folder is not thinking "publish this to the café wifi".
- **Fix:** Keep the open default for folders under `htdocs`. For a folder outside it, default the box to "only this computer", or show a one-line warning on save. Optionally add `RedirectMatch 404 /\.(git|env|svn)` or a `<FilesMatch "^\.">` deny to every managed block.

### M2. The finalize check can still pass when it has verified very little

- **Where:** `src/mariadb_update/switch.rs` (`probe_new_server`, `finalize`), reworked in `9ad8f6a`.
- **What:** An "Access denied" reply now also needs a MariaDB process running from the new install, which is better. Finalize still does not get the root password, and the version is not read. For a password-protected root, which is the usual case, finalize proves that a process from the new folder exists and the port answers. It does not prove that it is the intended version, or that it can read the migrated data.
- **Why it matters:** Finalize lets the user delete the old data folder, which is the only rollback copy. The UI wording should match the strength of the check.
- **Fix:** Pass the saved password to finalize, or read the version of the running `mariadbd.exe` from the file's version resource. Say in the confirm dialog which of "reachable", "right version" and "data readable" was actually checked.

### M3. First pin of a new XAMPP release is still trust on first use

- **Where:** `src/release_discovery.rs` (`pin_version`), `src/stage.rs` (hash check).
- **What:** The GUI now has an optional "Expected SHA-256" field, and the pin note says the hash was computed locally. Only the built-in 8.2.12 hash ships pinned. For any other release, the app pins whatever the host served, checked only against an MD5 from the same host.
- **Why it matters:** The attack needs a compromised mirror or a network position, so it is unlikely. The consequence, running a replaced XAMPP build with administrator rights, is serious.
- **Fix:** Ship known-good SHA-256 values for each release you test, in the repo, and offer them as the default expected value.

## LOW

### L1. Missing `xampp_root` in an old sites file leaves every site open

- **Where:** `src/local_sites/mod.rs:51-60` (`migrate_legacy_access` returns early without `xampp_root`) and `conf.rs:24-25` (`#[serde(default)]` is `false`).
- **Detail:** A state file with no `xampp_root` skips the migration, so the sites load as open, including ones that were local-only. Unlikely, since the app writes the field, but the failure direction is the less safe one. Default to `local_only: true` when the field or the root is missing.

### L2. Release folder holds an unhashed, unversioned `xampp-toolbox.exe`

- **Where:** `release\xampp-toolbox.exe`.
- **Detail:** The manifest covers only the four versioned 2.0.3 files. The unversioned file and the 2.0.1 and 2.0.2 builds sit beside them. Anyone zipping the folder can hand out a file with no recorded hash. Move older versions and the unversioned file out of `release\` when publishing.

### L3. About 50 documents under `docs\`, many with a stale status line

- **Where:** `docs\` (dated reviews, fix plans, handoffs) and `NEXT_SESSION.md`.
- **Detail:** The launch gate still says "Status 2026-11-07" and `CLAUDE.md` contradicts the README (H2). Someone arriving fresh cannot tell which document is current. Add a short `docs/README.md` that names the current audit, the current gate and the current release procedure, and move the rest under `docs/archive/`.

### L4. CI runs only by hand

- **Where:** `.github/workflows/ci.yml` (`workflow_dispatch` only).
- **Detail:** This is deliberate until release prep, so it is not a defect now. The build script runs the full local gate. Switch the `push` and `pull_request` triggers back on before accepting outside contributions or tagging a public release.

### L5. Dependency warnings and an unverified CSP

- **Where:** `cargo audit` output and `src-tauri/tauri.conf.json`.
- **Detail:** From pass 2: seven informational warnings, mostly Tauri's Linux-side dependencies, plus the direct `chrono` dependency. The tightened CSP (`style-src 'self'`) was checked only by static review and the mocked UI test. Launch the built app once and click every screen to confirm nothing is silently blocked. I did not run `cargo audit` again today.

## Checked and found sound

- **Production safety gates.** Writes and reads to a production folder need an explicit opt-in held in memory, and the GUI refuses mutations unless the saved XAMPP root matches the action's folder.
- **Credentials.** Production passwords reach client programs through a private temp file (`atomic_write_private`), not the command line. The disposable test database credential is DPAPI-encrypted. No credential is written to a manifest.
- **Local HTTPS.** The one-off certificate authority is limited by name constraints, its private key is never written to disk, and server certificates last 397 days. The trust store change is per user unless "all users" is chosen, and the removal path is documented.
- **Cleanup deletes.** Each non-test `remove_dir_all` is limited to a renamed set-aside folder, a checked scratch folder or a copy the tool made itself.
- **Local site file.** Folder paths with a double quote are refused, and `Indexes`, `ExecCGI` and `Includes` are removed from every managed site.
- **Update check.** HTTPS only, 15 s timeout, and it sends nothing about the machine.
- **Release script.** It refuses a dirty tree, compares the copied exe with the freshly built one, and records the commit in the manifest.
- **Webview.** There is no remote content, no shell or file plugin and no dynamic `innerHTML`, so I found no script-injection path from a database name or a file name.

## Review coverage limits

I read the build and release scripts, the installer script, the local-sites and local-HTTPS certificate code, the credential handling, and the deletion paths. I did not read `phpmyadmin_update/*`, `health.rs`, `verify.rs`, `config_diff.rs`, `php_update/test_instance.rs` or most of `ui/src/*.ts` in depth. I only searched them for risky patterns. The absence of findings there is weak evidence.

## Suggested order of work

1. **Before publishing:** decide H2, then bump the version and rebuild from a clean tree (H1), then run the VM qualification on that exact set (H3).
2. **Next update:** M1 (outside-`htdocs` default), M2 (finalize check strength), then M3 (known-good hashes).
3. **When convenient:** L1 to L5.
