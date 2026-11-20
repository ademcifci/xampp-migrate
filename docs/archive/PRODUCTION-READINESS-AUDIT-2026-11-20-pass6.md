# Production readiness audit, pass 6: XAMPP Toolbox 2.0.5

Date: 2026-11-20. Source: HEAD `f72c56e` (clean working tree, branch `fix/audit-pass4-extractor-docs`). The release files were built from `e38bbd6`. The only change since then is the hash record.

Written for the app's owner. The stated use is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator is out of scope. In scope: data loss, a change to the wrong target, a stack left broken or unrecoverable, a "success" message that is not true, exposure of local services to the network, and the integrity of what the app downloads and runs with administrator rights.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, or a safeguard weaker than it claims. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL issue found. One HIGH item remains, and it is a decision for you, not a code defect.** The code is in better shape than the process around it: tests, lint and dependency checks are clean, and the shipped files match the manifest. The one open release question is the Inno Setup exe.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 1 | H1 (decided: keep; see remediation status) |
| MEDIUM | 1 | M1 |
| LOW | 5 | L1 to L5 |

## Scope

**Left out on purpose.** Testing on a disposable VM (install, upgrade, a real MariaDB switch, rollback, antivirus scan, clicking through the UI) is yours to do, and I have not raised it as a finding. Where a finding below needs that kind of run to confirm, it says so in one clause. Items in [ACCEPTED-RISKS.md](../ACCEPTED-RISKS.md) (AR-1 first-pin trust, AR-2 update check tied to one repo, AR-3 manual-only CI) are not findings. Not signing releases is also a standing decision and is not raised.

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` inside this session's scratchpad, so the repo's `target\` and `D:\xampp` were not touched.

- `cargo test --workspace`: 1,016 passed, 0 failed, 18 ignored (the ignored ones are the real-stack tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm audit --audit-level=moderate`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, 7 warnings. `cargo tree` for the Windows target shows only one of those seven crates ships, `chrono` (see L3). The rest are Linux-only GTK and D-Bus crates.
- SHA-256 of the five files in `release\`, recomputed and compared with `release-hashes.json`: all four manifest entries match. `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.5.exe`. `release-hashes.json` says `dirty: false`.
- `git diff e38bbd6 HEAD` is `release-hashes.json` only, so no code changed after the build.
- Built `dist\index.html` has no inline `<style>` or `<script>` (matters for the `style-src 'self'` CSP).

**Checked by reading** (areas pass 5 said it had not read closely are marked *new*):

- *new*: `health.rs` (probe client, redirect following, body search), `safety_io.rs` (path identity, atomic replace, lock retry), the hosts-file reader and writer, the Apache site config generator and its access rules, `jobs.rs` (downloader, cancellation, close guard), `release_discovery.rs` (feed parser), the wizard's lock handling, and a search of the whole wizard for deletes (the only non-test deletes are lock files).
- *new*: Tauri command layer shape and settings handling, the Inno script and the release script's artifact handling, and the docs index.
- Re-read for this pass: the MariaDB switch (`mariadb_update/switch.rs`) and the PHP switch (`php_update/switch.rs`), start to finish.

**Not read closely.** `verify.rs`, `config_diff.rs`, `carry_forward.rs`, most of `cutover_wizard/steps.rs` (4,200 lines), most of `local_https/mod.rs`, `ui/src/*.ts` and `ui/index.html` beyond a search for risky patterns. **No finding in those areas is not assurance.**

## HIGH

### H1. The Inno Setup exe is still shipped and still contradicts your installer rule

- **Where:** `installer/xampp-toolbox.iss`, `scripts/build-gui-release.ps1` (lines 70 to 95), `release-hashes.json` (fourth artifact), `release\XAMPP-Toolbox-2.0.5-x64-setup.exe`, against `CLAUDE.md` ("Recommending or testing an install") and your saved rule that the MSI is the only installer.
- **What:** `CLAUDE.md` says the MSI is the only installer and that no self-extracting exe installer is to be added without being asked. The reason on record is that a correctly built NSIS exe was quarantined by Defender on a clean VM (2026-11-09). 2.0.5 still builds, hashes and ships an unsigned, self-extracting Inno exe that runs elevated and extracts the same MSI to a temp folder. `README.md` (lines 56, 89 and 93) treats it as a normal release artifact. So the repo's rules disagree with each other, and anyone following `CLAUDE.md` will be surprised by a fourth artifact.
- **Why it matters:** A first-time user who downloads the exe, gets a Defender or SmartScreen block, and sees "Windows Installer" in the story will not try the MSI. The exe adds nothing the MSI does not do (the `.iss` header says so), so it adds risk without adding a capability.
- **Fix:** Decide, then make the repo say one thing. To drop it: remove the Inno step and the fourth artifact from `build-gui-release.ps1`, the manifest and the README, and delete `installer\*.iss` and `build-inno-setup.ps1`. To keep it: change `CLAUDE.md` and the README to say the exe is a supported installer, and decide whether its antivirus result gates the release. I have changed nothing.
- **Status:** Open since pass 3 (H2), pass 4 (H2) and pass 5 (H1).

## MEDIUM

### M1. A panic past the point of no return skips the rollback the code promises

- **Where:** `src/jobs.rs` (`uncancellable`, lines 131 to 143), `src/mariadb_update/switch.rs` (`run_switch`, the `uncancellable` block from "Stopping MariaDB" to the final checks) and `src/php_update/switch.rs` (the block from `control.stop()` to the page check). There is no `catch_unwind` around either block and no `panic = "abort"` or unwinding handler in the build (`grep` finds `catch_unwind` only in `local_config.rs` tests).
- **What:** Both switches stop a service, move folders, then run steps that can fail. Every `Err` goes to `rollback_journal`. A panic does not: the thread unwinds, the `Exit` guard resets the cancellation counters, and the job returns "task panicked" to the UI. MariaDB or Apache stays stopped, the journal stays at its last step, and the automatic rollback never runs. The code's own comment in the PHP switch says "the switch runs to the end or rolls back".
- **What I did not find:** a panic that can actually be triggered. Neither switch file appears among the files with the most non-test `unwrap`/`expect` calls (`isolate.rs` leads with 12), and I read both switch functions without seeing one, but I did not trace every function they call. This is a gap in a safeguard, not a reproduced failure.
- **Why it matters:** Bounded. The journal survives, the recovery page reads it, and the window cannot be closed during a job (`src-tauri/src/lib.rs:48`). The cost of a panic is a stack that stays down until the person finds the recovery screen, in the one situation where the app should have put things back itself.
- **Fix:** Wrap each of the two `uncancellable` closures in `std::panic::catch_unwind(AssertUnwindSafe(...))` and turn a caught panic into the same `Err` the rest of the match already handles, so `rollback_journal` runs. Add a test that makes a stub `DbControl` panic after `stop()` and expects a rolled-back or `NeedsRollback` outcome, never a bare panic. Whether the rollback then completes on a real server is part of your VM run.

## LOW

### L1. Atomic replace gives every edited config a fresh security descriptor

- **Where:** `src/safety_io.rs`, `atomic_write_with` (lines 317 to 348) and `replace_with_retry`.
- **What:** Writes go to a temp file in the same folder and are renamed over the target. That is the right way to avoid a half-written file. The side effect is that the replacement takes the folder's inherited permissions and the writing account as owner, not the old file's. The read-only attribute is checked first for the hosts file, but explicit ACL entries, owner, hidden or system attributes and any alternate data stream on `hosts`, `httpd.conf`, `php.ini` or `my.ini` are not carried over.
- **Why it matters:** Low. Stock XAMPP and stock `hosts` inherit their permissions, so nothing changes for the usual case. It would matter if you have locked `my.ini` to a service account or tightened `hosts` by ACL, in which case an edit through the app would quietly loosen it.
- **Fix:** Either copy the target's DACL, owner and attributes onto the temp file before the rename, or note in `OPERATOR.md` that edited files take the folder's inherited permissions.

### L2. The webview CSP does not set `base-uri` or `form-action`

- **Where:** `src-tauri/tauri.conf.json`, `app.security.csp`.
- **What:** `base-uri` and `form-action` do not fall back to `default-src`, so they are unrestricted. There is no inline script or style, no `eval`, one `innerHTML` on a constant template (`ui/src/component-pages.ts:15`), and no shell or file plugin, so nothing reachable uses them today.
- **Fix:** Add `base-uri 'none'; form-action 'none'` to the policy. Check the built app once with the console open, since a tightened policy is only proven by running it.

### L3. `chrono` has an "unmaintained" advisory

- **Where:** `Cargo.toml` (direct dependency), `Cargo.lock` (0.4.45). RUSTSEC-2026-0543, dated 2026-09-14, is a notice, not a vulnerability.
- **What:** `cargo audit` reports 0 vulnerabilities and exits clean, so the release gate passes. It is the only one of the seven warnings that reaches a Windows build.
- **Fix:** None needed now. Plan a move to `jiff` or `time` (already a dependency) when convenient, and re-run `cargo audit` before each release.

### L4. The repo carries clutter that makes the current state harder to see

- **Where:** `docs/archive/audit-2026-11-14/` holds a second `Cargo.toml` and a 53 KB `Cargo.lock`. `NEXT_SESSION.md` is 940 lines. `docs/archive` is 1.9 MB, mostly screenshots.
- **What:** The archived lock file is not part of the workspace (`members = [".", "src-tauri"]`), but GitHub dependency scanners read every lock file in the tree and will raise alerts for crate versions that do not ship. `NEXT_SESSION.md` is a working log, not a document a newcomer needs.
- **Fix:** Delete the archived `Cargo.toml` and `Cargo.lock` (keep `reproduce.rs` and the README), or rename them to `.txt`. Trim `NEXT_SESSION.md` to what is open.

### L5. Nothing tells you what to remove before uninstalling the app

- **Where:** `README.md`, `docs/LOCAL_HTTPS_PLAN.md`, `docs/OPERATOR.md` (no mention of uninstall order; the only hit for "uninstall" is the installer paragraph).
- **What:** The MSI cannot undo what Local HTTPS and Local domains do: a trusted local authority in the certificate store, a marked block in `hosts`, an Apache include and a vhost file in the XAMPP folder, and the work folder under `%LOCALAPPDATA%` with its backups. The design here is sound: the authority's key is never written to disk, it is name-constrained, and it expires with the certificate (397 days), so a leftover entry cannot sign anything. The leftovers are clutter, plus a backup folder that can be many gigabytes.
- **Fix:** Add a short "Before you uninstall" note: remove local domains and Local HTTPS in the app first, then uninstall, then delete `%LOCALAPPDATA%\xampp-toolbox-work` if you no longer need the backups.

## Checked and found sound

- **Hosts file.** Reads UTF-8, UTF-16 with a byte-order mark, and BOM-less UTF-16LE only when it looks like it. Anything else is refused with the reason, not guessed. A read-only file is detected before any other write. The write is atomic.
- **Download.** HTTPS only including redirects, a 1 GiB cap checked from the header and again while reading, a `.part` file renamed only when complete, cancellation checked on every read, and the feed body is read through a bounded reader.
- **Release feed parser.** The filename pattern is strict and the version in the path and in the filename must match, so a feed item cannot name an arbitrary URL. The download URL is rebuilt from the version, not copied from the feed.
- **Site access rules.** A folder path containing a double quote is refused so the Apache config cannot be broken out of. Sites inside `htdocs` follow stock XAMPP (open to the network, per your decision on 2026-11-20) and the per-site `local_only` option writes `Require local`. Saved sites keep the access they had.
- **Locks.** The wizard lock file holds a PID, treats a recycled PID that now belongs to a different program as stale, and sits on top of an OS-level operation lock. The two switches take the install lock and the work lock before checking anything.
- **Deletes.** In the wizard the only non-test deletions are lock files. The switches only delete their own `incoming` copy before the journal exists, and the finalize path was read in pass 5.
- **Health probe.** The strict client is used for the probe itself. The client that accepts self-signed certificates is only used to follow a redirect to this computer. A site that already fails before the change does not count as a regression.
- **Window and jobs.** Closing the window is blocked during a job, one job runs at a time, and settings changes reserve the job slot so they cannot race a job starting.
- **UI.** `lang` is set, there is a skip link, and the one place a focus outline is removed (`.page-title`) has a `:focus-visible` replacement. The stylesheet covers reduced motion and forced colours. There is no `alert`, `confirm` or `prompt` call. I did not do a full accessibility review.
- **Local HTTPS design.** The authority is name-constrained, path-length limited, and its private key is never written anywhere. `server.key` is written with permissions limited to SYSTEM, Administrators and the writing account before any secret goes into it.

## Suggested order of work

1. **Before publishing:** decide H1.
2. **Next update:** M1, with its test.
3. **When convenient:** L2 and L5 (both small), then L1, L4 and L3.

Anything changed in code (M1, L1, L2) means a version bump and a rebuild with `scripts\build-gui-release.ps1` before the files you test or publish, as `CLAUDE.md` requires. Nothing here is committed and no code was changed.

## Remediation status (after the audit)

Verification: `cargo test --workspace` 1,017 passed, 0 failed, 18 ignored (one new test); `cargo clippy --workspace --all-targets -- -D warnings` clean. Run in a scratch `CARGO_TARGET_DIR`. The UI smoke test and the built app were not run, and nothing is committed.

| ID | Decision | Status | What changed |
| --- | --- | --- | --- |
| H1 | Keep the Inno exe | Done (documentation) | `CLAUDE.md` now lists the MSI as primary and the Inno exe as a supported second installer, and says an Inno-exe antivirus flag is a finding about the exe, not the MSI. `README.md` says the same. NSIS stays dropped. The exe's own Defender scan remains part of your VM run. |
| M1 | Fix | Fixed | New `jobs::uncancellable_guarded` catches a panic inside the section and returns it as an ordinary error, so the existing rollback runs. Used for the MariaDB switch (`mariadb_update/switch.rs`) and the PHP switch (`php_update/switch.rs`). One unit test covers the helper (a panic becomes an error and the cancellation counters reset). **No test drives a whole switch through a panic**, because that needs a prepared stage and, for MariaDB, a real server; that belongs in your VM run. Other `uncancellable` sections (phpMyAdmin switch and finalize, tablespace repair, wizard promote and rollback) are not wrapped; see `NEXT_SESSION.md`. |
| L1 | Note only | Done | `docs/OPERATOR.md`, "Permissions on files the app edits". Code unchanged. |
| L2 | Fix | Fixed | `src-tauri/tauri.conf.json`: added `base-uri 'none'; form-action 'none'`. The UI has no `<form>` element. Not run in the built app. |
| L3 | Plan for later | Planned | [CHRONO_REPLACEMENT_PLAN.md](../CHRONO_REPLACEMENT_PLAN.md). |
| L4 | Recommendation | Done | Removed the archived `Cargo.toml` and `Cargo.lock` from `docs/archive/audit-2026-11-14/` (note added to its README). The 940-line `NEXT_SESSION.md` moved to `docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md`, and a short new `NEXT_SESSION.md` replaces it. |
| L5 | Fix | Done | `docs/OPERATOR.md`, "Before you uninstall the app". |

**Release consequence:** M1 and L2 change code and configuration, so the 2.0.5 files in `release\` do not include them. Bump the version and rebuild with `scripts\build-gui-release.ps1` before your VM run.
