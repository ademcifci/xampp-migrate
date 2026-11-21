# Production readiness audit — pass 29

Date: 2026-11-21
Application: XAMPP Toolbox 2.0.28 (Windows CLI and desktop app, MSI plus Inno wrapper)
Repository HEAD: `54556bf`, plus the uncommitted "Start another upgrade" change in `ui/src/autopilot.ts`, `ui/index.html` and `ui-tests/smoke.mjs`
Method: six independent source reviews, one per area, reading each code path end to end from caller to callee. I then re-read the cited code for every finding below myself. No code was changed, nothing was built or run, and `D:\xampp` was not touched.

## Summary

| Severity | Count |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 1 |
| MEDIUM | 2 |
| LOW | 6 |

None of these can lose data permanently. The HIGH finding can leave Apache down with no way out in the app. Both MEDIUM findings leave the app stuck, or show a check result that is wrong. Fix H1 before you ship. Fix M1 and M2 before or soon after.

### Use case and how severity is ranked

The operator owns the machine, has full administrator access, and deliberately upgrades part or all of their own XAMPP stack. Elevation, stopping services, replacing files and editing the hosts file are all expected. An attacker who already controls the account is out of scope. What counts:

- data loss
- downtime that the app can't recover from
- writes to the wrong target
- "verified" or "success" reports that aren't true
- a recovery path that gets stuck

| Severity | Meaning here |
| --- | --- |
| CRITICAL | An intended workflow can cause substantial irreversible data loss. |
| HIGH | A plausible workflow causes sustained downtime or data risk, with no recovery in the app. |
| MEDIUM | A real defect that applies only in some conditions, with a practical workaround or recovery. |
| LOW | A bounded usability, diagnostic or provenance defect. |

Items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) are left out:

- trust on first use for new XAMPP releases
- the hidden "Check for updates"
- manual CI
- unsigned releases

The need for VM testing is also left out.

---

## HIGH

### H1. A PHP rollback can be permanently blocked, leaving Apache down

**Where:**
- [src/php_update/switch.rs:321-337](../src/php_update/switch.rs#L321-L337). `config_after_sha256` and `config_backup` are set only when the prepared `httpd-xampp.conf` differs from the live one. `preload` is always copied from the marker.
- [src/php_update/switch.rs:839-850](../src/php_update/switch.rs#L839-L850). The "legacy journal" fallback.
- [src/php_update/switch.rs:1017](../src/php_update/switch.rs#L1017). Finalize deletes `php-update-backup`.

**What goes wrong:**
1. The live `httpd-xampp.conf` already contains the managed `# BEGIN xampp-toolbox PHP DLL preloads` block. This is normal in two cases:
   - after a previous PHP switch that was finalized, because finalize deleted `work\php-update-backup`;
   - after any full upgrade, because [production_config.rs:74](../src/production_config.rs#L74) applies preloads to the promoted tree, and no backup ever existed.
2. The user switches to another build in the same line, for example 8.2.30 to 8.2.31. It needs the same preload set, so `reconcile` produces an identical file. The journal is saved with:
   - `preload` non-empty
   - `config_backup: None`
   - `config_after_sha256: None`

   That is exactly what an old journal, written before backups were recorded, looks like.
3. Any rollback from `NewInPlace` onwards treats it as an old journal. It looks for `work\php-update-backup\httpd-xampp.conf`, which doesn't exist, and fails with "the Apache configuration backup is missing or unreadable; restore it before retrying". This covers:
   - the automatic rollback after a failed `httpd -t` or a failed start;
   - the automatic rollback after a website regression;
   - a manual rollback during the rollback window.
4. The run stays at `NeedsRollback`, and every retry fails the same way. Finalize refuses too. If the new PHP stopped Apache from starting, the sites stay down until someone renames the `php` folders by hand. The error message tells the user to restore a backup that never existed.

**Variant that loses edits:** a switch that was rolled back but never finalized leaves `php-update-backup` behind. A later switch with an unchanged config then picks up that stale file. Because `config_after_sha256` is `None`, `config_to_restore` ([switch.rs:734-736](../src/php_update/switch.rs#L734-L736)) writes the stale file over the live config without comparing them. Any later edits to `httpd-xampp.conf` are lost.

**Why the tests miss it:** `recovery_reads_legacy_backup_and_refuses_a_missing_required_backup` only tests a real legacy journal.

**Fix:** add a journal schema version and use the legacy fallback only for old journals. For a current journal, `config_backup: None` means "config untouched, restore nothing". Or always back up `httpd-xampp.conf` and record its hash when `preload` is non-empty. Add a regression test that runs two same-line switches with the same preload set and then rolls back.

---

## MEDIUM

### M1. A finalize that fails part-way, followed by "Put my old XAMPP back", leaves the full upgrade stuck

**Where:**
- [src/autopilot/cutover.rs:733](../src/autopilot/cutover.rs#L733). `accept_promoted_install` is saved before the old install is renamed (`:745-760`, a 30 s `rename_with_retry`) and before `finalized_at` is saved (`:766`).
- [src/autopilot/cutover.rs:528-535](../src/autopilot/cutover.rs#L528-L535). `recover_with` treats `Completed` with `finalized_at = None` as recoverable.
- [src/cutover_wizard/steps.rs:2251](../src/cutover_wizard/steps.rs#L2251). The rollback is refused because `accepted_at` is set.
- [src/autopilot/cutover.rs:496-506](../src/autopilot/cutover.rs#L496-L506). The error branch of `roll_back` then sets `NeedsRollback`.

**What goes wrong:**
1. The user ticks "delete my old install" and clicks Finalize.
2. The rename fails. An Explorer window, an editor or an antivirus scan holding a handle inside the rollback folder is enough. A crash between `:733` and `:766` has the same effect.
3. The run is now accepted but not finalized, so the finish page still offers "Put my old XAMPP back".
4. Clicking it is refused, which is correct because nothing is stopped. But the run is now recorded as `NeedsRollback`.

From then on every route out is refused:
- Finalize needs `Completed`.
- Recover repeats the same refused rollback.
- A new cutover, a new preparation and component updates are all blocked by `open_full_upgrade` and `new_attempt_blocker`.

The new XAMPP keeps running, but the app says production "needs a rollback". The only way out is to delete `autopilot-run.json` by hand, and the app never says so.

**Fix:**
- In `recover_with`, refuse before `roll_back` when the session is accepted, and leave the state as `Completed`.
- Hide "Put my old XAMPP back" once the session is accepted. Or treat an accepted session as finalized, with "finish deleting the old install" as the only action left.

### M2. Health checks can't pass an HTTPS probe, so HTTPS sites are silently left out of regression checks

**Where:**
- [Cargo.toml:41](../Cargo.toml#L41). reqwest uses `rustls-tls`, which trusts only the bundled webpki roots. It has no native-certs or platform verifier.
- [src/health.rs:724-728](../src/health.rs#L724-L728). The probe client checks certificates as normal. `danger_accept_invalid_certs` is set only on the redirect follower, at `:731-735`.
- [src/health/vhosts.rs:30-63](../src/health/vhosts.rs#L30-L63). Each `SSLEngine on` vhost becomes `https://127.0.0.1:<port>/` with a `Host:` header.

**What goes wrong:** every HTTPS probe to this machine fails the TLS handshake, for two reasons:
- The issuer is XAMPP's stock self-signed certificate or the app's local authority, and rustls never reads the Windows store.
- The URL is an IP, so no SNI is sent.

The probe fails in the baseline, and the comparison only looks at probes that passed in the baseline ([health.rs:1399](../src/health.rs#L1399)). So HTTPS sites are dropped from the comparison without any message.

Example: a full upgrade doesn't carry an HTTPS vhost's certificate across, and browsers refuse the site. Health still reports no regressions.

The reverse also happens. With a weak baseline and an `https://` URL in `health-probes.json`, `weak_baseline_post_cutover_failures` reports that URL as failing after every cutover, which pushes the user to acknowledge it or roll back when nothing is wrong.

**Fix:**
- Probe HTTPS loopback targets with `.resolve(host, 127.0.0.1:port)` so SNI is sent, and trust the recorded local authority after `check_tool_authority` has checked it.
- If that still fails, probe without verification and label the result "certificate not verified" rather than counting it as a hard failure.
- Tell the operator when a baseline probe was excluded from the comparison.

---

## LOW

### L1. Adding the first local domain can take over `http://localhost/`

**Where:** [src/local_sites/mod.rs:1088-1090](../src/local_sites/mod.rs#L1088-L1090). The code decides whether to add a default `localhost` vhost by reading only `extra/httpd-vhosts.conf`.

**What goes wrong:**
- Suppose the operator's `*:80` vhosts are in another included file. Health already supports that layout ([health.rs:624-627](../src/health.rs#L624-L627)). The first local domain then adds `ServerName localhost` pointing at `htdocs`, and `http://localhost/` stops serving the operator's app.
- The reverse happens when `httpd-vhosts.conf` is there but its `Include` is commented out.

`check_served` checks only the new domain, so nothing notices.

**Fix:** decide from Apache's own vhost map (`httpd -S`, which `check_served` already uses), or check `http://localhost/` before and after the change inside the transaction.

### L2. Re-pinning a version silently replaces an existing, trusted hash

**Where:**
- [src/release_discovery.rs:204](../src/release_discovery.rs#L204). `pin_version_expecting` never looks up the existing pin.
- [src/release.rs:80-90](../src/release.rs#L80-L90) and [:111-123](../src/release.rs#L111-L123). A pinned entry overrides the built-in one, and `pin_release` replaces it without comparing.

**What goes wrong:** `release pin 8.2.12 --approve`, or Pin in the GUI, on a version that is already pinned replaces its SHA-256, including the built-in, independently checked 8.2.12 value. The new hash comes from whatever the mirror serves now. The only cross-check is the MD5 from the same host. The new hash is presented like any first pin, and nothing says that a different hash used to be trusted.

AR-1 accepts trust on first use for a *new* release. This case throws away evidence the app already has, so it is outside AR-1.

**Fix:**
- If a pin exists for the version with a different SHA-256, refuse unless `--expected-sha256` matches or `--replace-existing-pin` is passed.
- At minimum, show both hashes.

### L3. The pin download doesn't handle antivirus locks the way stage does

**Where:**
- [src/release_discovery.rs:229-235](../src/release_discovery.rs#L229-L235). Pin deletes the cached zip and downloads it again.
- [src/release_discovery.rs:307-313](../src/release_discovery.rs#L307-L313). `read_header` is a plain `File::open`, with none of the retries or `archive_locked_hint` that [stage.rs:381-390](../src/stage.rs#L381-L390) has.
- [src/jobs.rs:387-390](../src/jobs.rs#L387-L390). The final `rename(&part, dest)` has no retry. If it fails, the `.part` file is left behind.

**What goes wrong:** Defender scans the new ~150 MB zip. Pin fails with a bare "Access is denied". Each retry downloads the file again and triggers the same scan.

**Related:** when a cached zip fails its SHA-256 check, [stage.rs:221-226](../src/stage.rs#L221-L226) says "Do not extract" but doesn't say to delete the file. Every retry reuses the same bad file.

**Fix:**
- Reuse stage's `read_header`, or its retry and hint.
- Use `replace_with_retry` for the rename, and delete `.part` when the rename fails.
- Name the file to delete in the hash-mismatch message.

### L4. A MariaDB switch can stop the server and then fail every time when `my.ini` doesn't name an error log

**Where:**
- [src/mariadb_update/switch.rs:357-366](../src/mariadb_update/switch.rs#L357-L366) and [src/mariadb_update/shutdown.rs:71-75](../src/mariadb_update/shutdown.rs#L71-L75). Both fall back to `data\mysql_error.log`.
- `inventory.rs` has no check for `log_error`.

**What goes wrong:** with no `log_error`, or a bare `log-error` flag, which the empty filter throws away, MariaDB writes to `<datadir>\<HOSTNAME>.err`. If an old `mysql_error.log` is still there, the readability check passes. Then:
1. The switch sets `innodb_fast_shutdown=0` and stops the server.
2. It finds no new lines in the stale file, and refuses with "does not prove a clean shutdown".
3. Rollback restarts the old server.

Data is safe, but each retry costs a full slow-shutdown outage, and the message blames the database instead of `my.ini`. The rehearsal pins its own `log_error`, so it doesn't catch this.

**Fix:** treat a missing or empty `log_error` as a blocker in the MariaDB check, or ask the running server for `@@log_error` before stopping it.

### L5. The 2.0.28 setup.exe hash was recorded by hand, outside the release script

**Where:**
- [release-hashes.json:34-39](../release-hashes.json). The `bootstrapper_repackage` block. No script writes it.
- [scripts/build-gui-release.ps1](../scripts/build-gui-release.ps1) and [installer/build-inno-setup.ps1](../installer/build-inno-setup.ps1).

**What happened:** the main artifacts came from a clean build of `b19d826` by the release script. The Inno setup.exe was then recompiled on its own with Inno 7.1.1 at `ea5da37`, and its hash and the `bootstrapper_repackage` block were committed by hand in `54556bf`. That breaks the CLAUDE.md rule: "never build a release any way other than this".

The current files do match the recorded SHA-256 values, and the `.iss` file didn't change between the two commits. So this release is believed to be correct, but nothing checks by machine which MSI is inside the setup.exe.

**Fix:**
- Re-wrap only through `build-gui-release.ps1`, for example with a `-RewrapOnly` switch.
- Or make `build-inno-setup.ps1` refuse an MSI whose hash differs from `release-hashes.json`, and have it write `embedded_msi_sha256` and the compiler version itself.

### L6. "Start another upgrade" (uncommitted) suggests a rollback folder based on Settings, not on the run

**Where:**
- [ui/src/autopilot.ts:2055](../ui/src/autopilot.ts#L2055) calls `suggest_rollback_path`.
- [src-tauri/src/commands.rs:1248](../src-tauri/src/commands.rs#L1248) works from the saved `xampp_root` setting, not from `run.inputs.production_root`.

The command exists and is registered ([src-tauri/src/lib.rs:158](../src-tauri/src/lib.rs#L158)). The two folders normally match, because preparation copies the run's folders into Settings. If Settings was later pointed at another install, the suggestion sits next to the wrong folder. If Settings is empty, the call fails and the old, taken path is kept.

The impact is bounded: `validate_inputs` refuses a folder that already exists or is on another drive. Reusing `run.inputs` after finalize is otherwise sound.

**Fix:** pass `run.inputs.production_root` to a variant of the command.

**Also:** this change isn't in any shipped binary. `release/` was built from clean `b19d826`. Commit it and rebuild through the release script before shipping it.

---

## Areas reviewed and found sound

These areas were reviewed and found sound. Most are hardening from earlier passes that held up on a fresh read.

- **Full upgrade:**
  - The promote marker is written before the rename. Crashes between renames, and before the step is recorded, are recovered.
  - The rollback journal is idempotent.
  - Before stopping anything, `check_ready` re-checks the preview against production and checks that the rollback folder is free.
  - The autopilot and wizard locks hold the per-work-root `Global\` mutex, so the GUI and CLI can't race.
  - Finalize's delete needs the typed path and elevation, refuses overlapping or non-XAMPP folders, and renames to a deleting-prefix name before deleting.
- **MariaDB:**
  - The dumps list every database from the server and include routines, triggers and events. A dump counts only if it has the completion marker, and the server is confirmed by `@@datadir` first.
  - The slow shutdown is proven from new log output. The data is copied while the server is stopped and checked by hash.
  - `mariadb-upgrade` runs with a timeout. The my.ini carry-over is repaired with `mysqld --help --verbose` against scratch data.
  - Unsupported layouts are blocked: external tablespaces, junctions, encryption and Galera.
  - Passwords never go on a command line.
- **PHP and phpMyAdmin:**
  - Path rewriting respects folder boundaries (`D:\xampp` never matches `D:\xampp2`).
  - Extension and INI changes between versions are detected.
  - The Apache module wiring and preload reconciliation are correct.
  - `config.inc.php` and custom files are carried over, and a `tmp` folder that holds user exports is never deleted.
- **Local HTTPS and domains:**
  - The authority's private key is never saved, and the authority is name-constrained with `pathlen 0` and a 398-day lifetime.
  - `server.key` is protected by an ACL.
  - The hosts file's encoding is kept, it is written atomically with retries for antivirus locks, and only this install's lines are changed.
  - Vhost paths and names are validated, protected folders are refused, and every change runs `httpd -t` and can be rolled back.
- **Platform:**
  - ZIP extraction rejects path traversal, alternate data streams, device names and oversized archives.
  - No process is killed by name. Ownership is checked by PID, image and creation time.
  - Service state is read as numbers, so a non-English Windows doesn't matter.
  - Elevation quotes arguments correctly and passes only allow-listed environment variables.
  - Downloads are HTTPS-only and capped in size.
  - Destructive CLI commands need `--approve --confirm-root`.
- **Desktop and packaging:**
  - The CSP is strict and `withGlobalTauri` is off.
  - The capabilities are `core`, `dialog` and `opener` only. `opener` is limited to http and https URLs and to known folders.
  - No untrusted text is set with `innerHTML`.
  - Settings are written atomically, and opt-ins for production writes are stripped on load.
  - The Inno wrapper handles the msiexec exit codes and has the right mutex.
  - The release script refuses a dirty tree and checks the app inside the MSI against the built binary.
  - All five files in `release/` match `release-hashes.json`.

## Limits of this pass

- This was a source review only. I didn't run `cargo test`, clippy or the UI smoke test, or refresh `cargo audit` and `npm audit`. The current state of those is in pass 28.
- The reviews read a sample of paths in depth. Finding nothing elsewhere doesn't approve every module.

---

## Remediation (working tree after 2.0.28, not yet released)

All nine findings have a code fix and, where the code is testable, a regression test. Nothing is committed, the version is still 2.0.28, and the shipped 2.0.28 binaries don't contain these fixes. They need a version bump and a release build through `scripts\build-gui-release.ps1`, plus VM qualification.

| ID | Fix | Test |
| --- | --- | --- |
| H1 | A switch with preload lines now always backs up `httpd-xampp.conf` and records its hash, even when the file doesn't change (`config_backup_needed`, [switch.rs](../src/php_update/switch.rs)). Rollback then never mistakes a current journal for a legacy one, and a stale backup from an earlier switch is overwritten. | `a_switch_with_preloads_records_a_backup_even_when_the_config_is_unchanged`, `rollback_works_when_preload_lines_were_already_in_the_unchanged_config` |
| M1 | `recover_with` refuses an accepted upgrade before attempting a rollback, with a message pointing at Finalize. It also heals a run an older build left at `NeedsRollback` back to `Completed`. ([cutover.rs](../src/autopilot/cutover.rs)) | `recovering_an_accepted_upgrade_is_refused_without_wedging_the_run` |
| M2 | HTTPS probes to this computer skip certificate checks (the traffic never leaves the machine) and use the site's name as SNI through `.resolve()`. HTTPS to another computer is still verified. ([health.rs](../src/health.rs)) | `https_pages_on_this_computer_are_requested_by_name_so_sni_is_sent` |
| L1 | The default `localhost` vhost is decided from `httpd -S`, which sees every included file and ignores a commented `Include`. It falls back to the old file check if `httpd -S` can't run. ([local_sites/mod.rs](../src/local_sites/mod.rs)) | `a_vhost_in_any_included_file_keeps_localhost_as_its_default` |
| L2 | Pinning refuses to replace an existing pin (including the built-in 8.2.12) with a different hash, unless the operator supplied that hash with `--expected-sha256` (GUI: Expected SHA-256). No new flag. ([release_discovery.rs](../src/release_discovery.rs)) | `an_existing_pin_is_replaced_only_with_an_independently_supplied_hash` |
| L3 | The pin path now uses stage's header read and its antivirus-lock hint. The download's final rename retries and removes the `.part` file if it still fails. The stage hash-mismatch message names the file to delete. ([jobs.rs](../src/jobs.rs), [stage.rs](../src/stage.rs)) | Covered by existing stage and jobs tests. No new test. |
| L4 | A `my.ini` with no `log_error` (absent, empty or bare) is now a blocker at preparation, before any server is stopped. ([inventory.rs](../src/mariadb_update/inventory.rs)) | `a_my_ini_without_an_error_log_blocks_before_the_server_is_stopped`. The shared fixture now carries XAMPP's stock `log_error` line. |
| L5 | `build-inno-setup.ps1` now refuses to re-wrap an MSI that differs from the one `release-hashes.json` records, and writes the new setup hash and the `bootstrapper_repackage` entry itself. `build-gui-release.ps1` passes `-Fresh` and records `setup_embeds_msi_sha256`. ([installer/README.md](../installer/README.md) updated.) | Both scripts parse cleanly and the existing packaging regression passes. The re-wrap path with a real Inno compiler was not run. |
| L6 | `suggest_rollback_path` takes an optional `installRoot`, and "Start another upgrade" passes the run's own production folder. ([commands.rs](../src-tauri/src/commands.rs), [autopilot.ts](../ui/src/autopilot.ts)) | UI smoke passes. Its mock ignores the argument. |

### Verification

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline --no-fail-fast` | All pass except 3 inventory tests, which failed because of the L4 fixture. The fixture was fixed and the 146 `mariadb_update` tests then passed. The five environment-dependent failures listed in pass 28 passed in this run. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | Passed. |
| `npm run test:ui` (from `D:\...`) | Passed. |
| `tests\packaging_regression.ps1` | Passed. |

I didn't re-run the whole workspace suite after adding the last test and fixture change. I ran only the `mariadb_update` tests, so a final full run belongs in the release gate. `cargo fmt --check` reports differences in files these fixes didn't touch, so formatting isn't enforced and I didn't reformat anything.

### What the fixes do not cover

- **M2:** probes that failed in the baseline are still left out of the comparison without telling the operator. The fix makes HTTPS probes work, so this now matters only for pages that really fail before the upgrade.
- **L1:** a virtual host written directly in `httpd.conf` is not counted as another vhost. That keeps the old behaviour for that rare layout, and avoids treating Apache's main server as a vhost.
- **L4:** this blocks a `my.ini` that the old code accepted. A user with no `log_error` now has to add one (XAMPP's stock file has it) before the MariaDB update will prepare.
- **L5:** the `-Fresh` switch is trusted, so a hand-run with `-Fresh` skips the check. That is by design: the full build script is the only caller.
