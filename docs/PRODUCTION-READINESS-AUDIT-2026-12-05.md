# Production readiness audit, 2026-12-05 (3.5.2)

## Remediation follow-up, 2026-12-05

The original findings below describe the audited 3.5.2 source. The remediation fixes are:

| ID | Resolution |
| --- | --- |
| M1 | The pre-stop gate adds snapshot, htdocs resync and promote requirements on a shared drive, with one margin. A regression covers individually sufficient but collectively insufficient space. |
| L1 | Promote uses checked sizes; rebuild refuses an unreadable fallback folder instead of undercounting it. |
| L2 | An unfinished rollback journal for this session keeps the promote marker active so recovery can finish after both renames. A regression covers this crash point. |
| L3 | Repair-created `mysql/db.TMD` and Aria logs are allowed and preserved outside the live datadir before recovery restores the backup. Recovery tests cover the temp file and still reject unrelated new files. |
| L4 | Opening the wizard from an automatic upgrade reloads saved settings before showing the wizard, discards stale drafts and explains the discard. A UI regression covers the handoff. |
| L5 | Failed cleanup names services it could not delete, retains their records and gives removal instructions. Covered by a fake-service regression; operator docs now describe failed cleanup. |
| L6 | Closed: both jobs in [CI run 12](https://github.com/ademcifci/xampp-migrate/actions/runs/47447622558) passed for the existing 3.5.2 release source. [PR #1](https://github.com/ademcifci/xampp-migrate/pull/1) merged into main as `10945bc`; `v3.5.2` was pushed at the recorded build commit `bfa1c1d`, verified as an ancestor of main. README now requires green CI, inclusion in main and a tag on the exact recorded build commit before publishing. |
| L7 | New release records include `tests_ran`; skipped or unrecorded gates report STALE. Status checks include build.rs, vite.config.ts, notices and release scripts. Packaging regressions exercise gate evidence and committed/uncommitted build-input changes. The obsolete CI comment is corrected. |
| L8 | XAMPP filenames, versions, SourceForge URLs and hashes are validated before archive access. MariaDB URLs must match its vendor URLs and hashes must be 64 hexadecimal characters. Regression tests cover damaged pins. |

The Servers table also keeps primary buttons compact and hides secondary actions in a floating More popover, with a chevron that reflects its expanded state. Opening it leaves row height unchanged; Escape, outside clicks, scrolling, resizing and navigation dismiss it. UI regressions check visibility, row height, button height, keyboard access and placement in a narrow viewport.

Validation: the canonical 3.5.3 release script completed from clean commit `4ecf3cc`, with all gates enabled: 1,732 library tests, the integration suites and 51 desktop-library tests, formatting, workspace Clippy with warnings denied, dependency audits, packaging regressions, the third-party-notices check, the UI build and the full UI suite including the final chevron change. All five artifact hashes and sizes match `release-hashes.json`; GUI and CLI copies match `target/release`, `tests_ran` and `msi_payload_matches_exe` are true, and the Inno wrapper embeds the recorded MSI. GitHub CI and merge for these new fixes are tracked in [PR #2](https://github.com/ademcifci/xampp-migrate/pull/2); VM installation and live-upgrade qualification remain outstanding.

## Original audit

**Verdict: ready for its use case, with no critical or high findings.** The code that changes a live install still checks before it acts, journals before each destructive step, and rolls back based on what is on disk. One MEDIUM finding can cost the user a full but pointless outage on the most common disk layout. The LOW findings are recovery dead ends that need two failures, wording, and release hygiene. None of them loses htdocs or database data.

- **Application:** XAMPP Toolbox 3.5.2. HEAD is `8772a23` on `ui/full-ui-review-improvements`. The release artifacts were built from `bfa1c1d`.
- **Use case applied:** one person, administrator of their own machine, updating part or all of their own XAMPP stack. Hostile local users are out of scope.
- **Excluded:**
  - everything in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) (AR-1 to AR-7);
  - unsigned releases;
  - VM qualification.
- **Scope:** everything changed since pass 44 (`0208d82`: Tomcat `server.xml` reading, kept-PHP stray entries, the Services wording and the 3.5.1/3.5.2 UI), plus a fresh read of:
  - the full-upgrade cutover and rollback (`src/cutover_wizard/`, `src/autopilot/`, backups and recovery copies);
  - the per-component switch and rollback paths (PHP, MariaDB, phpMyAdmin with storage repair, Tomcat, Mailpit, Install as services);
  - downloads and extraction;
  - the release scripts and installer config.
- **Not changed:** no source files, `D:\xampp` or services. Tests weren't rerun here; the 3.5.2 release gate passed them (1,727 library tests and the UI suite).

## Summary

| Severity | Count | IDs |
| --- | ---: | --- |
| CRITICAL | 0 | |
| HIGH | 0 | |
| MEDIUM | 1 | M1 |
| LOW | 8 | L1–L8 |

| ID | Title |
| --- | --- |
| M1 | The pre-stop space checks don't add up when the work folder and XAMPP share a drive |
| L1 | Promote's last space check counts unreadable files as zero bytes |
| L2 | A failed final rollback-journal write leaves recovery stuck |
| L3 | A storage repair that is cut short leaves a temp file that blocks both recovery routes |
| L4 | Kept Settings drafts can be saved over the automatic run's settings |
| L5 | A failed Install as services says it removed services it couldn't delete |
| L6 | 3.5.2 is not on `main`, has no tag and hasn't run in CI |
| L7 | The release record and `release-status.ps1` miss some inputs |
| L8 | The XAMPP and MariaDB pin files get no shape check |

## CRITICAL

None.

## HIGH

None.

## MEDIUM

### M1. The pre-stop space checks don't add up when the work folder and XAMPP share a drive

**Where:** `src/cutover_wizard/steps.rs`:
- `:2729-2733` passes `check_before_stop_resources`, at `:3027-3034`, the work drive's free space.
- `:2758-2762` separately runs `require_free_space(production_root, promote_copy_bytes_before_stop(..))`, at `:2996-3010`.

**What happens:** before production is stopped, the wizard runs two checks against the same free figure:
- The work drive must hold `mysql/data + htdocs + margin`, for the cold snapshot and the htdocs resync.
- The XAMPP drive must hold `programs + htdocs + mysql/data + margin`, for the promote copy.

Nothing adds the two together when `disk::same_drive(work, production)` holds. That is the usual layout, and the app suggests it: a work folder next to `D:\xampp`.

**Why it matters:**
1. With a 5 GB datadir and 8 GB free on a shared drive, both checks pass and production is stopped.
2. The cold snapshot takes about 5 GB.
3. Promote's re-check at `steps.rs:1585-1593` then correctly refuses before the rename.

The user has sat through the whole outage for nothing. The datadir-sized `mysql-data-recovery` snapshot stays on the drive, so the next attempt runs short the same way. The preflight's `disk_checks` (`src/autopilot/preflight.rs:215`) does add things up for a shared drive, but it can run days before the cutover.

**Fix:** in `check_before_stop`, when `same_drive(work_root, production_root)` holds, call `require_free_space` once with the sum (cold snapshot + htdocs resync + promote copy + one margin), in place of the two separate checks. Add one unit test where each need fits on its own but their sum doesn't.

## LOW

### L1. Promote's last space check counts unreadable files as zero bytes

**Where:** `src/cutover_wizard/steps.rs:1580-1582` uses `crate::disk::dir_size(&preview) + crate::disk::dir_size(&db_snapshot)`. `dir_size` at `src/disk.rs:56-64` drops errors with `filter_map(|e| e.ok())`. That breaks the rule at `disk.rs:66`: "Space gates must not treat an unreadable entry as zero bytes".

The same pattern appears in:
- `src/cutover_wizard/rebuild.rs:354`, used as the upper bound for unsized tables;
- `src/autopilot/preflight.rs:207-208`, which is advisory.

**Why it matters:** this is the last check before the point of no return. If antivirus or a locked file hides part of the tree, the check under-counts. The robocopy after the rename can then run out of space. The rename rollback recovers, but a partly copied displaced tree is left filling the drive.

**Fix:** use `checked_dir_size(..)?` at `steps.rs:1580-1581` and `rebuild.rs:354`, and refuse on error, as the pre-stop check at `:3001-3009` already does.

### L2. A failed final rollback-journal write leaves recovery stuck

**Where:**
- `src/cutover_wizard/steps.rs:1802-1806` (`marker_is_stale`)
- `:1812-1815` (`promote_changed_production`)
- `:2370` (the "Skipped" path of `run_rollback_with`)
- `:2501-2511` (`rollback_restart_pending`)
- `:2678-2679` (the final `atomic_write` that sets `restored = true`)

**Scenario:** this needs two failures.
1. The session save after the promote rename fails, so the session on disk has `promote_live_completed = false`. The marker is written.
2. Rollback then completes both renames.
3. The final journal write at `:2679` fails (a full or locked disk) or the process dies there.

**On retry:**
- The rollback folder is gone and production exists, so `marker_is_stale` is true.
- `rollback_restart_pending` needs `restored == true`.
- So `run_rollback_with` returns "Skipped: no live promote" and never reaches `restore_rollback_files`, which handles a "both renames done" state (`:2600-2611`, `:2673`).
- Meanwhile `recovery_pending` (`:1854`) still returns true because the journal isn't restored. Other operations stay blocked, and the services the rollback stopped stay stopped.

**Fix:** in `marker_is_stale`, return false when `rollback-recovery.json` exists with the same `created_at` and `restored == false`. Rollback then goes back through `restore_rollback_files` and finishes the journal. Add a test for this crash point.

### L3. A storage repair that is cut short leaves a temp file that blocks both recovery routes

**Where:** `src/phpmyadmin_update/storage_repair.rs:519-542`, `require_unchanged_unrepaired_data`. The `repair_target` exemption (`:521-528`, covering `mysql/db.mad`, `mysql/db.mai` and `aria_log*`) applies only to the "changed" comparison. The "appeared" test at `:539` refuses any new file:

```rust
|| live.files.iter().any(|e| !known.contains(&e.path))
```

It is called by `recover_with` (`:590`) and by a resumed repair (`:842`).

**Scenario:** `aria_chk --recover` (`:1019-1030`, `:1226`) rebuilds the data file through a temporary file next to it (`mysql/db.TMD`, as Aria and MyISAM repair do). The tool can be killed before it cleans up:
- by the 300 s timeout at `:1049-1051`;
- by the app crashing or closing, because `end_with_this_process` ties the tool to the app.

The error then tells the user to use **Put the database back and start MariaDB**. That refuses with "database files … appeared since the backup; MariaDB may have run again". Resuming refuses the same way. MariaDB stays stopped, and the message wrongly suggests newer writes are at risk. No data is lost, because the backup is kept, but the only way out is to delete the file by hand. This is rare: `mysql.db` is small, so a timeout is unlikely.

**Fix:**
- Add `mysql/db.tmd` to `repair_target`.
- Apply `repair_target` to the "appeared" test too: `!repair_target(&e.path) && !known.contains(&e.path)`.
- Have `recover_with` move a stray `db.TMD` aside before restoring.
- Add a test: a killed repair that leaves `db.TMD`, then recover.

### L4. Kept Settings drafts can be saved over the automatic run's settings

**Where:**
- `ui/src/main.ts:2063-2066`. Since `ee4da80`, `loadSettings` returns early when the form has unsaved edits (`formAtRequest !== formBaseline`).
- `main.ts:1745`, where the automatic upgrade's **Open the step-by-step wizard** calls `loadSettings()` so the form picks up the settings the automatic run saved (`src-tauri/src/autopilot_commands.rs:686`).
- Every wizard run and **Rollback** then calls `saveSettings()` first (`main.ts:2572`, `:2717`, and `runAction` at `:1466`).

**Scenario:**
1. The user leaves an unsaved edit in Settings and starts the automatic upgrade.
2. They then open the wizard from it, for example to roll back.
3. The stale draft is saved over the automatic run's settings.

If the draft changes a folder, `guard_folder_change` (`src-tauri/src/commands.rs:399-409`) refuses because the full upgrade is open. So **Rollback** fails with a folder-change error at the moment the user needs it, until they discard the draft. If the draft changes other fields, it is saved silently. The guard keeps this safe, but it is a confusing dead end at rollback time.

**Fix:** in the `openCutoverWizard` path, reload unconditionally: discard the draft, and say so in the status line. Or have wizard and rollback actions skip `saveSettings()` when the saved settings belong to an open full upgrade.

### L5. A failed Install as services says it removed services it couldn't delete

**Where:** `src/service_setup.rs:279-291`:

```rust
let _ = env.stop(&server.name);
if env.delete(&server.name).is_ok() { record.services.retain(..) }
…
"{m}\n\nThe services this run created were removed again."
```

**Why it matters:** if `sc delete` fails (for example, the service is marked for deletion or a handle is open), the record correctly keeps the entry. But the message says the services were removed. A leftover `Apache2.4` or `mysql` service then clashes with the next install attempt and with the Control Panel, with no hint why. GUI.md and OPERATOR.md repeat the "deletes what that run created" promise.

**Fix:** collect the names whose `delete` failed. When the list isn't empty, say "couldn't remove X; it is still recorded, so use Remove services or `sc delete X`". Add a fake-env test where delete fails.

### L6. 3.5.2 is not on `main`, has no tag and hasn't run in CI

**Where:** `release-hashes.json` records commit `bfa1c1d`. `main` is at `09574f5`, 4 commits behind HEAD. There is no `v3.5.2` tag (`v3.5.0` and `v3.5.1` exist). `.github/workflows/ci.yml` runs on pushes to `main` and on pull requests. Pass 44 L4 was closed today by fast-forwarding `main`, and it has drifted again with the very next release.

**Why it matters:** the published 3.5.2 binaries map to a commit that CI hasn't tested, and no tag makes its source easy to find. The local gate did pass.

**Fix:** open a pull request or merge into `main`, confirm CI is green, then `git tag v3.5.2 bfa1c1d` and push. Add "tag and merge" to the release checklist in NEXT_SESSION.md or README.md.

### L7. The release record and `release-status.ps1` miss some inputs

**Where:**
- `scripts/build-gui-release.ps1:143-154`: the `release-hashes.json` payload doesn't record whether `-SkipTests` was used. A skipped-test build only prints a warning, and its record looks identical to a gated one.
- `scripts/release-status.ps1:18`: `$paths` omits `build.rs` (which embeds the commit and dirty flag), `vite.config.ts` and `THIRD-PARTY-NOTICES.txt` (itself a released artifact). Editing any of them after a build still reports CURRENT.
- Nit: `scripts/check.ps1:55` still says "CI is manual-only". AR-3 has since been closed.

**Fix:** add `tests_ran = -not $SkipTests` to the payload, and have `release-status.ps1` report STALE when it is false. Add the three paths to `$paths`. Fix the comment.

### L8. The XAMPP and MariaDB pin files get no shape check

**Where:**
- `src/stage.rs:196-207`: `layout.work_root.join(&release.zip_name)`, then `download_file(&release.download_url, …)`.
- `src/mariadb_update/release.rs:526-540` checks `zip_name`, but not `download_urls` beyond the `https://` filter at `:570`, nor the format of `expected_sha256`.

The PHP, Tomcat, phpMyAdmin, Mailpit and Xdebug pins are all checked for the vendor host and a 64-hex hash (for example `src/php_update/release.rs:456-485`, `src/tomcat_update/release.rs:364`).

**Why it matters:** this is mainly about consistency and robustness. A hand-edited or damaged `known-releases.json` with an absolute `zip_name` makes `work_root.join` drop the work folder, so the download is written elsewhere. A wrong URL with a matching hash is accepted for MariaDB. Tampering by another program is outside this threat model, but a damaged pin file isn't.

**Fix:**
- XAMPP: before downloading, require `zip_name` to be a plain file name matching `xampp-windows-x64-{v}-…zip`, and `download_url` to be the SourceForge URL built from it.
- MariaDB: require `download_urls` to be a subset of the URLs that `release_for` builds, and `expected_sha256` to be 64 hex characters.

## Verified OK

- **Pass 44 fixes are in place:**
  - M1: `scriptError` now decides by `instanceof` (`ui/src/diagnostics.ts:77-81`), so backend text quoting a PHP `TypeError:` is shown in full.
  - L1: stray `php-versions` entries are listed as ignored, and preflight names them (`src/php_update/kept.rs:254-260`, `:332-335`), with a test.
  - L2: the Remove services message says both servers are stopped (`src/service_setup.rs:455`), with a test.
- **Tomcat `server.xml` reading** (`src/modules_tomcat.rs:15-55`): entity refusal is now limited to the `Server` and `Connector` attributes that are actually read. A test covers stock XAMPP's `AccessLogValve` `&quot;`, and entities in read attributes are still refused.
- **Cutover promote and rollback:**
  - The marker is written before the rename. Copy failures after the rename write the incomplete marker.
  - The rollback journal is written before the first rename (`steps.rs:2649`), with directory-identity checks on retry.
  - A cross-volume rename is refused before anything stops (`:3021-3026`).
  - Rollback is refused after acceptance (`:2380-2387`).
  - Finalize checks overlap, nesting and `is_probable_xampp` before deleting.
- **Backups:** a verified backup is required before the stop (`steps.rs:3037-3050`). A failed backup removes only the folder it created. The latest-backup pointer is confined to the work folder.
- **MariaDB switch:** the new server runs on a copy of the datadir. The copy is checked against the cold snapshot's count, size and key file hashes. A slow shutdown is proven from the log. Rollback checks its source before stopping anything.
- **Tablespace repair:** an interrupted import is judged by `CHECK TABLE` before any retry.
- **Component switches** (PHP, phpMyAdmin, Tomcat, Mailpit): the journal comes before each rename, and rollback decides from what's on disk. `component_swap::open_records` blocks on unreadable journals and on an open full upgrade, and folder changes are refused while one is open (`src-tauri/src/commands.rs:399-409`).
- **Services:** service waits treat pending or unknown states as not done. Paths are compared after `safety_io::normalized`. A missing or ambiguous registration fails closed.
- **Downloads:**
  - HTTPS only, including redirects (`src/jobs.rs`).
  - Files are written to `.part` and renamed only when complete.
  - Size is capped by the declared length and while streaming.
  - Cached files are hashed again on reuse.
  - Pin files are written atomically, and a damaged pin file blocks writing rather than being overwritten.
- **ZIP extraction** (`src/stage.rs` extractor):
  - It refuses `..`, absolute paths, ADS, device names, trailing dots or spaces and control characters, and checks every entry stays under the destination.
  - It enforces entry-count and size caps, and writes symlinks as plain files.
  - It extracts to `.partial`, renames into place, and writes the stage marker last.
- **Release state:** `release-status.ps1` reports CURRENT. All five files in `release\` match `release-hashes.json`, which records `dirty: false` and `msi_payload_matches_exe: true`, and `setup_embeds_msi_sha256` equals the MSI hash.
- **Tauri and elevation:**
  - The CSP is `'self'` with `base-uri` and `form-action` set to `'none'`, and `withGlobalTauri` is false.
  - The app runs as invoker and elevates through `runas`, with environment variables allow-listed and the DB password passed through the environment only.
  - The Inno wrapper requires administrator rights, and its `AppMutex` matches the operation mutex.
- **Docs:** README, OPERATOR, FEATURE_MATRIX, MIGRATION-SAFETY and the launch gate agree on 3.5.2, on Install as services, and on the "USB stick only is unsupported" wording.

Not checked line by line: `htdocs_links::recreate`, `carry_forward`, `mariadb-upgrade` handling at start, the Tomcat zip extractor, and whether Tauri's derived MSI upgrade code is stable. Pinning `bundle.windows.wix.upgradeCode` explicitly in `tauri.conf.json` would remove any doubt.
