# Production readiness audit, pass 5: XAMPP Toolbox 2.0.4

Date: 2026-11-20. Source: HEAD `90b6ee4` (clean working tree, branch `fix/audit-pass4-extractor-docs`).

Written for the app's owner. The stated use is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that is not true, exposure of local services to the network, and the integrity of what the app downloads and runs with administrator rights.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, or a safeguard weaker than it claims. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL issue found. Not ready to publish yet, and the reasons are about process, not code quality.** Of pass 4's three HIGH items, one is closed: the shipped files now match the code (version 2.0.4, built from a clean tree). Two remain open: the exe installer conflicts with your own rules, and nothing from 2.x has run on a real XAMPP stack.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 2 | H1, H2 |
| MEDIUM | 1 | M1 (fixed after the audit) |
| LOW | 5 | L1 to L5 |

## What I did, and what I did not

I did this audit by reading, not by running. **I did not build, run the app, run `cargo test`, `cargo clippy`, `npm audit` or `cargo audit`.** Test and dependency results below are quoted from pass 4 and were not rechecked. Production XAMPP at `D:\xampp` was not touched.

Checked directly:

- The five files in `release\` against `release-hashes.json` (SHA-256 recomputed, all four manifest entries match; `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.4.exe`).
- Version in `Cargo.toml`, `src-tauri/Cargo.toml`, `package.json` and `tauri.conf.json` (all 2.0.4), and the diff since the pass-4 commit (8 files, versions and hashes only, so no code changed after pass 4).
- Build scripts (`build-gui-release.ps1`, `build-release.ps1`, `build-inno-setup.ps1`, `xampp-toolbox.iss`), `tauri.conf.json` (CSP) and the capability file.
- Code read in context: the old-install deletion at finalize (`src/autopilot/cutover.rs`), the scratch-database reset (`src/autopilot/executor.rs`), the shared delete-and-rename helpers (`src/component_swap.rs`), carry-forward cleanup (`src/carry_forward.rs`), backup cleanup (`src/backup.rs`), elevation and the elevated relaunch (`src/elevation.rs`, `src-tauri/src/elevated_launch.rs`), local CA generation (`src/local_https/cert.rs`) and the update check (`src/update_check.rs`).
- A search of every non-test `remove_dir_all`, `remove_file` and `Command::new` call (about 90 sites), and of the UI for `innerHTML`, inline styles and `eval`.

Not read closely: `health.rs`, `verify.rs`, `config_diff.rs`, the cutover wizard steps (4,200 lines), most of `local_https/mod.rs` and `local_sites/mod.rs`, and the TypeScript UI. **No finding in those areas is not assurance.**

## HIGH

### H1. The exe installer contradicts the repo's installer rules, and was never scanned

- **Where:** `installer/xampp-toolbox.iss`, `installer/build-inno-setup.ps1`, `scripts/build-gui-release.ps1` (lines 70 to 80), `release\XAMPP-Toolbox-2.0.4-x64-setup.exe`, `release-hashes.json`, and `CLAUDE.md` ("Recommending or testing an install").
- **What:** `CLAUDE.md` says the MSI is the only installer and that no self-extracting exe installer is to be added without being asked. On 2026-11-09 Windows Defender quarantined the NSIS exe on a clean VM as `Behavior:Win32/DefenseEvasion.A!ml`. Commit `f3996d4` then added an Inno Setup exe that wraps the MSI. It is unsigned, self-extracting, runs elevated, and is built and hashed on every release. The `.iss` file's own header says it "bootstraps" the same MSI, so it adds nothing the MSI does not already do. Nothing in the repo shows it was scanned on a clean Defender VM.
- **What the README says:** `README.md` (lines 56, 89 and 93) already treats the Inno exe as a shipped artifact and states that it "still needs VM installation and antivirus qualification". So the conflict is between `CLAUDE.md` and the README, and the missing scan is a known gap, not a hidden one.
- **Why it matters:** A first-time user who downloads the exe and gets a virus warning will not try the MSI. If you did choose to ship it, `CLAUDE.md` is wrong and will mislead later sessions.
- **Fix:** Decide. To keep it: scan it on a clean VM with Defender on, then change `CLAUDE.md`. To drop it: remove the Inno step and the fourth artifact from `build-gui-release.ps1`, the manifest and the README. The MSI is unaffected either way. This is your decision, so I have changed nothing.
- **Status:** Open since pass 3 (H2) and pass 4 (H2).

### H2. The 2.x code has never run on a real XAMPP stack

- **Where:** `docs/PRODUCTION-LAUNCH-GATE.md`, "Release qualification checklist": all six boxes are unticked. The real-stack tests are `#[ignore]`d.
- **What:** The core job is to stop services, move a data directory and start a different MariaDB. The code is careful and journalled, and the deletion paths I read all check what they are about to remove (see "Checked and found sound"). But behaviour under Defender locks, a MariaDB installed as a Windows service, a slow InnoDB shutdown and an MSI upgrade over 1.x depends on a real machine.
- **Why it matters:** A failure here costs the user their running stack, the one outcome the tool exists to prevent. Recovery looks likely from the code. It has not been observed.
- **Fix:** On a disposable VM with the 2.0.4 MSI: fresh install, upgrade from 1.x, uninstall, one full MariaDB switch, finalize (with and without deleting the old folder), rollback with services installed, plus one PHP and one phpMyAdmin update. Record the result next to `release-hashes.json` and tick the boxes. The M1 fix changed code after the 2.0.4 files were built, so bump the version and rebuild first (see the remediation status below), then run the VM pass on that build.
- **Status:** Open since pass 3 (H3).

## MEDIUM

### M1. Finalize can delete the only rollback copy after a check that did not read the data

- **Where:** `src/mariadb_update/switch.rs`, `probe_new_server` and `finalize_checked`; `src/autopilot/cutover.rs` finalize (around lines 640 to 745).
- **What:** With a password on `root`, the finalize check passes when a MariaDB process runs from the new install and the port answers "Access denied". It does not read the version or a table. The result is reported honestly in `FinalizeReport.server_check`, so the message is true. But it authorises deleting the old folder, which is the only copy that restores the old server and its data together. The earlier gate inside the switch does check version, tables, log and logins, so the exposure is the gap between the switch and finalize.
- **Why it matters:** Bounded. A backup exists, and the delete is typed-confirmed. But the last check before an irreversible step is the weakest one.
- **Fix:** Let finalize take the password and compare `SELECT VERSION()` and a table count with the journal. Or put the exact `server_check` wording in the delete confirmation.
- **Status:** Fixed after this audit. See the remediation status below.

## LOW

### L1. `release\` holds files that are not in the manifest

- **Where:** `release\xampp-toolbox.exe` (same bytes as `xampp-toolbox-2.0.4.exe`, no manifest line) and `release\archive\` (2.0.1 to 2.0.3 MSIs and exes, including the 2.0.3 Inno exe; now moved, see below).
- **Detail:** Zipping the folder to publish ships old, superseded builds with no hashes. `installer\build-release.ps1` rewrites the unversioned exe on every build, so it cannot simply be deleted. Publish only the manifest's files, copied into a clean folder.

### L2. "Check for updates" is tied to one GitHub path (accepted)

- **Where:** `src/update_check.rs` lines 12 and 14.
- **Detail:** The owner and repo name are constants. A rename or move makes the check fail, and the error message already says that may be why, so it fails safely. Nothing is downloaded or run. Update the constant if the repo moves.

### L3. Dated documents still outnumber current ones

- **Where:** `docs/` (five audit reports from today plus `PASS6-*`), `NEXT_SESSION.md` (about 700 lines), and the stale "Status 2026-11-07" in the launch gate.
- **Detail:** `docs/README.md` names the current documents. Archive passes 2 to 4 once their findings are fixed, and refresh the status line in the launch gate.

### L4. CI runs only by hand (noted, deferred)

- **Where:** `.github/workflows/ci.yml`.
- **Detail:** Deliberate until release, per your note. Restore the `push` and `pull_request` triggers before tagging a public release or taking outside changes.

### L5. The tightened CSP and the real UI have not been run together (noted, do with H2)

- **Where:** `src-tauri/tauri.conf.json` (`style-src 'self'`), `ui-tests/smoke.mjs`.
- **Detail:** The UI smoke test drives a mocked backend in Chromium. I found no inline `style="` attributes or `eval` in `ui/src`, and one `innerHTML` on a constant template (`ui/src/component-pages.ts:15`), so the static risk is low. Launch the built MSI app once and click every screen with the dev tools console open, looking for blocked styles or scripts. Do this during the VM run for H2.

## Remediation status (after the audit)

Verification: `cargo test --workspace` 1,016 passed, 0 failed, 18 ignored; `cargo clippy --workspace --all-targets` clean; `tsc -p ui/tsconfig.json --noEmit` clean. Tests ran in a scratch `CARGO_TARGET_DIR`, so the repo's `target\` was not touched. The built app and the UI smoke test were not run.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed | `src/mariadb_update/switch.rs`: the switch now records the old server's table count in the journal (`baseline_table_count`, optional so older journals still load). `finalize` takes the root password, and before deleting the old folder reads `SELECT VERSION()` and counts tables with the switch's own query. It refuses when the new server holds fewer tables than the old one did, when the tables can't be counted, or when the typed password is refused; it reports the counts when they agree. More tables than before is normal. With no password the old weaker check remains and its message still says the data was not checked. The finalize page has a root password field (`ui/index.html`, `ui/src/mariadb-update.ts`), the Tauri command takes `password` and the CLI reads `XAMPP_TOOLBOX_DB_PASSWORD`. Four new or reworked unit tests. **Not tested against a real MariaDB**; that belongs to the H2 VM run. |
| L1 | Fixed | `release\archive\` moved to `release archive\` at the repo root, outside `release\`. `release\` now holds only the five current files. `release\xampp-toolbox.exe` stays because `installer\build-release.ps1` rewrites it on every build; it is still not in the manifest. |
| L2 | Accepted | Recorded as AR-2 in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md). No automatic updates are planned in the short term. |
| L3 | Fixed | Passes 1 to 4 moved to `docs/archive/` with `git mv`; `docs/README.md` and `ACCEPTED-RISKS.md` links updated. The launch gate has a current status line. |
| L4 | Noted | Recorded as AR-3 in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md). |
| L5 | Noted | Do it during the H2 VM run. |

**Release consequence:** the code changed after the 2.0.4 files were built, so `release-hashes.json` no longer describes the code in the repo. Bump the version and rebuild with `scripts\build-gui-release.ps1` before any VM run or publishing. Nothing here is committed.

## Accepted, not a finding

The first pin of a new XAMPP release is trust on first use. The owner deferred this on 2026-11-20 until a reliable hash source exists. See [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md) (AR-1). An earlier draft of this report rated it MEDIUM and listed it as M2; it is removed from the counts.

## Checked and found sound

- **Deleting the old install at finalize** (`src/autopilot/cutover.rs`). Requires the typed production root, refuses the same path, a nested path, an unverifiable relation and any overlap with the work folder, and refuses a folder that does not look like XAMPP. It renames the folder aside first, so a half-finished delete is plainly scrap, then closes the journal before deleting. If the delete fails, the message tells the user which folder to remove by hand.
- **Scratch database reset** (`src/autopilot/executor.rs`). It only clears `<work>\isolated-mariadb\data`, after stopping the test server, and checks the normalised path is inside the work folder first.
- **Failed backups.** A failed or cancelled backup directory is removed so it cannot become "latest", and the latest-backup pointer is cleared only when it names that directory.
- **Elevation.** The UAC relaunch passes the work folder and an allow-list of non-secret settings, filtered again at the point of use. The database password is only passed through the child's environment block, never the command line, and the CLI test confirms `--password` is rejected for storage repair. Changes to "your Windows account" refuse when the elevated account differs from the signed-in desktop account.
- **Database passwords.** Client tools read a short-lived defaults file or `MYSQL_PWD` set per child process, with the variable removed otherwise, and logged command lines replace the file path with a placeholder.
- **Local HTTPS.** The generated CA is path-length constrained (`Constrained(0)`), limited to cert-signing key usage, carries name constraints, and expires with the leaf certificate (397 days). The server certificate is `ExplicitNoCa` with the ServerAuth purpose only. A CA that is not constrained is rejected by the code that checks stored certificates.
- **Webview.** Capabilities are `core:default`, `dialog:default` and `opener:default`. There is no shell or file-system plugin. Release-page links must start with the project's GitHub releases URL.
- **Release scripts.** The build refuses a dirty tree and agent worktrees, runs the full test gate, and fails if the published copy differs from the compiled one. The manifest records the commit and `dirty: false`.

## Suggested order of work

1. **Before publishing:** decide H1. Run the VM qualification for H2 on the current 2.0.4 files, and click through every screen once (L5).
2. **Next update:** M1.
3. **When convenient:** L1 to L5.
