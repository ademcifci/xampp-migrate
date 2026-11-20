# Production readiness audit, pass 4: XAMPP Toolbox 2.0.3

Date: 2026-11-20. Source: HEAD `e7f026b` (clean tree, branch `fix/audit-pass2-medium-low`).

This is an independent audit, written without relying on the earlier reports' conclusions. I read the code and checked the shipped files myself, then compared with the three reports from today ([first](PRODUCTION-READINESS-AUDIT-2026-11-20.md), [pass 2](PRODUCTION-READINESS-AUDIT-2026-11-20-pass2.md), [pass 3](PRODUCTION-READINESS-AUDIT-2026-11-20-pass3.md)). Where I reach the same finding, I say so and give what I verified.

## Verdict

**No CRITICAL issue found. The code is mature and defensive. The release is not ready to publish, for three reasons that are not about code quality: the shipped binaries are not the current code, the installer policy contradicts itself, and nothing from the 2.x line has been run on a real XAMPP stack.**

Severity is ranked for the stated use: one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator is out of scope. In scope are data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that is not true, exposure of local services to the network, and the integrity of what the app downloads and then runs with administrator rights.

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
| MEDIUM | 2 | M1, M2 |
| LOW | 6 | L1 to L6 |

## Evidence

| Check | Result |
| --- | --- |
| Shipped files vs `release-hashes.json` | I hashed the five files in `release\`. All four versioned 2.0.3 artifacts match the manifest. `release\xampp-toolbox.exe` has the same hash as `xampp-toolbox-2.0.3.exe` and is not listed on its own. |
| Manifest commit vs HEAD | Manifest says commit `c5fa554`, `dirty: false`, generated 2026-11-17. HEAD is 6 commits later, with 37 files changed under `src`, `src-tauri` and `ui` (1,238 lines added, 190 removed). Version is still 2.0.3 in `Cargo.toml`, `package.json` and `tauri.conf.json`. |
| Launch gate checklist | `docs/PRODUCTION-LAUNCH-GATE.md` lines 94 to 99: all six release-qualification boxes are unticked. The eight package boxes above them are ticked and each means code plus local tests, not a VM run. |
| Dependency audits | `npm audit --omit=dev` reports 0 vulnerabilities. I did not run `cargo audit` myself; pass 3 recorded 0 vulnerabilities and 7 informational warnings for the Windows target on the same lockfile (unchanged since 2026-11-17). |
| `cargo test --workspace` | Pass at HEAD `e7f026b`: 1,011 passed, 0 failed, 18 ignored (the opt-in real-stack tests), exit code 0. I did not run `cargo clippy`. |
| Webview | One `innerHTML` use, on a constant template (`ui/src/component-pages.ts:15`). Capability set is `core:default`, `dialog:default`, `opener:default`. CSP is `default-src 'self'; script-src 'self'; style-src 'self'`. |

Not done: I did not launch the app, run `npm run test:ui`, or run any VM or real-install scenario. Production XAMPP at `D:\xampp` was not touched. Tests ran in a scratch `CARGO_TARGET_DIR` so the repo's `target\` (the release build source) was not modified.

## HIGH

### H1. The shipped 2.0.3 files are not the current code

- **Where:** `release-hashes.json`, `release\`, the three version files.
- **What:** The files on disk match the manifest, so they are intact. But they were built from `c5fa554`, and 6 commits have changed 37 source files since. The changes include process timeouts, the finalize probe, rollback recovery, the vhost access change and the CSP. Two different programs would both report "2.0.3". The Inno Setup EXE was added to the manifest after the build commit (`f3996d4`), so it was not produced from a clean build of the commit the manifest names; the manifest does record the MSI hash it wraps.
- **Why it matters:** A hash, a bug report or a VM result cannot be tied to a build by version number. Anything qualified against the old files says nothing about the code now in the repo.
- **Fix:** Bump the version, then run only `scripts\build-gui-release.ps1` (no `-SkipTests`) from a clean tree. Qualify that set (H3). Do not publish the current 2.0.3 hashes.
- **Same as:** pass 3 H1. Still open.

### H2. The repo contradicts itself about the exe installer

- **Where:** `CLAUDE.md` ("Recommending or testing an install"), your note that the MSI is the only installer, `release\XAMPP-Toolbox-2.0.3-x64-setup.exe`, `installer\xampp-toolbox.iss`, `release-hashes.json`.
- **What:** The rules say the MSI is the only installer and that no self-extracting exe installer may be added without being asked. An Inno Setup exe is built, hashed and sitting in `release\`. Defender quarantined the earlier NSIS exe on a clean VM on 2026-11-09. This exe is also unsigned, self-extracting and runs elevated, and nothing in the repo shows it was scanned on a clean Defender VM.
- **Why it matters:** If you chose the exe, the rules are stale and will mislead later sessions. If you did not, you may publish the same kind of file that was already flagged, and a flagged installer is what a first-time user sees.
- **Fix:** Decide. Keep it: scan on a clean VM, then update `CLAUDE.md`. Drop it: remove the Inno step from the build script, the manifest and the README. The MSI is unaffected either way.
- **Same as:** pass 3 H2. Still open.

### H3. The 2.x code has never run on a real XAMPP stack

- **Where:** `docs/PRODUCTION-LAUNCH-GATE.md` lines 94 to 99; the real-stack tests are `#[ignore]`d.
- **What:** The app's core job is to stop services, move a data directory and start a different MariaDB (`src/mariadb_update/switch.rs`, `run_switch`). The logic is careful and journalled, but its behaviour on a real machine depends on things tests cannot supply: Defender holding locks during the folder rename, a MariaDB installed as a Windows service, a long InnoDB shutdown, an MSI upgrade over an older install, and a slow WMI query.
- **Why it matters:** A failure here costs the user their running stack, the one outcome this tool exists to prevent. The rename steps are retried and journalled, which makes recovery likely, but "likely" has not been observed.
- **Fix:** On a disposable VM with the rebuilt MSI: fresh install, upgrade from 1.x, uninstall, then one full MariaDB switch, finalize (with and without deleting the old folder) and rollback with services installed, plus one PHP and one phpMyAdmin update. Record the outcome next to `release-hashes.json` and tick the boxes.
- **Same as:** pass 3 H3. Still open.

## MEDIUM

### M1. Finalize can delete the only rollback copy after a check that did not look at the data

- **Where:** `src/mariadb_update/switch.rs`, `probe_new_server` and `finalize_checked` (lines ~1445 and ~1495).
- **What:** `finalize` calls the probe with no root password. With a password-protected root, which is the normal case, the check passes if some MariaDB process runs from the new install and the port answers "Access denied". It does not read the version or touch any table. The result is now reported honestly in `FinalizeReport.server_check`, so this is no longer a misleading message. But what it authorises is deleting `mysql_previous_*`, the only copy of the pre-upgrade server and data. The earlier gate (the switch's own step 8) did check version, tables, log and site logins, so the exposure is the time between the switch and finalize: a crash, a corruption or a manual change made in that window is not re-checked.
- **Why it matters:** Bounded. The switch already verified the new server, and a backup directory also exists. But the old folder is the only copy that restores the old server and data together, and the final check is the weakest one in the chain.
- **Fix:** Let finalize take the password (it already takes a typed path) and run `SELECT VERSION()` plus a table count compared with the journal's baseline. Or show the exact wording of `server_check` in the delete confirmation so the user sees that data was not checked.
- **Same as:** pass 3 M2, with the wording part fixed.

### M2. The XAMPP download has weaker verification than every other component

- **Where:** `src/release_discovery.rs` (`pin_version_expecting`), `src/stage.rs` (hash check at line ~220).
- **What:** MariaDB, PHP and phpMyAdmin all require two independent sources to publish the same SHA-256 before the app will pin a file (`mariadb_update/release.rs`, `php_update/release.rs`, `phpmyadmin_update/artifact.rs`). XAMPP publishes no SHA-256, so its first pin trusts the file as downloaded, checked only against an MD5 served by the same host. The one built-in pinned hash is for XAMPP 8.2.12, which is no longer on the download page.
- **Why it matters:** The app extracts this archive and runs it as administrator. The attack needs a compromised mirror or network position, so it is unlikely, and you accepted this on 2026-11-20 as trust on first use. I rate it MEDIUM rather than LOW because the consequence is code execution with elevated rights and the same app already treats every other component more strictly. It does not block a release.
- **Fix:** As you recorded in pass 3: ship attested hashes for the releases you have tested, or change the source when Apache Friends publishes one. Until then, keep the "Unverified first pin" note and the optional expected-hash field visible.
- **Same as:** pass 3 M3 (deferred by decision).

## LOW

### L1. The shared ZIP extractor is more permissive than the phpMyAdmin one

- **Where:** `src/stage.rs`, `extract_zip` (line ~491), used for XAMPP, PHP and MariaDB. Compare `phpmyadmin_update/artifact.rs`, `check_zip_layout`.
- **Detail:** `extract_zip` rejects absolute paths, `..` and anything that resolves outside the destination, and checks the declared entry count and total size. It does not reject alternate data stream names (`name:stream`), Windows device names, trailing dots or spaces, or symlink-mode entries, all of which the phpMyAdmin check does. It also trusts each entry's declared size and does not cap the bytes it actually writes. Every archive is checked against a SHA-256 before it is extracted, so the practical risk is a malicious file that was already pinned. Share the stricter name checks and count bytes during extraction.

### L2. `release\` holds an unlisted file and a 7 GB tool cache sits in the repo folder

- **Where:** `release\xampp-toolbox.exe`, `.local-work\` (7.3 GB), `vm-logs\` (240 MB).
- **Detail:** The unversioned exe duplicates `xampp-toolbox-2.0.3.exe` and has no manifest line of its own. Anyone who zips the folder distributes it. `.local-work\` (a copy of the Rust advisory database and scratch work) and `vm-logs\` are git-ignored, so they do not leak through git, but `vm-logs\` holds paths and user names and would go out with a folder copy. Publish from a clean folder and keep only manifest files in `release\`.

### L3. Documentation volume hides what is current

- **Where:** `docs\` (about 50 dated reviews and plans), `NEXT_SESSION.md` (110 KB).
- **Detail:** `docs/README.md` now names the current documents, which helps. Status lines inside the old files are stale (the launch gate still reads "Status 2026-11-07"). Move the dated files to `docs/archive/` once nothing links to them by path.

### L4. CI runs only by hand

- **Where:** `.github/workflows/ci.yml`.
- **Detail:** Deliberate until release prep, so not a defect today. Restore the `push` and `pull_request` triggers before tagging a public release or accepting outside changes.

### L5. The tightened CSP and the real UI were never exercised together

- **Where:** `src-tauri/tauri.conf.json`, `ui-tests/smoke.mjs`.
- **Detail:** The UI smoke test drives a mocked backend in Chromium. The CSP (`style-src 'self'`) was reviewed statically. Launch the built Tauri app once and click every screen, watching for blocked styles or scripts. Cargo audit also reports informational warnings (unmaintained transitive crates, mostly Tauri's Linux dependencies), which do not affect a Windows-only build.

### L6. Optional hardening: `htdocs` sites are open to the network, as in stock XAMPP

- **Where:** `src/local_sites/mod.rs` (`default_local_only`), `src/local_sites/conf.rs`.
- **Detail:** Not a defect. A site inside `htdocs` is open to other devices by design, matching stock XAMPP, and the outside-`htdocs` default and the "Let other devices on the network open this site" box are documented in `docs/README.md`. Stock XAMPP also serves `.env` and `.git` by name, so this is the behaviour users expect. If you ever want to go beyond stock, one `<FilesMatch "^\.(git|env|svn)">` deny rule per managed block would close it. Optional.

## Remediation status (after the audit)

Changes are uncommitted in the working tree. Verification: `cargo test --workspace` 1,014 passed, 0 failed, 18 ignored (three new tests); `cargo clippy --workspace --all-targets` clean. The built app was not run.

| ID | Status | What changed |
| --- | --- | --- |
| L1 | Fixed | `src/stage.rs`: `extract_zip` now refuses the names the phpMyAdmin check refuses (data streams, device names, trailing dot or space, forbidden characters, empty or dot parts) through `zip_entry_name_problem`, and stops at one byte past an entry's declared size or past the archive's declared total. Symlink-mode entries are still written as plain files, never as links, because the phpMyAdmin baseline archives contain a few on purpose. Checked against a real XAMPP 8.2.0 zip (20,434 entries) and five MariaDB zips: none would be refused. The size cap has no test of its own, because the zip writer can't produce an entry that lies about its size. |
| L2 | Fixed | Moved, not deleted, to `D:\dev\XAMPP-Upgrade\xampp-migrate-scratch\`: the MariaDB and install test folders, debug symbols, the npm cache, the advisory database and the downloaded XAMPP zip. The repo folder went from about 7.5 GB to about 0.6 GB (without `node_modules`, `target` and `.git`). Logs, screenshots and review evidence stay in `.local-work\`. `release\xampp-toolbox.exe` stays because `installer\build-release.ps1` rewrites it on every build. Delete the scratch folder when you no longer need it. |
| L3 | Fixed | 34 dated files and evidence folders moved to `docs/archive/` with `git mv`. Every relative link and `docs/...` mention was rewritten, and no link dangles. The three probe crates' relative paths were adjusted. `docs/README.md` points at the archive. `PASS6-*` stay in `docs/` because the launch gate names them as its source ledger. |

## Checked and found sound

- **Download integrity (MariaDB, PHP, phpMyAdmin).** Each requires two independent HTTPS sources to agree on a SHA-256 before pinning, re-checks it before every use, and refuses HTTP. Downloads go to a `.part` file, are capped at 1 GiB, time out per read and honour Cancel.
- **MariaDB switch.** Journalled at every step. The old folder is renamed, never overwritten, and rollback restores it. The data copy is verified against a snapshot while stopped. The new server must report the right version, keep every table, show no new log errors and keep every site login that worked before. Pages that loaded before must still load. Failure before the swap always undoes the stop.
- **Process control.** Processes are stopped by recorded identity (PID, image path and start time), re-checked while holding the process handle, so a reused PID cannot be killed by mistake. No stop-by-name.
- **Elevation.** The UAC relaunch passes only a work folder and an allow-listed set of three non-secret settings. Production-write flags and the database password are deliberately not relayable, and arguments are quoted correctly.
- **Hosts file.** The app owns one marked block, preserves the file's encoding, refuses ambiguous encodings, a damaged block or a read-only file, and will not take a name another owner already maps.
- **Webview.** No remote content, no shell or file plugin, no dynamic `innerHTML`. I found no path from a database or file name into script.
- **Secrets.** No credentials or `.env` files are tracked. Release artifacts, `.local-work`, `vm-logs` and personal catalogs are git-ignored.

## Review coverage limits

I read in full or in large part: the download and extraction code, the MariaDB, PHP and phpMyAdmin release trust code, `run_switch` and `finalize`, the elevation helper, hosts handling, release artifacts and manifest. I only searched, without reading closely: `health.rs`, `verify.rs`, `config_diff.rs`, `php_update/test_instance.rs`, `local_https/*`, the cutover wizard and most of `ui/src/*.ts`. The 116,000 lines of Rust, TypeScript and tests cannot be read in one pass, so the lack of findings in those areas is weak evidence, not assurance.

## Suggested order of work

1. **Before publishing:** decide H2, bump the version and rebuild from a clean tree (H1), then run the VM qualification on exactly that set (H3).
2. **Next update:** M1 (finalize checks the data), then M2 when a hash source exists.
3. **When convenient:** L1 to L6.
