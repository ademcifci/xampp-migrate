# Production readiness audit — pass 30

> **STATUS: COMPLETE** (2026-11-21). All seven area reviews and the automated gate are done. I re-read the cited code for every finding below myself.

Date: 2026-11-21
Application: XAMPP Toolbox 2.0.28 (Windows CLI and desktop app, MSI plus Inno wrapper)
Review target: the working tree at HEAD `54556bf`, **including the uncommitted pass-29 fixes** (17 files, about 480 lines). None of these fixes is in a shipped binary yet.
Method:
- Seven independent source reviews, one per area, each tracing code paths end to end from caller to callee:
  - the pass-29 fixes
  - the full upgrade
  - MariaDB and backups
  - PHP and phpMyAdmin
  - local HTTPS, domains and health
  - platform and IO
  - desktop and packaging
- For every finding, I then re-read the cited code myself.
- The automated gate was run locally.

No source was changed, nothing was installed, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 4 |
| LOW | 13 |

**Verdict:** I found nothing that loses data permanently, and nothing that leaves production down with no way back in the app.

- **The four MEDIUM findings** each need a specific condition to occur. When they do, the app either shows a false state, leaves a site down when it could have avoided it, or sends the operator down a recovery path that doesn't work. A manual workaround exists for each. I recommend fixing M1 and M2 before the first public release. M3 and M4 matter mostly for large databases.
- **All nine pass-29 fixes hold up.** Three of the LOW findings (L3, L4 and L10) are side effects of those fixes, and four of the seven garbled messages in L12 came in with them. Fix these before you commit the pass-29 work and bump the version.
- **The automated gate is clean** on the current tree. This includes the full-suite run that pass 29 said was still owed.

### Use case and how severity is ranked

The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and editing the hosts file are all expected. An attacker who already controls the account is out of scope. What counts:

- data loss
- downtime the app can't recover from
- writes to the wrong target
- "success" or "healthy" reports that aren't true
- a recovery path that gets stuck

| Severity | Meaning here |
| --- | --- |
| CRITICAL | An intended workflow can cause substantial irreversible data loss. |
| HIGH | A plausible workflow causes sustained downtime or data risk, with no recovery in the app. |
| MEDIUM | A real defect that applies only in some conditions, with a practical workaround or recovery. |
| LOW | A bounded usability, diagnostic or provenance defect. |

These are left out:

- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): trust on first use for new XAMPP releases, the hidden "Check for updates", and manual CI
- unsigned releases
- the decision to drop NSIS
- the need for VM testing

---

## MEDIUM

### M1. A second upgrade attempt can be shown as "rolled back and running" while production is actually stopped

**Where:**
- [src/autopilot/run.rs:561-588](../src/autopilot/run.rs#L561-L588). `reconcile_with_wizard_rollback` runs on every load. It turns `Completed`, `SiteRegressions`, `NeedsRollback` or `Interrupted` into `RolledBack` whenever `production_rolled_back` returns true.
- [src/cutover_wizard/steps.rs:2391-2413](../src/cutover_wizard/steps.rs#L2391-L2413). `production_rolled_back` only checks four things:
  - the journal says `restored` and comes from the same wizard session;
  - the services were restarted;
  - `promote_live_completed` is false;
  - the rollback folder doesn't exist.

  It doesn't check that the rollback belongs to the *current* attempt.
- [src/cutover_wizard/steps.rs:2455-2457](../src/cutover_wizard/steps.rs#L2455-L2457). The code's own comment confirms that an earlier promote's journal stays in place for the rest of the session.
- [src/autopilot/cutover.rs:208-222](../src/autopilot/cutover.rs#L208-L222). `RolledBack` allows a new attempt in the same session.

**What goes wrong:**
1. Attempt 1 promotes. The health check fails and the automatic rollback succeeds. `rollback-recovery.json` records `restored = true` and services restarted.
2. The user goes back and runs the upgrade again in the same session.
3. Attempt 2 stops Apache and MariaDB, then fails before the rename (for example in the cold database snapshot). The restart in `fail()` also fails, so the state is `Interrupted`. A crash or power loss between Stop and the rename has the same effect.
4. On the next load, `production_rolled_back` is still true because of attempt 1's journal. The run is relabelled `RolledBack`.

**Effect:**
- The page says "Your old XAMPP was put back and is running" while Apache and MariaDB are stopped.
- No Recover button is shown, and `recover_with` refuses with "there's no stopped upgrade to recover from".
- No data is lost. The operator has to notice the sites are down and start the services by hand. The app never tells them to.

**Fix:**
- In `production_rolled_back`, or in the reconcile step, also require:
  - `!maintenance::pending(&session)`;
  - a `RollbackProduction` record dated at or after the current `CutoverRun.started_at`.
- Add a regression test: roll back, then interrupt a second attempt after Stop. Recover must restart the services.

### M2. A manual PHP rollback stops Apache, and if a rename fails, leaves a working site down

**Where:**
- [src/php_update/switch.rs:862-887](../src/php_update/switch.rs#L862-L887). Rollback stops Apache, then renames `php` to `php-failed-*` and `php-previous-*` to `php`. Each rename has a 30 s retry, and both use `map_err(with_stop)?`. Neither failure path starts Apache again.
- The forward switch checks for programs running from `php` before it stops anything (`check_before_incoming_copy`, `component_program_block_reason`). [`rollback()`](../src/php_update/switch.rs#L912-L938) has no such check.

**What goes wrong:**
1. The switch succeeded, and the site works on the new PHP. During the rollback window, the user clicks Roll back.
2. Something still holds a file in `php`, for example:
   - a `php.exe` worker, `php artisan serve` or Composer;
   - an IDE's PHP language server or Xdebug session;
   - a terminal whose current folder is inside `php`.
3. Rollback stops Apache. The rename keeps failing for 30 s and then returns "still in use, close the program and retry". The message doesn't say that Apache is now stopped.
4. The new PHP is still intact in `php`, but the sites stay down until the user notices and starts Apache, or clears the lock and retries.

A variant: the first rename succeeds and a handle in `php-previous-*` (for example an open Explorer window) blocks the second. Apache is then stopped and there is no `php` folder at all. In this case the message does give manual steps.

**Fix:**
- In `rollback_steps`, before `control.stop()`, run `component_program_block_reason` on `php` and on `previous_dir`. Refuse with "nothing was stopped".
- If the first rename fails while `php` is still the intact new tree, call `control.start()` before returning the error.
- Add `apache_state_phrase` to errors from a manual rollback, as the automatic rollback already does.

### M3. `mariadb-upgrade` has a fixed 30-minute limit on the live switch, but the rehearsal's timing is never compared with it

**Where:**
- [src/mariadb_update/prepare.rs:713](../src/mariadb_update/prepare.rs#L713) sets `UPGRADE_TIMEOUT` to 30 minutes.
- [src/mariadb_update/switch.rs:844](../src/mariadb_update/switch.rs#L844) applies that limit to the live run.
- The rehearsal ([prepare.rs:1220-1229](../src/mariadb_update/prepare.rs#L1220-L1229)) runs the same tool with no limit. It records `upgrade_ms`, but only for the downtime estimate (`:309`). Nothing compares `upgrade_ms` with `UPGRADE_TIMEOUT`.

**What goes wrong:**
1. On a large data folder (tens of GB, or many MyISAM/Aria tables to rebuild across major versions), the rehearsal's upgrade takes 40 minutes.
2. Prepare marks the build ready, and even shows a downtime estimate over 30 minutes.
3. The live switch stops the server, copies the data and starts the new server. At 30 minutes it kills `mariadb-upgrade` and rolls back.
4. Every retry repeats the same long outage, and there is no override.

The data is safe, because the cold original is kept.

**Fix:**
- Set the live limit from the rehearsal, for example `max(30 min, 3 × upgrade_ms)`.
- Or make prepare a blocker when `upgrade_ms` is more than about 60% of the limit.
- Show the limit in the readiness text.

### M4. The app says to recover newer writes "as a recovery copy", but the recovery copy refuses the failed MariaDB folder

**Where:**
- [src/mariadb_update/switch.rs:1734-1744](../src/mariadb_update/switch.rs#L1734-L1744). Finalize refuses to delete the failed folder and says: "Export what you need from it first (start it as a recovery copy)". The GUI shows the same text.
- [src/mariadb_update/switch.rs:1083-1090](../src/mariadb_update/switch.rs#L1083-L1090). The failed folder is `<root>\mysql-failed-<ver>-<time>`, with `bin\` and `data\` directly inside it.
- [src/recovery_copy.rs:513-531](../src/recovery_copy.rs#L513-L531). `check_source_layout` needs `<from>\mysql\bin\mysqld.exe` and `<from>\mysql\data`. It also refuses any source inside the live install. With no `--from`, it only looks for a full-upgrade rollback.

**What goes wrong:**
1. After a MariaDB switch, sites write to the new server while `mariadb-upgrade` and the checks run.
2. A later check fails and the switch rolls back automatically, with no dump. A manual rollback without dump-first ends the same way (see L1).
3. The writes now sit only in `mysql-failed-*`. The one in-app route that the app itself names fails with "doesn't look like a XAMPP folder", and with the overlap refusal.

No data is lost, because finalize won't delete the folder without explicit consent. But the operator has to copy the folder into a hand-built `X\mysql` outside the install and run `recovery-copy --from X`, and the docs don't explain that.

**Fix:**
- Let `recovery_copy` accept a bare MariaDB folder (`bin` and `data` at the top level).
- Allow `mysql-failed-*` sources under the live root. The recovery copy only reads and copies, and its check that the source is stopped already exists.
- Add a "Start a recovery copy of this folder" action next to the MariaDB finalize block.

---

## LOW

### L1. The dump before a MariaDB rollback is cut off at 30 minutes, though normal backups have no limit

**Where:**
- [src/mariadb_update/switch.rs:1287](../src/mariadb_update/switch.rs#L1287) passes `DUMP_TIMEOUT` (30 minutes, [prepare.rs:715](../src/mariadb_update/prepare.rs#L715)) to the dump-first rollback.
- [src/jobs.rs:929-931](../src/jobs.rs#L929-L931) notes that normal backups deliberately have no limit, "for large databases".

**What goes wrong:** a large install rolls back with "dump first" days after the switch. The dump takes more than 30 minutes, so the rollback fails with "nothing was rolled back", and it fails the same way every time. The operator has to choose between staying on the new version and rolling back without the dump.

The no-dump message says later writes are "lost". In fact they stay in the failed folder, but that folder can't be exported in the app (M4).

**Fix:**
- Use no limit, as backups do. Cancellation and the disk reserve still apply.
- Or scale the limit with the data size.
- Make the no-dump message say the writes stay in the failed folder.

### L2. A production folder that is itself a junction isn't refused, so the new install lands on a different drive

**Where:**
- [src/jobs.rs:650-652](../src/jobs.rs#L650-L652). `production_links` walks with `min_depth(1)`, so the production root itself is never checked.
- [src/cutover.rs:698](../src/cutover.rs#L698). `production_link_blocker` relies on that walk alone.
- The promote space check uses `disk::free_space(prod)`, which follows the junction. The promote renames the junction itself.

**What goes wrong:** `D:\xampp` is a junction to `E:\xampp`.
1. Free space is checked on E:.
2. The rename moves the link. The copy then creates a real `D:\xampp` on D:, including `mysql\data`.
3. If D: is short of space, the promote fails part-way and the automatic rollback recovers.
4. If the promote succeeds, the sites and databases have moved to D: without any message.
5. Finalize's delete removes only the junction, because std doesn't follow links. The old tree stays on E:, but the run records `old_install_deleted = true`.

**Fix:** in `production_link_blocker` and `validate_inputs`, refuse a production root, or a rollback parent, that is a reparse point. Compare `symlink_metadata` with the canonical path.

### L3. With the pass-29 M2 fix, HTTPS health probes pass even when the site's certificate is broken

**Where:** [src/health.rs:764-768](../src/health.rs#L764-L768). Every HTTPS probe to this computer is built with `danger_accept_invalid_certs(true)`.

**What goes wrong:** this is the scenario pass 29 itself used as an example.
1. In a full upgrade, the operator doesn't approve carrying `apache/conf/ssl.crt/server.crt` across.
2. The new install serves XAMPP's stock certificate, so browsers refuse the site.
3. The probe still gets a 200, so health reports the HTTPS site as compared, with no regression.

Before the fix, the probe was silently left out. Now it is counted as healthy, which is a stronger false claim. The site still serves, and the operator sees the browser warning straight away.

**Fix:**
- Turn on `.tls_info(true)` on the loopback client and record the leaf certificate's SHA-256 in the baseline.
- After the change, report "certificate changed" as a warning, not a hard failure.
- At minimum, list this under "What the fixes do not cover" in pass 29.

### L4. A refused re-pin has already replaced the good cached ZIP, so the version can't be staged

**Where:**
- [src/release_discovery.rs:240-249](../src/release_discovery.rs#L240-L249) deletes the cached archive and downloads it again.
- That happens before `check_repin` (the pass-29 L2 guard) runs at [:292-301](../src/release_discovery.rs#L292-L301).

**What goes wrong:**
1. XAMPP 8.2.12 is pinned, and its verified ZIP is cached in the work folder.
2. The operator pins it again while the mirror serves different bytes.
3. The pin is correctly refused, but the cached ZIP is now the mismatched download.
4. Stage fails its SHA-256 check and says to delete the file. The re-download brings back the same wrong bytes, so the version can't be staged until the operator finds the original file.

A preview (no `--approve`) also deletes and re-downloads the cached file.

**Fix:** download to `<zip>.pin-candidate`, and replace the cached file only after every gate has passed. Delete the candidate when the pin is refused or is only a preview.

### L5. PHP extension enable or repair isn't blocked while a full upgrade is still open

**Where:** [src/php_update/extension_repair.rs:280-303](../src/php_update/extension_repair.rs#L280-L303). `guard_live_php` never calls `component_swap::ensure_no_full_upgrade_open_for`.

The component switches call it ([switch.rs:265](../src/php_update/switch.rs#L265)), and so do Local HTTPS and Local domains. The doc comment on that function gives the reason: a full-upgrade rollback would silently undo the changes.

**What goes wrong:**
1. After a full upgrade has promoted, but before it is finalized, the user enables or repairs PHP extensions.
2. This edits `php.ini`, copies DLLs and rewrites the preloads in `httpd-xampp.conf`.
3. The user then rolls the full upgrade back, and those changes disappear with no message.

They are small changes the user can redo.

**Fix:** call `ensure_no_full_upgrade_open_for(work_root, "changing PHP extensions")` in `guard_live_php`.

### L6. A local-domain change can overwrite another program's hosts edit, a window the pass-29 L1 fix made longer

**Where:** [src/local_sites/mod.rs:1074-1100](../src/local_sites/mod.rs#L1074-L1100).
1. The hosts file is read, and the new text is built at `:1074-1080`.
2. `other_vhost_on`, new in the pass-29 L1 fix, runs `httpd -S` as a separate process. This takes about 0.5 to 2 seconds.
3. The text built in step 1 is written at `:1100`.

**What goes wrong:** Docker Desktop, VPN clients and Laragon edit the hosts file without this app's lock. If one of them writes during that window, its change is overwritten, and nothing reports it. The operator's own lines and this app's block are never affected, and most such programs write their lines again.

**Fix:** run `other_vhost_on` and build the sites config first. Then read the hosts file, build the text and write it, with nothing slow in between. For extra safety, re-read the file just before writing and rebuild if it changed.

### L7. The MariaDB switch's free-space checks count unreadable files as zero bytes

**Where:** [src/mariadb_update/switch.rs:725 and :753](../src/mariadb_update/switch.rs#L725) call `disk::dir_size`, which skips entries it can't read. The comment on `checked_dir_size` ([disk.rs:66](../src/disk.rs#L66)) states the rule: "Space gates must not treat an unreadable entry as zero bytes". Prepare and the rollback dump already follow it.

**What goes wrong:** the space check underestimates. The copy then runs out of disk while MariaDB is stopped, and the rollback removes the incoming copy. The cost is extra downtime only.

**Fix:** use `checked_dir_size`, and refuse before the stop if it fails.

### L8. The account check before changing HTTPS trust has no timeout

**Where:** [src/elevation.rs:50-58](../src/elevation.rs#L50-L58). `require_desktop_account` runs PowerShell/CIM (`Get-CimInstance Win32_Process` and `GetOwnerSid`) with a plain `.output()`. It is called from the HTTPS status read whenever the app is elevated and the trust scope is CurrentUser, and from Trust and Remove.

**What goes wrong:** if the WMI repository stalls, the HTTPS page never loads, and Trust and Remove hang. Cancel doesn't stop it. Every other CIM call uses `output_with_timeout`, following the rule stated in `services.rs`: "a stalled WMI repository must not hang the UI". Nothing has changed by that point, so there is no data effect.

**Fix:** use `platform::output_with_timeout(&mut cmd, PROBE_TIMEOUT)`, and on a timeout give the existing "couldn't check which account this is; nothing was changed" refusal.

### L9. The CLI `stage` command skips the work-folder overlap check unless `--xampp-root` is given

**Where:** [src/main.rs:1117](../src/main.rs#L1117) passes `cli.xampp_root.clone()`. [src/stage.rs:104-106](../src/stage.rs#L104-L106) runs `safety_io::separate` only when that is `Some`. The GUI and autopilot always pass the root.

**What goes wrong:** `xampp-toolbox --work-root D:\xampp\tw stage --version 8.2.12` downloads about 150 MB and extracts about 1 GB of vendor files into the live install. Later steps refuse the overlap, so the result is a large stray folder and a slow failure further on.

**Fix:** when `--xampp-root` is absent, fall back to `discover::auto_detect_root().ok()` for the overlap check.

### L10. The pass-29 L5 re-wrap records a commit without checking that the tree is clean

**Where:** [installer/build-inno-setup.ps1:66-87](../installer/build-inno-setup.ps1#L66-L87).

**What goes wrong:**
- `git rev-parse HEAD` is recorded as `commit`, and nothing checks `git status`. An uncommitted edit to `xampp-toolbox.iss` produces a setup.exe that `release-hashes.json` credits to a commit without that edit. `build-gui-release.ps1` refuses a dirty tree, but this path doesn't.
- The setup.exe is copied into `release\` before the record is written. If a later step throws, `release\` holds a setup.exe that doesn't match `release-hashes.json`.

**Fix:** in re-wrap mode, refuse when `git status --porcelain` isn't empty, and work out the record before the `Copy-Item`.

### L11. Nothing checks that the version numbers agree before a release build

**Where:**
- [scripts/build-gui-release.ps1:53](../scripts/build-gui-release.ps1#L53) reads the version from `package.json` only.
- The MSI version comes from `tauri.conf.json`, and the CLI, diagnostics and About view report the root crate's `CARGO_PKG_VERSION`.
- Neither `check.ps1` nor `release-guards.ps1` compares them.

**What goes wrong:** a version bump touches six files. If the root `Cargo.toml` is missed:
- the script still names the CLI `xampp-toolbox-<new>.exe` and records it in `release-hashes.json`;
- the CLI and diagnostics report the old version, so support can't tell which build a user is running.

All six agree at 2.0.28 today.

**Fix:** at the start of `build-gui-release.ps1`, read all six versions and stop if they differ.

### L12. Seven user-facing messages contain long runs of spaces

**Where:** in each of these, a string literal was wrapped onto a new line without a trailing `\`, so the indentation became part of the message. The first four came in with the uncommitted pass-29 fixes:

| Message | Introduced by |
| --- | --- |
| [src/autopilot/cutover.rs:565](../src/autopilot/cutover.rs#L565), the "already accepted" refusal | pass-29 M1 |
| [src/mariadb_update/inventory.rs:301](../src/mariadb_update/inventory.rs#L301), the `log_error` blocker | pass-29 L4 |
| [src/release_discovery.rs:202](../src/release_discovery.rs#L202), the re-pin refusal | pass-29 L2 |
| [src/stage.rs:223](../src/stage.rs#L223), the hash-mismatch message | pass-29 L3 |
| [src/mariadb_update/switch.rs:1605](../src/mariadb_update/switch.rs#L1605) | earlier |
| [src/mariadb_update/switch.rs:1630](../src/mariadb_update/switch.rs#L1630) | earlier |
| [src/update_check.rs:84](../src/update_check.rs#L84) (hidden feature) | earlier |

**Impact:** cosmetic. The GUI and CLI show text like "would undo              every change".

**Fix:**
- Add the `\` continuations.
- A unit test or clippy-style grep that refuses `"[a-z.;,] {6,}[A-Za-z(]` inside non-raw strings would stop it coming back.

### L13. A control character corrupts the build-script path in the installer README

**Where:** [installer/README.md](../installer/README.md), in the paragraph added by the pass-29 L5 fix. The `\b` in `scripts\build-gui-release.ps1` was saved as a real backspace byte (0x08). I confirmed this with `od -c`.

**Impact:** a copied path fails. This paragraph is the one that tells maintainers to re-wrap only through the full build script.

**Fix:** replace the byte with a backslash and `b`.

---

## Pass-29 fixes: re-check

All nine pass-29 fixes in the working tree do what the pass-29 remediation table says. This pass's L3, L4, L10 and L12 are side effects or gaps in them.

| Pass-29 item | Result on re-check |
| --- | --- |
| H1, PHP rollback blocked | **Sound.** A switch with preloads always backs up `httpd-xampp.conf` and records its hash. The legacy fallback now fires only for real legacy journals. A stale backup is overwritten before the journal is saved, and the finalize ordering is unchanged. |
| M1, accepted upgrade gets stuck | **Sound.** The guard covers the GUI path (`autopilot_recover` → `recover_with`). The heal only resets runs that aren't finalized. A stale accepted session can't match a new run, because preparation archives it. The message spacing is garbled (L12). |
| M2, HTTPS probes | **Sound against misuse.** Verification is skipped only for a literal loopback IP or `localhost`. Hosts-file names are still verified, the client has redirects off and no proxy, and reqwest lowercases `resolve` keys. Side effect: L3. |
| L1, `localhost` takeover | **Sound.** Lines of `httpd -S` that aren't vhost lines are skipped, and a non-zero exit falls back to the old check. Side effect: L6. |
| L2, silent re-pin | **Sound logic,** including the built-in 8.2.12 pin. Side effect: L4. |
| L3, antivirus locks on pin | **Sound.** The final rename retries and the `.part` file is cleaned up. The first `remove_file` on pin still has no retry, which is trivial. |
| L4, missing `log_error` | **Sound.** Key normalisation and last-wins handling match MariaDB's own behaviour, and the message is actionable. |
| L5, hand re-wrap | **Partly.** The MSI hash guard works. Gaps: L10 and L13. |
| L6, rollback folder suggestion | **Sound.** |

## Verification

All checks were run on the current working tree, with `CARGO_TARGET_DIR` set to the repo's `target`.

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline --no-fail-fast` | **Passed:** 1,155 passed, 0 failed, 22 ignored (opt-in), across 21 test binaries. This is the full-suite run that pass 29 said was still owed. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm audit` | 0 vulnerabilities. |
| `cargo audit` | Exit 0. The same 7 allowed warnings as in pass 28: unmaintained `chrono`, `proc-macro-error`, `zbus_names`, `zvariant` and `zvariant_derive`, and unsound `glib` and `rustix`. `chrono` has its own replacement plan ([CHRONO_REPLACEMENT_PLAN.md](CHRONO_REPLACEMENT_PLAN.md)). |

Not run in this pass: `npm run test:ui` and `tests\packaging_regression.ps1`. Pass 29 reports both passing on this tree.

## Areas reviewed and found sound

Most of these are hardening from earlier passes that held up on a fresh read.

- **Full upgrade:**
  - The promote marker is written before the rename, and `promote_finished_unrecorded` covers a crash after both copies.
  - `point_of_no_return_passed` is worked out from what's on disk, not from the run file.
  - The rollback journal resumes correctly after a crash between its renames.
  - Promote re-checks everything before it stops anything and again before it renames: the preview against production, carried content that went stale, retained copies, the backup, free space and links.
  - Finalize's delete needs the typed path, refuses overlapping or non-XAMPP folders, and renames to a deleting-prefix name before deleting.
  - The autopilot and wizard locks are cross-checked.
- **MariaDB:**
  - Before anything stops, the backup must be complete and verified.
  - The slow shutdown is confirmed, and only new log output counts as proof of it.
  - The data is copied while the server is stopped and checked by size, count and the hashes of critical files.
  - The journal is saved before each rename. The failed folder is never deleted on rollback.
  - Dumps use `--single-transaction --routines --triggers --events --hex-blob`, include `mysql` (users and grants), count only with the completion trailer, and are written through a bounded atomic writer.
  - The tablespace repair is journalled and verified by hash.
- **PHP and phpMyAdmin:**
  - `php.ini` is carried over byte for byte, so upload limits, opcache, Xdebug and the CA path survive.
  - Only thread-safe x64 builds are offered. NTS and x86 installs are blockers.
  - Lost modules are blockers, and the test web server proves Apache can load the build.
  - phpMyAdmin keeps `config.inc.php` and the blowfish secret, and won't delete a retained `tmp` that holds user files.
  - WordPress rollout writes only to test copies.
- **Local HTTPS, domains and health:**
  - The hosts file's encoding is kept (UTF-8 with or without BOM, UTF-16 LE/BE). Each install has its own block. Lines from the operator or from another install block a change and are never removed. Rollback merges only this install's domains back.
  - Every change is a transaction: `httpd -t` runs before and after, snapshots are checked by hash, and a crash between restore and restart is covered.
  - The authority's key is never saved. The authority is name-constrained with `pathlen 0`, and Windows store entries are matched by exact DER bytes.
  - Health counts only PHP fatal and parse errors, retries a regression before counting it, and needs a baseline from this session taken before the stop.
  - A port listing that fails counts as taken.
- **Platform:**
  - `normalized()` handles trailing dots, 8.3 names, junctions, SUBST and `\\?\` prefixes. The overlap check also compares volume serial and file index.
  - `atomic_write` uses the same folder, `create_new`, `sync_all` and a rename.
  - ZIP extraction validates names, rejects device names and alternate data streams, and caps entry count and size.
  - The downloader is HTTPS-only, including redirects, with size caps and per-read timeouts.
  - Subprocesses have timeouts and are killed on cancel, with L8 the exception.
  - Service state is read as numbers, so a non-English Windows doesn't matter.
  - Diagnostics redact secrets.
  - Every CLI command that changes production needs `--approve`, the typed `--confirm-root` and the environment opt-in.
- **Desktop and packaging:**
  - Long work runs off the UI thread.
  - Re-entrancy is refused both in the backend and in the UI.
  - Closing the window, and Windows shutdown, are blocked while a job runs.
  - Error paths don't show success text.
  - The CSP is strict, `withGlobalTauri` is off, and the capabilities are minimal.
  - Production opt-ins are stripped from settings on load and save.
  - The Inno wrapper needs admin, uses the matching AppMutex and maps msiexec exit codes.
  - OPERATOR.md's uninstall guidance (the authority and hosts lines stay behind) matches the code.

## Not established (not reported)

These came up in review, but I couldn't confirm them, or they look intentional:

- **Pre-existing `data\` in a prepared MariaDB tree:** the switch's `copy_tree(&data, &incoming/data)` would merge into a `data\` folder if the vendor ZIP shipped one. Current official winx64 ZIPs are believed not to, but I didn't verify this. A cheap guard: refuse when `incoming\data` already exists.
- **`php/extras/ssl/openssl.cnf`:** user edits are replaced by the new build's copy, per the documented "vendor wins" rule.
- **Empty phpMyAdmin folders:** empty `UploadDir` or `SaveDir` folders aren't recreated, because the inventory lists files only.
- **Restart Manager:** I didn't trace what Windows Installer's Restart Manager does to an idle open app during a `/passive` MSI upgrade. It's likely fine, because the close guard only blocks while a job runs.
- **WebView2:** the WebView2 bootstrapper needs internet if WebView2 is missing. Windows 11 ships with it.
- **Many vhosts:** health discovery stops at 30 vhost targets, so with many vhosts the HTTPS targets are the ones dropped. Pass 28 accepted this as documented bounded discovery.

## Limits of this pass

- This was a source review, plus the automated gate. Nothing was run against a real XAMPP install.
- The reviews read paths in depth but not every line. Finding nothing elsewhere doesn't approve every module.

## Suggested order of work

1. **Before committing the pass-29 work:** L12 (the four pass-29 messages), L13, L3, L4 and L10. They are small, and they belong to the fixes being committed.
2. **Before the first public release:** M1 and M2, then M4 and L1 together (both are about recovering newer MariaDB writes), then M3.
3. **Then the rest:** L2, L5 to L9 and L11, in any order.
4. **Finally:** bump the version and build through `scripts\build-gui-release.ps1` as usual.

## Remediation (2.0.30)

All 17 findings have a fix. Where the code can be tested, each also has a regression test. They ship in **2.0.30**, together with the pass-29 fixes, and still need VM qualification.

| ID | Fix | Test |
| --- | --- | --- |
| M1 | `production_rolled_back` now takes the run's `started_at`. It counts a rollback only if it is dated within this attempt (by the journal's session snapshot, or by a `RollbackProduction` record), and only if no stop is still waiting for its restart (`maintenance::pending`). ([steps.rs](../src/cutover_wizard/steps.rs), [run.rs](../src/autopilot/run.rs)) | `an_earlier_rollback_does_not_hide_a_later_attempt_that_left_production_stopped`. It fails without the fix. |
| M2 | A manual PHP rollback (`rollback_journal_manual`) first checks `component_program_block_reason` on `php` and on the kept folder, and refuses with "nothing was stopped". If the first rename still fails while the PHP is intact, it starts Apache again on that PHP. Every error now carries `apache_state_phrase`. The automatic rollback is unchanged. ([php_update/switch.rs](../src/php_update/switch.rs)) | `a_manual_rollback_that_cant_move_php_starts_apache_again` (Windows: an open handle blocks the rename). The test build's rename wait is now 1 s. |
| M3 | The live `mariadb-upgrade` limit is `max(30 min, 3 × rehearsal upgrade time)` (`live_upgrade_timeout`). The readiness text and the failure message both state the limit. ([prepare.rs](../src/mariadb_update/prepare.rs), [switch.rs](../src/mariadb_update/switch.rs)) | `the_live_upgrade_limit_grows_with_the_rehearsal` |
| M4 | The recovery copy accepts a bare MariaDB folder (`bin` and `data` at the top). It also accepts a `mysql-failed-*` folder directly inside the live install. Any other folder that overlaps the live install is still refused, and the source must still be stopped. The MariaDB result page offers **Start a recovery copy of this folder**, which opens the recovery screen with that folder filled in. The finalize refusal names both the GUI and the CLI route. OPERATOR.md is updated. ([recovery_copy.rs](../src/recovery_copy.rs), [inventory.rs](../src/mariadb_update/inventory.rs), [mariadb-update.ts](../ui/src/mariadb-update.ts), [recovery-copy.ts](../ui/src/recovery-copy.ts)) | `the_failed_mariadb_folder_a_switch_rollback_kept_can_be_copied`, plus two UI smoke checks (the button, and the field filled in). |
| L1 | The dump before a MariaDB rollback has no time limit, as normal backups don't. Cancel and the disk reserve still apply, and nothing is rolled back before the dump finishes. `DUMP_TIMEOUT` is removed. The no-dump message now says the writes stay in the `mysql-failed-*` folder and points to the recovery copy. The UI rollback warning says the same. | Existing dump tests still pass (they pass their own timeouts). `plan_dump` asserts the new wording. |
| L2 | `root_link_blocker` refuses a production folder that is itself a junction or symbolic link. It runs in `production_link_blocker` (preflight, cutover, wizard) and, together with the rollback folder's parent, in `validate_inputs`. ([cutover.rs](../src/cutover.rs), [autopilot/prepare.rs](../src/autopilot/prepare.rs)) | `a_production_folder_that_is_itself_a_junction_is_refused` (Windows, `mklink /J`) |
| L3 | HTTPS probes to this computer record the leaf certificate's SHA-256 (`tls_info`, new `certificate_sha256` field). After a full upgrade, a changed certificate is reported as a warning in the health-check summary. It isn't a regression. ([health.rs](../src/health.rs), [steps.rs](../src/cutover_wizard/steps.rs)) | `a_changed_https_certificate_is_a_warning_not_a_regression` |
| L4 | A pin downloads to `<zip>.pin-candidate`. The candidate replaces the cached ZIP only after the pin is approved and recorded. A preview fills an empty slot but never replaces an existing file. A refusal deletes the candidate. ([release_discovery.rs](../src/release_discovery.rs)) | Not unit-testable without the network. Covered by the existing pin-gate tests. |
| L5 | `guard_live_php` calls `ensure_no_full_upgrade_open_for(work_root, "changing PHP extensions")`. ([extension_repair.rs](../src/php_update/extension_repair.rs)) | One-line call to the helper Local HTTPS and the component switches already use. No new test. |
| L6 | The sites config, including `httpd -S`, is built before the hosts file is read. The hosts file is read again and rebuilt immediately before it is written. ([local_sites/mod.rs](../src/local_sites/mod.rs)) | Existing local-domain tests and UI smoke pass. |
| L7 | The MariaDB switch's two space gates use `checked_dir_size` and refuse before the stop if the data folder can't be measured. ([switch.rs](../src/mariadb_update/switch.rs)) | Existing switch tests pass. |
| L8 | `require_desktop_account` uses `output_with_timeout(PROBE_TIMEOUT)`. A timeout gives the existing "nothing was changed" refusal. ([elevation.rs](../src/elevation.rs)) | Existing tests pass. |
| L9 | CLI `stage` falls back to `discover::auto_detect_root()` for the overlap check when `--xampp-root` is absent. ([main.rs](../src/main.rs)) | No new test (CLI wiring). |
| L10 | A re-wrap refuses a dirty tree, apart from `release-hashes.json` itself. It works out the record from the compiled file before copying it into `release\`, then checks the copy's hash. ([build-inno-setup.ps1](../installer/build-inno-setup.ps1)) | The packaging regression passes. The re-wrap path needs the real `release\` folder and an Inno compiler, so it was not run. |
| L11 | `Assert-VersionsAgree` (in `release-guards.ps1`) compares `package.json`, `package-lock.json` (both entries), `tauri.conf.json`, both `Cargo.toml` files and both `Cargo.lock` entries. `build-gui-release.ps1` runs it before building. | A new case in `tests\packaging_regression.ps1` (a missed bump is refused). |
| L12 | The seven messages are fixed. | `tests/message_spacing.rs` scans the non-test source for the pattern. It caught a planted example, and ignored an intended `\n` indent. |
| L13 | The backspace byte is gone, and the path reads `scripts/build-gui-release.ps1`, matching the rest of the README. | — |

One possible cause of L12 and L13, for whoever edits these files next: when a shell heredoc is passed through some agent tool runners, the runner collapses `\` escapes. That turned `\` + newline continuations into space runs, and `\b` into a backspace. Edit strings that contain backslashes with an editor, not with shell-quoted scripts.

### Verification

| Check | Result |
| --- | --- |
| `scripts\check.ps1 -IncludeUiSmoke` (from `D:\...`) | **All checks passed**, including 1,162 Rust tests passed and 0 failed, and the UI smoke test. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `tests\packaging_regression.ps1` | Passed, including the new version-agreement case. |

`cargo fmt --check` still reports differences in files these fixes didn't touch, so formatting isn't enforced and nothing was reformatted.

### What the fixes do not cover

- **M1:** a crash in the middle of a rollback, before its journal records `restored`, is unchanged. It was never relabelled.
- **M2:** the pre-check sees programs *running from* `php`. It doesn't see handles held by programs elsewhere, such as an editor or a terminal's current folder. For those, the new restart path keeps the site up.
- **M3:** a rehearsal on hardware much slower or faster than the live run's still sets the limit. The 3× factor is a margin, not a guarantee.
- **L3:** a certificate change is a warning, not a blocker. A baseline taken before this change has no fingerprints, so nothing is compared until a new baseline is captured.
- **L6:** a write by another program during the short time between the second read and the write is still possible. That window is now milliseconds, not seconds.
