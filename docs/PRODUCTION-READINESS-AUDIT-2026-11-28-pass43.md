# Production readiness audit, pass 43: all of v3

**Status: 0 critical, 0 high, 3 medium, 8 low. All addressed in source on 2026-11-28 (see [Remediation](#remediation)); not yet in a release build.**

- **Date:** 2026-11-28
- **Application:** XAMPP Toolbox 3.2.1, branch `feature/v3-components`, HEAD `7a064a1`. The artifacts were built from `e71f9b1`. Since then only docs and `release-hashes.json` have changed, and `scripts\release-status.ps1` reports CURRENT.
- **Scope:** all v3 source since the last 2.x build (`b9a3cef`), about 40k non-test lines. Passes 41 (3.0) and 42 (3.1) were treated as unverified.
- **Use case applied:** one person, administrator of their own machine, updating part or all of their own XAMPP stack. Hostile local administrators and multi-user permission models are out of scope. Losing data, acting on the wrong install, and recovery that doesn't work are in scope.
- **Excluded:** everything in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) (AR-1 to AR-5) and Windows VM qualification. The owner already knows VM qualification is outstanding.
- No writes were made to `D:\xampp`, no services were started or stopped, and no source files were changed.

## How deep each area was read

| Area | Files | Depth |
| --- | --- | --- |
| Tomcat switch, rollback, recover, finalize | `src/tomcat_update/switch.rs` | Read in full |
| Turning FileZilla, Mercury and Tomcat off and on | `src/component_power.rs`, `src/component_service.rs` | Read in full / start, stop and start-type code |
| Mailpit setup and rollback, remove, task, `.bat` files, permissions | `src/mailpit_update/setup.rs`, `back.rs`, `task.rs`, `layout.rs`, `env.rs` | Change and rollback paths read in full |
| Tomcat prepare and test instance | `src/tomcat_update/prepare.rs`, `test_instance.rs`, `release.rs` | Write targets, rebuild flow, trust model |
| Full-upgrade interaction with v3 | `src/autopilot/preflight.rs`, `src/component_swap.rs`, `src/config_diff.rs` | Journal blocking, Tomcat downgrade, what gets carried |
| Desktop commands and CLI authorization | `src-tauri/src/*_commands.rs`, `src/main.rs` | Every v3 command that changes things |
| Log viewer | `src/log_viewer/`, `src/cli_logs.rs`, `src-tauri/src/log_viewer_*` | Trust boundary, job interaction, output escaping |
| 3.2.1 UX rework | `ui/src/main.ts`, `ui/src/other-components.ts` | Routing, recovery prompts, ID renaming |
| FileZilla migration | `src/filezilla_update/` | Confirmed read-only toward the install; parser skimmed |
| Servers controls | `src/modules*.rs` | Pass 42's fixes spot-checked, not re-read line by line |
| Mailpit update and carry; Java detection | `src/mailpit_update/update.rs`, `carry.rs`, `src/tomcat_update/java.rs` | Skimmed. Pass 41's H1 fix and its tests are present |

All 492 unit tests in the v3 modules (`tomcat_update`, `mailpit_update`, `component_power`, `filezilla_update`, `modules`, `log_viewer`) pass on HEAD, with 1 ignored.

## Summary

| Severity | Count | IDs |
| --- | ---: | --- |
| CRITICAL | 0 | |
| HIGH | 0 | |
| MEDIUM | 3 | M1 Tomcat service after a full upgrade · M2 restore guide never run · M3 release source not on `main`/CI |
| LOW | 8 | L1–L8 |

The v3 code that changes the live install is in good shape. Every check that can refuse runs before the first change, journals are written first, rollbacks judge by what is on disk, and nothing is deleted without a named confirmation. Most findings are about the edges between features, or about guidance text.

---

## M1. A full upgrade after a Tomcat line change leaves the Tomcat service pointing at a missing program

**What:** every Toolbox Tomcat update from XAMPP's bundled 8.5 is a line change (only 9.0, 10.1 and 11.0 are offered). When Tomcat runs as a service, the switch repoints the service in place to `tomcat\bin\tomcat9.exe`, `tomcat10.exe` or `tomcat11.exe`, and may add `Options9` ([src/tomcat_update/switch.rs:674](../src/tomcat_update/switch.rs#L674), [:954](../src/tomcat_update/switch.rs#L954)). After finalize, a later full XAMPP upgrade replaces the `tomcat` program folder with the new XAMPP's own Tomcat ([src/config_diff.rs:414](../src/config_diff.rs#L414), where `tomcat` is in `PROGRAM_FOLDERS`). XAMPP 8.2.12 ships Tomcat 8.5 with `tomcat8.exe`. Nothing in the full upgrade repoints the service, so it now names a file that doesn't exist and won't start.

Preflight catches the version going backwards, but only as a **Warn**, and it doesn't mention the service ([src/autopilot/preflight.rs:919](../src/autopilot/preflight.rs#L919)): "Tomcat would go back to an older version. Upgrade anyway and run Update other components again afterwards". Java web apps written for jakarta (Tomcat 10+) won't run on 8.5 either.

**Why it matters here:** this is exactly the path the app encourages: update Tomcat now, run a full XAMPP upgrade later. The user's Java apps go down after an upgrade that otherwise reports success, and the cause (a service pointing at a missing exe) isn't obvious. The fix the message suggests, updating Tomcat again, does work: `repointed_image_path` keeps the existing `tomcatN.exe` and the Options9 are already present. But the user isn't told it's needed.

**Fix (smallest first):**
1. In `tomcat_downgrade_check`, when a Tomcat service is registered under the install, raise the status to the level that needs acknowledging. Say plainly that the Tomcat service won't start after the upgrade until Tomcat is updated again, and that jakarta apps need Tomcat 10 or newer.
2. Better: have the full upgrade's preview keep the production `tomcat` folder when it is newer than the staged one, the same way the `mailpit` folder is carried.

Either way, add one preflight test with a registered service whose image is `tomcat10.exe`.

## M2. Nobody has run the backup restore guide

**What:** every backup folder has a `HOW-TO-RESTORE.txt` (written by `BackupManifest::restore_guide`, [src/manifest.rs:142](../src/manifest.rs#L142)). It is the user's only way back if an upgrade goes badly wrong after finalize, because the app has no restore command. The launch gate's **Restore proof** item ([PRODUCTION-LAUNCH-GATE.md:99](PRODUCTION-LAUNCH-GATE.md#L99)) is still unticked. [tests/real_stack.rs](../tests/real_stack.rs) re-imports a backup through `test_db::import_backup_sql`, which drops each database first, uses the app's own admin login and skips the `mysql` schema. That isn't what a user does. The guide's command lines, its paths, and the accounts and grants step have never been run.

**Why it matters here:** this is the last safety net. A wrong path, quoting that breaks on a folder with spaces, or an accounts import that fails on a stock XAMPP server would only show up in a real disaster.

**Fix:** this doesn't need a VM. Using only MariaDB programs and a tiny scratch datadir (never a whole XAMPP or real data), add one `#[ignore]` real-binary test that:
1. backs up a server holding user data, a non-root account with a grant, and a row over 1 MB of binary data;
2. runs the exact command lines from the generated `HOW-TO-RESTORE.txt` through `cmd.exe /c`, from the backup folder, into a fresh matching-version server, with the XAMPP root in a path that has a space in it;
3. asserts that everything came back.

Then tick the gate item.

## M3. The release source isn't on `main`, and CI doesn't run on it

**What:** `feature/v3-components` is 106 commits ahead of `origin/main`. [.github/workflows/ci.yml](../.github/workflows/ci.yml#L5) runs on pushes to `main`/`master`, on pull requests, and by hand. Versions 3.0.0 to 3.2.1 were all built on this branch on 2026-11-28. Unless a PR is open or the workflow was run by hand, no clean runner has ever built or tested the release source. **Not verified:** `gh` isn't installed here, so I couldn't check for runs or PRs.

**Why it matters here:** the local gate is thorough, but it only ever runs on one machine, which has `D:\xampp`, cached vendor binaries and a warm target folder. A clean runner is the cheapest place to catch "only works on the build box" problems. Visitors to the repo also see `main` as 2.x.

**Fix:** open a PR from `feature/v3-components` to `main`, or run the workflow by hand on the branch. Confirm it passes before publishing, and merge to `main` before tagging 3.2.1.

---

## L1. An install path containing `&` breaks `mailpit_start.bat`

**What:** `start_bat_for` ([src/mailpit_update/layout.rs:161](../src/mailpit_update/layout.rs#L161)) writes the `--database` and `--log-file` paths through `quote_arg`, which only quotes an argument that contains a space ([:116](../src/mailpit_update/layout.rs#L116)). `BAT_UNSAFE` ([:134](../src/mailpit_update/layout.rs#L134)) refuses `% ^ ! ' "` but not `&`, `|`, `<` or `>`. For `D:\R&D\xampp`, cmd splits the line at the `&`. Mailpit starts with `--database D:\R`, creating a stray database file, and the rest runs as a separate command. The app's own start and the scheduled task pass arguments directly, so only the Control Panel and hand-run path is affected.

**Fix:** in the `.bat` writer, always quote path arguments, or add `& | < >` to `BAT_UNSAFE`. Add one test with `D:\R&D\xampp`.

## L2. The Tomcat prepare blockers give advice that loses the user's fix

**What:** when the old `server.xml` can't be loaded by the new Tomcat, the blocker says "Fix it in the prepared copy at … or by hand, then prepare again" ([src/tomcat_update/prepare.rs:1142](../src/tomcat_update/prepare.rs#L1142), [:1163](../src/tomcat_update/prepare.rs#L1163)). But preparing again deletes earlier prepared folders ([:957](../src/tomcat_update/prepare.rs#L957)) and rebuilds `conf` from the live `tomcat\conf`. A fix made in the prepared copy is thrown away, and the same blocker comes back. Skipping the re-prepare doesn't help either, because the marker isn't `ready` and its file hashes no longer match.

**Fix:** reword both messages to "Fix `tomcat\conf\server.xml` in your XAMPP folder, then prepare again". The test at [:1871](../src/tomcat_update/prepare.rs#L1871) asserts on the old text, so update it too.

## L3. Recovery instructions name a screen 3.2.1 removed

**What:** 3.2.1 replaced "Update other components" with **Components**, which has separate Update Tomcat, Mailpit, FileZilla and Mercury screens. 12 user-facing strings still say "Update other components". They include recovery instructions such as "open Update other components to recover it first". The strings are at:
- `src/autopilot/preflight.rs:288`, `:947`
- `src/backup.rs:696`
- `src/component_power.rs:490`, `:661`
- `src/cutover_wizard/steps.rs:1712`
- `src/extra_components.rs:437`
- `src/mailpit_update/carry.rs:76`, `:108`
- `src/mailpit_update/update.rs:617`, `:622`
- `ui/src/tomcat-switch.ts:203`

Separately, two messages contain long runs of spaces, because a string literal continues onto a new line without a trailing `\`: the Tomcat downgrade message ([src/autopilot/preflight.rs:947](../src/autopilot/preflight.rs#L947)) and the Mailpit folder-access warning ([src/cutover_wizard/steps.rs:1712](../src/cutover_wizard/steps.rs#L1712)). `tests/message_spacing.rs` exists to catch exactly this. It missed both because it stops scanning a file at the first `#[cfg(test)]`, which in these files marks a helper function long before the test module.

**Why it matters here:** these messages appear after something was interrupted, which is exactly when the user needs to find the right screen quickly.

**Fix:** replace the screen name with "Components, then Update Tomcat" (or Mailpit test mail, and so on). Add `\` line continuations to the preflight message, and extend `tests/message_spacing.rs` to catch runs of spaces in `format!` literals.

## L4. Turning a server back on fails from a different work folder, with a misleading message

**What:** Turn off records are kept per work folder (`<work>\extra-components\<id>-power.json`, [src/component_power.rs:82](../src/component_power.rs#L82)). If the user turns Mercury or FileZilla off and later changes the work folder, Turn back on says "{name} wasn't turned off by XAMPP Toolbox, so there is nothing to turn back on" ([:812](../src/component_power.rs#L812)), while the service is still Disabled.

**Fix:** say "no Turn off record in this work folder; switch back to the work folder it was turned off from, or set the service back in Services". Tomcat and Mailpit already register their owning work folder (pass 42). Extending that to FileZilla and Mercury would let the message name the right folder.

## L5. Tomcat and Mailpit downloads are checked only against hashes from the same host, with no accepted-risk entry

**What:** Tomcat zips are checked against the `.sha512` file Apache serves next to them ([src/tomcat_update/release.rs:4-9](../src/tomcat_update/release.rs#L4-L9)). Mailpit is checked against GitHub's published SHA-256. Both catch corruption, but not a compromised host. Apache also publishes PGP signatures and a `KEYS` file, so unlike XAMPP's zip (AR-1), an independent check exists. PGP is "deferred" in `EXTRA_COMPONENTS_UPDATE_PLAN.md` §14, but it isn't in `ACCEPTED-RISKS.md`, so future audits will keep raising it.

**Why it matters here:** an attacker would need to compromise `downloads.apache.org` or GitHub over HTTPS to target one person updating their own machine. This is the same class of risk the owner already accepted in AR-1.

**Fix:** either add it to `ACCEPTED-RISKS.md` as AR-6, with a re-open condition, or verify the `.asc` against a pinned Apache Tomcat `KEYS` fingerprint set.

## L6. The plan describes a Mailpit folder ACL that the code doesn't set

**What:** [SERVERS_AND_MAILPIT_PLAN.md:87](SERVERS_AND_MAILPIT_PLAN.md#L87) says Mailpit's `data` folder ACL is "SYSTEM, Administrators, the installing user, and LOCAL SERVICE". The code only adds a Local Service Modify grant on top of the inherited ACL ([src/mailpit_update/env.rs:209](../src/mailpit_update/env.rs#L209)). `mailpit.exe` itself, run at boot as Local Service by the task, sits in the XAMPP folder with inherited permissions. That is the same exposure XAMPP's own Apache and MySQL services already have, running as LocalSystem from the same tree, so nothing new is opened. The plan simply overstates it.

**Fix:** correct the plan's wording to match the code. Don't tighten the ACL, because that would diverge from how the rest of XAMPP is laid out.

## L7. Two different builds are both called 3.2.1

**What:** 3.2.1 was rebuilt at the owner's request with `-RebuildSameVersion` (`bad5a25` to `e71f9b1`). The old artifacts sit in `release archive/replaced-3.2.1-bad5a25`. (An earlier draft also called `superseded-3.2.1-20261128-204119/` mislabelled. It isn't: the build script names each archive folder after the build that replaced its contents, so `superseded-3.2.0-…` holds 3.1.0.)

**Fix:** keep the `bad5a25` artifacts off test machines. When qualifying, compare the installed exe's SHA-256 with `release-hashes.json`, not just the version string.

## L8. The FileZilla "turn off" jump no longer finds the "Restart as administrator" button

**What:** each component screen is a copy of `#extra-component-template`, and every template ID gets a prefix (`other-relaunch` becomes `filezilla-other-relaunch`). `focusTurnOff` ([ui/src/other-components.ts:943](../ui/src/other-components.ts#L943)) still calls `document.getElementById("other-relaunch")`. On a window that isn't elevated, focus lands on the section heading instead of the button the user needs next.

**Fix:** look the IDs up inside `app`, using the instance's local `$`, and add one UI smoke assertion.

---

## Checked and found sound

- **Tomcat switch** ([switch.rs](../src/tomcat_update/switch.rs)):
  - Every refusal runs in `gather` before anything stops: power state, symlinked folder, preparation identity and hashes, Java and line availability, javax acknowledgment, the service account, a disabled service, a Control Panel Tomcat, and free space.
  - The journal is written before the copy. Cancelling is possible only until the service stops. After that the job is uncancellable and either finishes or rolls back.
  - Rollback classifies what's on disk (old in place, new in place, or half-swapped) rather than trusting the journal step. It refuses if someone else changed the service, and moves the new folder aside instead of deleting it.
  - Finalize deletes only a `tomcat-previous-*` folder inside the install, and only after a finished switch.
  - The Toolbox test Tomcat is killed on drop and after the shutdown grace period.
- **Full upgrade and v3 journals:** `ensure_no_component_update_open` blocks a full upgrade while any component journal is open, including a Tomcat switch that hasn't been finalized and an unreadable journal. `ensure_no_full_upgrade_open` blocks component changes during a full upgrade.
- **Turning servers off and on** ([component_power.rs](../src/component_power.rs)):
  - The journal is written before the first change, and a retry keeps the first attempt's recorded state.
  - It refuses programs started from the Control Panel, by process or by listening port, and refuses while the other direction is unfinished.
  - The ini edit changes only the one value and keeps every other byte.
- **Mailpit:**
  - Setup records whether it will turn Mercury off before touching it. Rollback goes by what's on disk, moves folders aside, removes `.bat` files only if they match byte for byte, and turns Mercury back on only if setup turned it off.
  - Remove refuses unknown files and a running Mailpit, and its confirmation says that messages are deleted.
  - The task XML is escaped.
  - Mailpit listens on `127.0.0.1` only.
- **Tomcat prepare:** writes only under the work folder. The user's own web apps are left out of the test instance unless the user asks, because they may connect to real databases.
- **FileZilla migration:** read-only toward the install. The settings parser never keeps password hashes.
- **Authorization:** every v3 desktop command that changes the install takes the typed XAMPP folder (`component_allow_production_writes`). Every CLI one passes `production_writes_allowed(approve)`. Elevation is required where services or tasks change.
- **Log viewer:** no data is passed to `innerHTML`, and the CSP is strict. CLI output strips ESC/OSC sequences. Starting a job closes log sessions, and every log command refuses while a job runs. Log files are opened with share-delete, and directory handles are held only while a folder is listed. Cutover renames retry (`rename_with_retry`).
- **3.2.1 routing:** Tomcat and Mailpit recovery open their own screens. Power journals (`{id}-power.json`) map to the right screen.
- **Dependencies (run today):** `cargo audit` reports 0 vulnerabilities (7 allowed warnings, all in Linux-only crates that don't build into the Windows binary), and `npm audit --omit=dev` reports 0.
- **Release integrity:** `dirty: false` and `msi_payload_matches_exe: true` for `e71f9b1`.

## Not covered

- Servers controls (`src/modules*.rs`, about 3k lines) and Mailpit update and carry were spot-checked, not re-read line by line. A deeper pass there would be the next step if wanted.
- Pre-v3 code (passes 1 to 40) wasn't re-audited.
- The full workspace test suite wasn't re-run, because HEAD is docs-only since the gated commit. Only the v3 module unit tests were run, and they passed.
- CI history and open PRs weren't checked (no `gh` here); see M3.

## Remediation

All fixes are made on `feature/v3-components` after `7a064a1`. They are not in a release build yet, so the next build needs a version bump.

| ID | Outcome |
| --- | --- |
| M1 | **Fixed.** `tomcat_downgrade_message` now gets the Windows services that run from the production `tomcat` folder. When one names an exe the staged Tomcat lacks, the Warn adds that the service won't start after the upgrade until Tomcat is updated again, and that jakarta apps need Tomcat 10 or newer. A test covers a `tomcat10.exe` service against a staged `tomcat8.exe`. Status stays Warn: blocking would stop every upgrade after any Tomcat update. |
| M2 | **Fixed.** New `#[ignore]` real-binary test `tests/restore_guide.rs`. It backs up a scratch MariaDB (user rows, a 1.28 MB binary row, and `restore_user` with `GRANT SELECT`) from a root path with a space in it. It then runs every `mysql.exe` line of the generated `HOW-TO-RESTORE.txt` through `cmd.exe` in the backup folder against a fresh server, and checks the data, the account, its grant and that it has no extra rights. The only rewrite is `-p` to `--password=…`, because mysql.exe can't prompt in a test. It passed (41 s) with `XAMPP_TOOLBOX_TEST_VENDOR_ROOT` set to a copied vendor tree. No guide defect was found. Not proven: a restore where the target's root password differs from the backup's. |
| M3 | **In progress.** The branch is pushed and a PR to `main` is opened, so CI runs. |
| L1 | **Fixed.** `quote_arg` also quotes `& \| < >`. A test covers `D:\R&D\xampp`. A Mailpit set up earlier under such a path (already broken) will see its start `.bat` as edited and keep it. |
| L2 | **Fixed.** Both blockers now say "Fix tomcat\conf\server.xml in your XAMPP folder, then prepare again". |
| L3 | **Fixed.** All 12 strings now name the Components screen. Both garbled messages are rejoined. `tests/message_spacing.rs` now stops only at a `#[cfg(test)]` followed by an inline `mod … {`, so it scans whole files. |
| L4 | **Fixed (wording).** Turn back on, for FileZilla, Mercury and Tomcat (`component_power.rs`) and for Mailpit (`mailpit_update/power.rs`), now says there's no Turn off record in this work folder, and what to do. The owning work folder still isn't registered for FileZilla and Mercury. |
| L5 | **Accepted** by the owner as [AR-6](ACCEPTED-RISKS.md#ar-6-tomcat-downloads-are-checked-against-apaches-same-host-sha-512-not-its-pgp-signature). |
| L6 | **Fixed.** [SERVERS_AND_MAILPIT_PLAN.md](SERVERS_AND_MAILPIT_PLAN.md) now describes the Local Service grant the code actually sets. |
| L7 | **Noted** in `NEXT_SESSION.md` for VM qualification. Moot once the next build gets a new version. |
| L8 | **Fixed.** `focusTurnOff` looks its candidates up inside the screen's own element. There's no non-elevated hook in the UI smoke suite, so no UI test was added. |

Verification on the remediated tree:
- `cargo fmt --check` and `cargo clippy --workspace --all-targets -D warnings` are clean.
- `cargo test --workspace` passes: 1,657 library tests (18 ignored) plus all integration and desktop suites, including the repaired `message_spacing`.
- The `restore_guide` real-binary test passes.
- `tsc --noEmit` passes.
- The full UI smoke wasn't re-run. Only text, and one focus lookup, changed in the UI.
