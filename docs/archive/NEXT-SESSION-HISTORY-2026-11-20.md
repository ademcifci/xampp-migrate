# Pick-up notes: PHP-only update, Local HTTPS, Local domains

## Pickup 2026-11-14: 2.0.2 release preparation

Version identifiers are synchronized at 2.0.2 to ship the orange toolbox/upgrade-badge icon. Existing 2.0.1 functionality is unchanged. The icon assets and editable SVG master are included; the standard clean-source release script will run its full test/audit/browser gate and package the desktop exe, MSI and CLI. No install or VM acceptance is part of this build.

Release built from clean source `26a332fc94e0bb835b71c17970eb83a793f1e115` with `scripts/build-gui-release.ps1` without skips (exit 0). The complete gate passed. `release-hashes.json` records 2.0.2 and that exact source commit. Independent SHA-256/size checks confirmed all three release artifacts match the manifest and their `target/release` outputs; the CLI reports `xampp-toolbox 2.0.2`. Extracted the desktop executable's embedded icon and confirmed it shows the toolbox mark; the MSI ProductIcon's ICO resource also hash-matches `src-tauri/icons/icon.ico`. Build log: `.local-work/release-2.0.2-build.log`; icon evidence: `.local-work/release-2.0.2-embedded-icon.png`. No installation/VM acceptance was performed.

## Pickup 2026-11-14: toolbox app icon (unreleased)

Replaced the generic Tauri icon with an orange toolbox and upgrade badge on an indigo tile, following the owner's toolbox direction. Editable master: `src-tauri/icons/source.svg`; desktop PNG/ICO/ICNS and Windows logo assets are regenerated with the installed Tauri icon CLI. Regeneration instructions are in `src-tauri/icons/README.md`. Verified referenced RGBA PNG dimensions, the ICO's 16/24/32/48/64/256 px entries and ICNS container; inspected the large and 32 px renderings. `cargo check -p xampp-toolbox-gui` and `git diff --check` passed. No application logic, version, release binaries or installer was changed; the icon appears in a future rebuild. Changes are uncommitted.

## Pickup 2026-11-14: 2.0.1 release preparation

Version identifiers are synchronized at 2.0.1 for the reviewed Current stack footer. It includes all 2.0.0 changes plus the shared installed-version display and its refresh/unknown-state handling. Source validation and the short review below passed. The standard clean-source release script will rerun its complete gate and generate the versioned MSI, desktop exe, CLI exe and manifest. VM acceptance remains open; no production stack or services are changed by this release build.

Source committed/pushed as `9799256684b0b96b5f49f7387439e0e6b1308c18`, then built successfully from that clean commit with `scripts/build-gui-release.ps1` without skips (exit 0). The complete gate passed again. `release-hashes.json` records 2.0.1 and that source commit. Independent hash/size checks confirmed all three artifacts in `release` match the manifest and their `target/release` outputs; the CLI reports `xampp-toolbox 2.0.1`. Build log: `.local-work/release-2.0.1-build.log`. This MSI includes Current stack; no install or VM acceptance was performed.

## Pickup 2026-11-14: Current stack display (unreleased)

The shared footer beside the Toolbox version now includes Current stack: selected installation path and installed XAMPP/PHP/MariaDB/phpMyAdmin versions on every screen. `current_stack` reads only the explicitly selected installation: XAMPP's bundle version from its readme header, PHP/MariaDB executable version resources, and phpMyAdmin package metadata. It never executes version probes, queries databases or infers the bundle version from a component. Unknown values display Not detected; unavailable inventory stays local to the panel. The display distinguishes installed files from running-service versions.

Operation start marks the prior snapshot as awaiting refresh; operation end, saved settings changes and window focus refresh it. Stale asynchronous replies cannot restore an earlier install/version after a newer refresh. Background inventory does not reserve a job or take a mutation lock, so it cannot make an update refuse because of a footer refresh. The backend discards a read if a job started while it was running.

Validation: workspace tests passed (887 core, 32 desktop and remaining suites), Clippy, frontend build, targeted and complete browser suites passed. An explicit read-only vendor test detected XAMPP 8.2.0, PHP 8.2.0, MariaDB 10.4.27 and phpMyAdmin 5.2.0 from actual vendor files without running their programs. Browser checks cover shared-screen presence, operation/settings refresh, stale replies, missing values, failure isolation and small-window layout. Logs/screenshots: `.local-work/current-stack-*`. No installer rebuild, version bump, commit or push is part of this feature task; the existing 2.0.0 MSI predates it.

Short source-readiness review completed at the owner's request: no actionable/release-blocking finding established in this change. Rechecked explicit saved-root selection, bounded text parsing, executable version-resource reads without process launch, plain-text rendering, no new mutation locks/job reservations, operation/settings refresh invalidation and isolated error handling. Reviewed the passing targeted/full browser and workspace logs and the native metadata test evidence; unchanged tests were not redundantly rerun. Scope: saved selected installation and installed files, not unsaved form fields, prepared copies or live service health. No application behavior was changed during this review. The feature still requires inclusion in a fresh release build before its normal VM acceptance.

## Pickup 2026-11-14: 2.0.0 release candidate

Version identifiers are synchronized at 2.0.0. This candidate includes the component-update pages, resolved rollback-path hint, editable local domains with optional compatibility mappings, and the preparation-resume credential correction. The readiness recheck and explicit native Apache/domain and MariaDB/PHP resume probes passed before the version bump; see [the report](docs/archive/PRODUCTION-READINESS-LOCAL-DOMAINS-2026-11-14.md). The clean-source release script will rerun its full gate and generate the MSI, desktop exe, CLI exe and release manifest. Exact-candidate VM acceptance remains open; no install or production-stack mutation is part of this build.

Release built successfully from clean source `539e22ee64938d2c4f62a88a62dd775dd83cd9df` using `scripts/build-gui-release.ps1` without skips (exit 0). Its complete gate passed again. `release-hashes.json` records 2.0.0 and that source commit. Independent SHA-256/size checks confirmed the desktop exe, MSI and CLI exe match the manifest and their `target/release` outputs; the CLI reports `xampp-toolbox 2.0.0`. Build log: `.local-work/release-2.0.0-build.log`. The new MSI contains the domain functionality and resume fix. Installation/VM acceptance has not been performed.

## Pickup 2026-11-14: readiness recheck after local-domain editing

The local-domain feature was committed/pushed as `e5a31ec`. The follow-up [readiness review](docs/archive/PRODUCTION-READINESS-LOCAL-DOMAINS-2026-11-14.md) found one Medium preparation bug: resume after rebuilding the isolated database skipped WordPress account/authentication checks when a previously published wp-config.php existed, then offered a broken test site. Removed that shortcut; rehearsal revalidates credentials and republishes the checked pending copy. A new default regression passes. The optional real-stack test's stale all-database count and missing fixture pin/completion evidence were corrected; its actual import/HTTP/restart/lost-datadir-resume assertions now pass. No production gate was loosened.

New opt-in `tests/readiness_local_domains.rs` passed with copied vendor Apache: HTTP/validated HTTPS root and aliased assets, name/folder edits, HTTPS disable, mapping removal and site removal. Scratch hosts and fixture certificates only; no real service, system hosts or trusted-root changes. Readiness is conditional on a fresh clean-source release build and the acknowledged exact-MSI VM acceptance. The current 1.0.19 installer predates both local-domain editing and the resume fix.

The complete `scripts/check.ps1 -IncludeUiSmoke` gate passed again after the fix (exit 0): 886 core, 32 desktop, 18 automatic-preparation integration tests and remaining suites; Clippy, frontend build, both dependency audits, packaging regressions and all browser checks passed. Final log: `.local-work/readiness-local-domains-final-gate.log`. No release installer was rebuilt for this recheck.

The preparation-resume correction and its regressions are committed as `03807a2`.

## Pickup 2026-11-14: local-domain editing and path compatibility (unreleased)

Local domains now offers Edit for saved sites: domain, folder, HTTPS and optional compatibility URL paths, with original/proposed values on the confirmation page. Edits use the existing single durable configuration transaction and typed/elevated authorization; the old site is not removed in a separate step. Existing records default to no mappings. Configuration/restart failures restore the original Apache/hosts files and saved site state. Website files and databases are not rewritten.

A bounded read-only scan suggests old URL prefixes when a missing root-relative asset resolves after stripping a prefix, with source-file/URL evidence. Nothing is selected automatically. Mappings go only to the chosen site folder in its HTTP/HTTPS vhosts; homepage stays at `/`, while navigation can retain the prefix. Generated URLs, application base URLs and redirects still need manual review. See [the updated Local domains plan](docs/LOCAL_DOMAINS_PLAN.md#8-editing-and-compatibility-paths-2026-11-14).

Validation: workspace tests passed (886 core, 32 desktop and remaining suites), Clippy, frontend build, targeted add/edit/remove/recovery browser checks and the complete browser suite passed. The first sandboxed workspace run hit Windows process/private certificate-store access failures; the rerun with the same access used for release checks passed. Logs/screenshots are under ignored `.local-work/local-domains-*` and `.local-work/site-edit-*.png`. No release/version bump, commit, installer build, live Apache change or VM acceptance is included in this task.

## Pickup 2026-11-14: 1.0.19, resolved rollback-path hint

Automatic upgrade's Folders page now shows the full rollback path below its input, using Tauri's existing path resolver and the app's actual working directory. This makes a relative value such as `xampp-original` visibly resolve to its real location (for example under Program Files). The hint refreshes on input and saved/suggested-value loading, ignores stale asynchronous replies, clears for an empty field and explains when resolution is unavailable. The entered value and backend path/update behavior remain unchanged.

Release built from clean source `630124872ee93e563b6500432085e8a1d944b47d` using `scripts/build-gui-release.ps1` without skips. Its complete test/lint/build/audit/packaging/browser gate passed, including relative/absolute-path hint, stale-reply, empty-field and resolver-failure checks. All three artifacts in `release` independently match `release-hashes.json` and their `target/release` outputs by SHA-256 and size; the CLI reports 1.0.19. Logs: `.local-work/release-1.0.19-build.log` and `.local-work/release-1.0.19-build.stderr.log`. No live XAMPP update or MSI acceptance was performed.

## Pickup 2026-11-14: 1.0.18, component-update pages

The component UX review is implemented: MariaDB and phpMyAdmin now use explicit task pages with stage indicators and installation/version context. Review, confirmation, repair, results and previous-version management replace the accumulating forms. PHP keeps its six-page controller with clearer preparation hierarchy and separate extension/restore/finalize views. Result pages retain extension attention and incomplete-check warnings. Native radios/checkboxes have aligned labels, selected/focus states and field/action spacing; shared failed-export radio rows also improve Automatic mode. Backend update, backup, repair and rollback code is unchanged.

Frontend build, component-specific browser checks, the complete UI browser suite and `git diff --check` passed before the version bump. New coverage checks page isolation, local repair credentials, exclusion review on retry, returning without re-preparing, deliberate previous-version management and form layout at 1100×760 and 900×600. See [the UX review and implementation follow-up](docs/archive/UX-REVIEW-COMPONENT-UPDATES-2026-11-14.md). Release build validation will be recorded after the standard clean-source build. No live XAMPP update or MSI acceptance run has been performed for these changes.

Release built from clean source `53517c4c52b326b8aed12e2c8fca5fafff1c9029` using `scripts/build-gui-release.ps1` without skips. The complete gate passed: workspace tests (879 core-library and 32 desktop tests plus remaining suites), Clippy, frontend build, dependency audits, packaging regression and all browser smoke checks. `release-hashes.json` records 1.0.18 and that source commit. Independent SHA-256/size checks confirmed all three artifacts in `release` match the manifest and their `target/release` outputs; the CLI reports 1.0.18. Build log: `.local-work/release-1.0.18-build.log`. No installation or VM acceptance was performed. The outer PowerShell log-redirection wrapper reported exit 1 from native stderr formatting; the child script completed packaging and wrote the manifest, with no failed gate or build command in the log.

## Pickup 2026-11-14: 1.0.17, MariaDB-only repair or exclude

MariaDB-only switch failures now list their failed SQL exports and offer the same repair/exclusion controls as Automatic mode. Repairs use the existing server-identity check and require elevation and the typed installation folder. Only recorded corruption can be excluded, with explicit confirmation. Choices are bound to the installation/version/preparation, survive restart, and reset on a fresh preparation. Applying choices leaves the switch for an explicit retry; its backup must cover every remaining database and verify before MariaDB stops. The original MariaDB folder remains the physical rollback copy; exclusions affect SQL coverage only.

Validation before release: complete `scripts/check.ps1 -IncludeUiSmoke` passed (879 core-library tests, 32 desktop tests, remaining workspace suites, Clippy, frontend build, dependency audits, packaging regression and browser smoke). The new opt-in `tests/readiness_mariadb_exports.rs` passed against copied XAMPP 8.2.0 MariaDB binaries and disposable data: actual error 1932, accurate failed repair, confirmed exclusion, accounts/grants in the remaining verified backup and intact healthy rows.

Readiness review: [PRODUCTION-READINESS-RECHECK-2026-11-14.md](docs/archive/PRODUCTION-READINESS-RECHECK-2026-11-14.md). Exact-MSI service-managed VM acceptance remains open. The older opt-in `real_stack` test currently fails at its stale one-database assertion (the backup correctly includes four with the vendor template), before import/restart validation; the default release gate does not enable it. No production data or services were changed during the review.

Release built from clean source `c6ed5c39488b86d10b5072404aa9b435b0c22027` using `scripts/build-gui-release.ps1` without skips. Its complete gate passed again. `release-hashes.json` records 1.0.17 and that source commit; independent hash/size checks confirmed the desktop exe, CLI exe and MSI in `release` match their `target/release` outputs. The CLI reports `xampp-toolbox 1.0.17`. Build log: `.local-work/release-1.0.17-build.log`. The new MSI contains repair/exclusion; installation and VM acceptance have not been performed.

## Pickup 2026-11-14 (latest): 1.0.16, readiness-review fixes

R14-01 through R14-04 from [the new review](docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-14.md) are fixed. Carry choices take the production/work/session locks, reload the session under those locks, and check recovery/component/phase guards before saving or rebuilding. Display differences now go to `config-differences-current.json`; `config-differences.json` remains the assembly drift baseline. Newly discovered review items and production drift request a rebuild in both automatic and Advanced mode, including an empty older plan. Automatic failed-export repair holds the installation lock, refuses pending component/storage/wizard recovery, and checks/records installation ownership before calling the repairer.

Validation: full `scripts/check.ps1 -IncludeUiSmoke` passed (874 core-library tests, 32 desktop tests, 13 automatic cutover integration tests, the remaining workspace suites, Clippy with warnings denied, frontend build, both dependency audits, packaging regression and browser smoke). New tests cover real mutex contention with no writes, pending recovery, a conflicting registered work folder, repeated display refresh after new mail arrives, view/gate consistency, and both rebuild screens. The original audit probes remain historical and intentionally assert old behavior; the normal regression suites validate the fixes now.

Committed as `41b87da`, then built successfully using `scripts/build-gui-release.ps1` without skips. Its full gate passed again. `release-hashes.json` records 1.0.16, that exact clean source commit and all three artifacts. All hashes/sizes were independently checked; the desktop exe, CLI exe and MSI in `release` match their counterparts in `target/release`, and the CLI reports 1.0.16. Production/VM sign-off is still open (R14-05/PR-07/A6-01). Start a fresh preparation for the VM acceptance run: a previous build may already have overwritten an older review baseline. Never modify `D:\xampp` during tests.

## Pickup 2026-11-14 (latest): 1.0.15, automatic preparation requires all databases

The automatic wizard previously offered database exclusions and inherited Advanced backup exclusions, but its later Verify backup gate requires a full-install backup. It now lists databases without selection controls, starts with all databases, and keeps Advanced backup selections independent. Start over clears selections retained by older wizard versions. Backend validation rejects selected-database preparation before any task runs, including on Resume; confirmed corrupt exclusions remain supported through failed-export handling.

Validation: all 17 preparation integration tests, 5 failed-export unit tests, the full browser smoke suite, frontend build, and desktop cargo check passed. No installer was built for this change. On the VM, install a new build and choose Start over; Resume intentionally retains the old run's backup path rather than adopting an unrelated newer backup.

## Pickup 2026-11-14: 1.0.14, the new version's XAMPP dashboard is installed

Asked for because `htdocs\dashboard` (XAMPP's own welcome pages) kept saying the old version after an upgrade: the whole production `htdocs` was mirrored over the new install's, at Assembly preview (from the backup) and again in Promote (from stopped production).

- `cutover_wizard/assembly.rs`: `apply_htdocs_overlay` leaves the top-level `dashboard` folder out of the mirror when both the current `htdocs` and the new version have one (`replaces_dashboard`), and saves the decision in `cutover-wizard\preview-dashboard.json` (`DashboardDecision`, with the files only the current dashboard has). Promote (`steps.rs`) reads that file, excludes the folder from its resync the same way, and drops dashboard paths from the htdocs check's findings (`is_under_dashboard`). No decision file (a preview from an older build) means the old behaviour.
- New setting, off by default: "Keep my current XAMPP dashboard", `keep_old_dashboard`, env `XAMPP_TOOLBOX_KEEP_OLD_DASHBOARD` (env wins; CLI has the env only). Read at Assembly preview only.
- `jobs::robocopy_mirror_excluding_scoped`. The exclusions are full paths written with backslashes (`dashboard_exclusions`): robocopy matches the path as text, so a root spelled `C:/xampp` silently copied the old dashboard in the first test run; and a bare name would skip every site folder called `dashboard`.
- Only `dashboard` is treated this way. `index.php` and the other stock files under `htdocs` still come from production (people edit them).

**Not verified:** Promote end to end with the new dashboard (the tests run real robocopy for both copies on temp folders, and `is_under_dashboard` alone); no smoke check drives the checkbox. Files only in the old dashboard are in the Assembly preview summary and `promotion-preview-manifest.json` (`xampp_dashboard`), not on the review page. **Next on the VM:** install the 1.0.14 MSI, start a new preparation, upgrade, and open `/dashboard/`: it should name the new version.

## Pickup 2026-11-14: 1.0.13, retry after recovery, visible htdocs check, quick-check option

From the VM's 1.0.9 logs (`vm-logs/session-20261113T132632*` and `...T230452*`): the live upgrade reached "Swap in the new version", the VM lost power during it, and after **Recover** restarted the services the Upgrade button always failed with "the upgrade has started; its health checks can't change now".

- **Retry after recovery.** `autopilot::set_upgrade_preferences` refused whenever any earlier live attempt existed, and the Upgrade button always calls it first, so no failed, cancelled, rolled-back or recovered attempt could be retried from the app. It now shares `new_attempt_blocker` with `start_cutover_with` and refuses only where a new attempt is refused. Covered in `recover_after_a_crash_before_the_swap_only_restarts_the_services`.
- **The 11 silent minutes before the power cut were not a hang.** After the htdocs resync, Promote hashes every file under production `htdocs` and under the copy (`FileInventory::htdocs_missing_from_preview`) with no output. It now announces each pass, and `capture_limited` logs "Still hashing files in ..." every 30 seconds (any long inventory hash gets it).
- **New setting, off by default:** "Quick htdocs check during the upgrade (sizes and dates only)", `quick_htdocs_promote_check` in `AppSettings`, env `XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK` (env wins; the CLI has the env only). Compares size and modified time (2 s tolerance) instead of hashing; limits and the reparse-point refusal unchanged. Counts as a risky setting in the notice. Docs: README settings table, `docs/OPERATOR.md`.

**Not verified:** the quick check on a real promote (unit test on temp folders only), and no smoke check drives the new checkbox. **Next on the VM:** install the 1.0.13 MSI, start a new preparation (the interrupted run was prepared by 1.0.9), and run the upgrade through; the log should show the two "Checking the copied htdocs" lines and heartbeats.

## Pickup 2026-11-14: after 1.0.11, checked against the real XAMPP 8.2.0 vendor files

The vendor archive (xampp-windows-x64-8.2.0-0-VS16.zip, in vm-logs, which git ignores) was used to run the real-file check with the vendor config as the staged tree and the D: install as production. Result: the isolation check finds nothing; the configs that would be promoted carry nothing of the test stack and get the Tomcat connector include back; the database-format gate is clear (the vendor and the install agree on those options); the review page would offer four dropped settings and the three that can be carried carry with none skipped. The check is repeatable: scripts/check.ps1 with -RealInstallRoot and the new -RealVendorRoot (an extracted vendor xampp folder; its config files plus the names of php/ext and apache/modules files are enough).

One code change came out of it, committed after the 1.0.11 build and first shipped in 1.0.12 (a version bump with no other change): carry_forward no longer offers to carry the test stack address (Listen 127.0.0.1:8080, ServerName localhost:8080) when an earlier upgrade left it in a production config. Carrying it made the promote check refuse the rebuilt preview. The D: install has exactly that leftover, plus the stale icons alias noted under 1.0.9. Installs without such leftovers (the VM) are unaffected, so 1.0.11 and 1.0.12 behave the same there.

## Pickup 2026-11-14: 1.0.11, failed database exports decided on in automatic mode

Asked for after the VM showed "Backup verify: one or more database exports failed verification" and the only route was Advanced mode. New `src/autopilot/failed_exports.rs`: `failed_exports` lists every failed export of the run's backup with its recorded error and `can_repair` (the mysqldump 1932 signature, as the wizard step uses); `resolve_failed_exports` repairs on production (needs a `ProductionAuthorization` for the run's install; reuses `cutover_wizard::repair::repair_database` and its server-identity check) or records an exclusion in the run's new `confirmed_corrupt_exclusions`, then sets Export databases and Verify the backup back to pending. `executor::backup_options` passes the exclusions, so the backup's scope is `FullExceptConfirmedCorrupt`. Commands `autopilot_failed_exports`, `autopilot_check_repair_target`, `autopilot_resolve_failed_exports`; page section `ui/src/failed-exports.ts`, shown on the stopped page and the Resume page. Tests: five in the library module, one smoke scenario (`testFailedExportsDecidedInAutomaticMode`).

**Not known:** why the VM's export failed. No log came back. The new section shows each export's own error, so the next VM run will say whether it is real corruption or something else (free space, for one, since 1.0.5 checks room before each export). A non-corruption failure gets no repair or exclude choice by design. Advanced mode's confirm for an exclusion is a dialog, not a typed name; automatic mode matches it.

## Pickup 2026-11-14: 1.0.10, MSI only (the NSIS setup exe is no longer built)

Packaging change only; the app code is 1.0.9's. `tauri.conf.json` bundles `["msi"]`, `scripts\build-gui-release.ps1` copies and hashes three artifacts (desktop exe, MSI, CLI exe), and README, CLAUDE.md and docs/GUI.md say the MSI is the only installer. Reason: Defender quarantines the NSIS setup exe as `Behavior:Win32/DefenseEvasion.A!ml`, and Tauri has no other exe installer format. The VM steps under 1.0.9 below still apply; use the 1.0.10 MSI.

## Pickup 2026-11-14: 1.0.9, stock XAMPP no longer refused its test stack; real-install checks

On the VM 1.0.8 stopped at "Set up the isolated test stack": `httpd-ajp.conf` `ProxyPass` (stock XAMPP's Tomcat connector, included by the stock `httpd.conf`) and `soap.wsdl_cache_dir="/tmp"` (in every stock `php.ini`, and PHP's built-in default). Both came from the audit's isolation fixes (A2-01, A3-02), whose tests used hand-written fixtures, so 1.0.5 to 1.0.8 refused every stock install, in the full upgrade and in the PHP-only test instance. Reproduced locally before the VM report by running the checks on a copy of a real install's config files.

- `isolate::patch_httpd_conf` comments out the `httpd-ajp.conf` include for the test stack (`AJP_INCLUDE_DISABLED_NOTE`); `production_config::to_production_config` puts it back and `production_config_problems` refuses a preview that still has the note. `test_instance::isolate_httpd_conf` comments it out in the PHP-only copy.
- `php_ini_problems` no longer reports `soap.wsdl_cache_dir` when it is exactly `/tmp` (the line changes nothing); any other value outside the copy is still reported.
- **New, optional:** `scripts\check.ps1 -RealInstallRoot <folder>` runs three ignored tests (`real_install` in their names) that read a real install's own config files: the full-upgrade isolation check after the isolate transforms, making a PHP-only test instance, and the carry-forward Apache parser plus a self-compare. Read only; the PHP-only one copies `apache` and `php` to a temp folder. Run it before every release build on a machine that has an install.
- On this machine's `D:\xampp` the first two report one genuine finding: `apache\conf\extra\httpd-autoindex.conf` aliases `/icons/` to `D:/xampp-upgrade/staged/xampp-8.2.12/xampp/apache/icons/`, a folder that no longer exists (left by an old Toolbox upgrade). The PHP-only test instance is rightly refused until that line points at `D:/xampp/apache/icons/`. Not changed: `D:\xampp` is off limits.
- Also reviewed against real files or output with no change needed: the lock's program-name check (the MSI installs `xampp-toolbox-gui.exe`), the data-format gate (the VM's report shows no differences in those options), UTF-8 readability of real config files, site discovery through `Include`s, the stage marker.

**Lesson (third time):** any check that reads a real install's files or a real tool's output needs a test fed by the real thing. 1.0.5 to 1.0.8 artifacts are superseded.

## Pickup 2026-11-13: 1.0.8, the data-folder checks read the mysql client's escaped output

On the VM the backup step (Export databases to SQL) refused with "the database server ... serves C:\\xampp\\mysql\\data\\, not this install's data folder" (the client showed every backslash doubled). The mysql client's batch output doubles every backslash, so the server's own folder never matched. Introduced by the audit fix that confirms which server answers before a dump (A2-xx, 1.0.5) and also present in the repair-target check and the recovery-copy check, so 1.0.5 to 1.0.7 cannot back up on any Windows install. Fixed in all three: the queries pass `--raw` (confirmed present in the 10.4 client's help), and `mariadb_update::switch::datadir_key` makes the comparison ignore slash style, case, a trailing separator and doubled backslashes. Tests assert the escaped spelling of the VM's folder matches and a sibling install's still doesn't. **Lesson:** tests for those checks fed the unescaped spelling; anything that parses mysql.exe output needs a test with the client's real output shape. 1.0.5 to 1.0.7 artifacts are superseded.

## Pickup 2026-11-13: 1.0.7, a run prepared by 1.0.4 can't be rebuilt, so say "start over"

On the VM the 1.0.6 "Rebuild the new install" button failed: Assembly preview refused the staged tree because it has no `stage-complete.json` (that marker arrived in 1.0.5; 1.0.4 staged without it). `carry_forward::current_view` now returns `needs_restart` instead of `needs_rebuild` when the staged tree isn't a finished stage; the Ready page explains it and offers **Start over** (locations page, inputs kept, backup reused), Next stays closed. Smoke test `testCarryRestartForOutdatedStage`. **Rule going forward:** a run prepared by an older build isn't resumable across releases that add new markers or checks; start a new preparation after installing a new version. 1.0.5 and 1.0.6 artifacts are superseded.

## Pickup 2026-11-13: 1.0.6, rebuild offer for a preview from an older version

The VM resumed a run prepared by 1.0.4 on the 1.0.5 build: the preview existed but had no `carry-plan.json`, so the Ready page showed a one-line "can't be listed yet" message, Next stayed enabled, and the upgrade gate refused the 18 items. Now `carry_forward::current_view` returns `needs_rebuild: true` for that case, the Ready page explains it and offers **Rebuild the new install** (re-runs Assembly preview from automatic mode, with no choices), Next stays disabled until the list exists, and `apply_choices` no longer refuses a missing list. Smoke test `testCarryRebuildForOlderPreview`. 1.0.5 was built and hash-recorded (`21f3525`) but not VM-qualified; 1.0.6 supersedes it.

## Pickup 2026-11-13: 1.0.5 release candidate for the VM run

Version bumped to **1.0.5** (Cargo.toml, src-tauri/Cargo.toml, tauri.conf.json, package.json, Cargo.lock). Since 0d7b103: the pre-stop drift check now refuses when a carried file or folder changed in production after the preview was built (`carry_forward::stale_carried_content`, "(changed since it was carried)"); an item marked "leave" but carried along with a virtual host that needs it shows as carried; the upgrade's progress line counts down from the downtime estimate ("about N min left", "under a minute left", then "taking longer than estimated, still running"; no countdown during a rehearsal). The re-check of the carry-forward code is recorded at the end of [docs/archive/FIX-PLAN-AUDIT-2026-11-12.md](docs/archive/FIX-PLAN-AUDIT-2026-11-12.md).

**Next:** install the 1.0.5 **MSI** on the VM; run the PR-07 matrix, the carry-forward scenario (carry the VM report's 19 settings and 5 files, promote, confirm `httpd -t`, Apache start, `/amm`, extensions, HTTPS vhost) and one drift check (edit a carried file in production after the preview; the upgrade must refuse). Bring the logs back to `vm-logs/`. If all pass, 1.0.5 is production ready; the audit's A6-01 closes.

## Pickup 2026-11-13: carry-forward decisions in automatic and Advanced mode

Prompted by the VM refusal (5 files, 19 settings the new install would drop; log and `config-differences.json` in `vm-logs/`). New `src/carry_forward.rs` plus `ui/src/carry.ts`: every item the upgrade would drop is a decision (carry into the new install, or leave it and handle it yourself), saved in `cutover-wizard\carry-decisions.json`, applied each time Assembly preview builds, shown in both modes. Automatic mode's `check_ready` now refuses only undecided items. Also: `SSLSessionCache` comparison noise fixed; upgrade-page option "If my sites can't be checked automatically" (extra health URLs + accept a weak baseline). Behaviour, the never-carried list and limits: [docs/CUTOVER_WIZARD.md](docs/CUTOVER_WIZARD.md#carrying-settings-and-files-forward) and the follow-up section of [docs/archive/FIX-PLAN-AUDIT-2026-11-12.md](docs/archive/FIX-PLAN-AUDIT-2026-11-12.md). Gate passes (`check.ps1 -IncludeUiSmoke`).

**Not built:** corrupt-database repair/exclusion inside automatic mode (stays in Advanced). **Known limit:** downtime estimate isn't re-measured after choices add content. **Next on the VM:** carry the VM report's items, promote, confirm `httpd -t`, Apache start, `/amm`, extensions, HTTPS vhost; then the PR-07 matrix.

## Pickup 2026-11-13 (later): audit remediation implemented, VM matrix next

All 31 code findings of [docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-12.md](docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-12.md) are fixed with regression tests (batches 1 to 10 of [docs/archive/FIX-PLAN-AUDIT-2026-11-12.md](docs/archive/FIX-PLAN-AUDIT-2026-11-12.md); its "Implementation notes" list the deviations). Gate: `scripts\check.ps1 -IncludeUiSmoke` passes (839 library tests, Clippy, audits, UI smoke). **Not released:** version is still 1.0.4 and the 1.0.4 artifacts do not contain these fixes.

**Next:** (1) bump the version if shipping, then build only via `scriptsuild-gui-release.ps1` (it now refuses a dirty tree, so commit first); (2) install the **MSI** on the VM and run the PR-07 matrix plus the VM items in the plan's batch 11; (3) bring back `vm-logs/session-*.jsonl` and the rehearsal report. Run the UI smoke suite from an uppercase-drive path (`D:\...`), or one HTTPS check fails from the environment.

## Pickup 2026-11-13: production-readiness audit finished (Areas 4 to 6, verdict)

[docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-12.md](docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-12.md) is complete: Areas 4 (HTTPS/domains/hosts/transactions/elevation), 5 (Tauri/CLI entry points, jobs, settings, diagnostics) and 6 (build/release/deps/gate/docs) appended, plus a consolidated ranked table and a release verdict. Source unchanged since the 11-12 validation record (HEAD 8edca9c differs from b214224 by the audit doc only); `cargo audit` and `npm audit` re-run clean on 2026-11-13; local `release\` artifacts match `release-hashes.json`. Audit doc edits are **uncommitted**.

Totals: 0 Critical, 1 High (A2-01), 10 Medium, 20 Low. New Mediums: **A4-01** (`local_https::apply`, `local_sites::add/remove` don't call `reject_stale_work_root_install`; only the Tauri layer does, so the CLI can retarget a work folder at a second install and retire the first install's authority), **A5-01** (`php_extension_apply`/`php_extension_repair` use `spawn_blocking`, not `run_job`: no job slot, cancel, close guard or job log; library takes no operation lock), **A6-01** (release gate never executes vendor binaries; PR-07 VM matrix still open).

**Fix plan:** [docs/archive/FIX-PLAN-AUDIT-2026-11-12.md](docs/archive/FIX-PLAN-AUDIT-2026-11-12.md), eleven batches in order; batch 11 is the VM matrix.

**Verdict:** not releasable until A2-01 is fixed and the PR-07 VM matrix is run on a build with the fixes. Suggested fix order before the next build: A2-01, A4-01, A5-01 with A3-01, A1-01, A2-02, A2-03; then `scripts\check.ps1 -IncludeUiSmoke`, release build via `scriptsuild-gui-release.ps1` only, VM matrix on the MSI.

## Pickup 2026-11-12: 1.0.4 - audit remediation PR-01 to PR-06 and PR-08, certificate-reference check

Version **1.0.4**. Committed on `feature/gui-htdocs-reconcile-limits`; the release build follows the commit (hashes in `release-hashes.json` are committed separately after the build). Gate: whole workspace tests, clippy `-D warnings`, `npm audit` and `cargo audit` pass.

- **PR-06** `config_diff.rs`: `folder_fingerprints` (recursive SHA-256 of each folder listed whole); `content_added_since` re-fingerprints, so add/change/delete under a summarized folder invalidates review. Reports from older builds have none and need a fresh Assembly preview.
- **PR-08** `scripts\check.ps1` runs `npm audit --audit-level=moderate` and `cargo audit --target-os windows --target-arch x86_64` (`-SkipAudit` is for offline iteration only; the release script does not use it).
- **PR-01 remainder**: the test-database import hashes each SQL dump as it is read (`test_db.rs` `HashingReader`) and drops the partial import on a mismatch; a WordPress test site copied from `files/htdocs` is checked against `file-inventory.json` (`FileInventory::verify_copy_of`), removed and skipped on a mismatch.
- **New: certificate-reference check** `cutover_wizard/cert_refs.rs`, run at the end of Assembly preview: refuses when the carried Apache config names an `SSLCertificate*File` that won't exist after the swap (for example a hand-made `apache/ssl/localhost/server.crt`). This tool's own files in `apache/conf/xampp-toolbox-https/` are carried and pass. Found while tracing the 1.0.3 open item about `apache/ssl/localhost/*` "not copied".
- Audit remediation table is current: only **PR-07** (manual VM matrix) is open.

**Next:** the user runs the 1.0.4 **MSI** on the VM (PR-07 matrix, plus the 1.0.3 open items: cutover checklist `NO_GO`, 4 skipped WordPress sites). Need back `vm-logs/session-*.jsonl` and `reports\CutoverRehearsal-*
ehearsal-report.json`. Do not fix `NO_GO` or the skipped sites without that evidence.

## Pickup 2026-11-11 (latest, evening): production-readiness audit remediation, PR-01 to PR-05 fixed

Source: [docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-11.md](docs/archive/PRODUCTION-READINESS-AUDIT-2026-11-11.md) (its new "Remediation status" table is the authoritative checklist). All changes are **uncommitted working-tree edits** on branch `feature/gui-htdocs-reconcile-limits` at `b327b6e` (17 modified files; the audit report and `docs/archive/audit-2026-11-11/` are also still untracked, so commit those too). No release built; the 1.0.3 artifacts do **not** contain these fixes. Gate run: `cargo test --workspace` (802 core-library tests pass), `cargo clippy --workspace --all-targets -- -D warnings` clean, UI build and Playwright smoke passed after the PR-03 GUI change. **Not run:** `scripts\check.ps1` end to end, the UI build/smoke after the PR-04 change (Rust-only), any vendor/VM test. Verified each audit claim against source first, and ran the audit's `reproduce.rs` on the unfixed source: all five probes reproduced identically to `reproduction.log`.

**Decisions made by the owner** (apply these, do not re-ask): PR-01 a Windows mtime+size quick check is acceptable for routine checks (disclosed; full verification is the explicit action). PR-03 operator override prompt for an *unverifiable* server (never for a positive mismatch). PR-04 reject external resources rather than relocate them. PR-06 fingerprint folder contents.

**Done**
- **PR-05** `cutover_wizard/repair.rs`: candidates from failed export records only; signature needs "error" then code 1932 with no other number between.
- **PR-02** `production_config.rs` + `path_rewrite.rs` (`stock_drive_relative_root_references`): stock `"/xampp/..."` rewritten and guarded; `Alias /xampp` URLs kept.
- **PR-01** `verify.rs`: `VERIFY_CACHE_VERSION` 2, `file_meta` baseline, `quick_files_check`, `verify_backup` (routine/quick when a baseline exists), `verify_backup_full` (CLI `verify` default, `--quick` opts out; GUI Verify). `VerifyReport.check_kind` / `last_full_verification`; UI line in `ui/src/advanced-results.ts`. Old caches (version 1) force one full check.
- **PR-03** `cutover_wizard/repair.rs` (`judge_target`, `check_repair_target`, `require_repair_target`, `repair_target_status`), `owned_process::listening_pids`, `CorruptDbActionEntry.allow_unverified_server`, CLI `--allow-unverified-server`, Tauri `cutover_wizard_check_repair_target` and the "Repair anyway" dialog in `ui/src/main.ts` (`stageActivePanelSelections` now takes the password).
- **PR-04** `php_update/test_instance.rs`: external-resource directives refuse creation (`reaches_outside`, `split_args`, `PHP_PATH_SETTINGS`); the copy's `php.ini` goes through `prepare::test_ini`.
- Docs updated: README (verify, repair flag, test-instance rows), `docs/CUTOVER_WIZARD.md` (candidates + repair identity), the audit report's remediation table, `docs/archive/audit-2026-11-11/README.md`.

**Next, in order**
1. **PR-06** `config_diff.rs` (`content_added_since` ~261, the "whole folder only production has" branch ~524): bind review to a recursive content fingerprint of summarized folders so add/change/delete under them invalidates review (pre-stop/pre-promote must detect it). The reproduction is the last probe still live in `docs/archive/audit-2026-11-11/reproduce.rs` (MercuryMail/MAIL/user + new.msg).
2. **PR-08**: add `npm audit` and `cargo audit --target-os windows --target-arch x86_64` to `scripts\check.ps1` (or require a recorded CI `dependencies` run for the release commit); CI stays manual-only until release.
3. **PR-01 remainder**: verify backup content as it is read for restore/use; a mismatch must not leave a partial restore reported as success. Locate the restore/consumption paths first (not yet looked at).
4. **PR-07** (manual, needs the disposable VM): the matrix in the audit (full/component upgrades, interrupted recovery, rollback after new writes, restore incl. accounts/grants, custom drive/folder, low space, locked files, competing local servers), tied to source/artifact hashes. This also covers the real-Apache checks deferred from PR-02/PR-04 and the two-live-servers repair check from PR-03.
5. After the code items: `scripts\check.ps1 -IncludeUiSmoke` end to end, then a release build **only** via `scripts\build-gui-release.ps1` per CLAUDE.md; test the MSI, not the NSIS installer.

**Things to know**
- CLI `verify` is now a full hash of every file by default (hours on a huge install); routine paths quick-check.
- A test instance no longer exercises the operator's prepend/append bootstrap (emptied in its `php.ini`), and sources whose Apache config points outside the install now fail at creation instead of yielding a copy that can touch live data.
- `reproduce.rs` is now historical: it stops at its first assertion. Do not "fix" it; convert PR-06's probe into a unit test when PR-06 lands.
- Never touch `D:\xampp`; no hard-coded paths; do not run `cargo fmt` repo-wide (see the earlier pickup's lesson).

## Pickup 2026-11-11: 1.0.3 - assembly-preview fix, test-stack isolation gap, differences report

Released **1.0.3** (1.0.1 and 1.0.2 were intermediate builds). Committed on `feature/gui-htdocs-reconcile-limits` (`2e45e31`). **None of it is verified on the VM yet** - that is the first thing to do next session.

**Assembly preview `LoadFile` failure - fixed (cause corrected).** The previous pickup guessed the stock 8.2.0 `httpd-xampp.conf` had no `php8ts.dll` `LoadFile` line. Checked against the real `xampp-windows-x64-8.2.0-0-VS16.zip`: it does (`LoadFile "/xampp/php/php8ts.dll"`). The real cause: `production_config::write_production_configs` rewrites the preview config to **production's** paths, then called `apache_php_preload::apply(preview_root)`, whose `reconcile` matched the anchor against the **preview** path, so it never matched. Fix: `apache_php_preload::apply_with_config_root(xampp_root, config_root)`; `production_config` passes the production root. Regression test: `preload::tests::config_naming_another_root_is_refused_unless_matched_against_that_root`. The VM then got past Assembly preview (it reached the results page), which supports but does not prove the fix.

**Test-stack isolation gap - found from the VM files and fixed.** The VM's staged `httpd.conf` had `ServerRoot` rewritten to the staged tree but `DocumentRoot "/xampp/htdocs"`, `<Directory "/xampp/htdocs">` and `<Directory "/xampp/cgi-bin">` left as the stock forward-slash form. Windows/Apache resolve that on the **current drive**, i.e. `C:\xampp` = production. The smoke test correctly refused to write there ("DocumentRoot C:/xampp/htdocs is outside ..."). `path_rewrite::rewrite_known_roots` skips `/xampp` on purpose (it is also how URL paths are written, e.g. `Alias /xampp`). New `path_rewrite::rewrite_stock_drive_relative_root` rewrites it only where it starts a quoted or `=`-assigned value; `isolate::rewrite_xampp_paths` uses it. Test: `isolate::tests::stock_forward_slash_roots_are_moved_into_the_stage` (verified to fail without the fix with the VM's own message). The VM's stage had been isolated on 2026-11-09, before the 0.13.17 guard, so it kept the unsafe value: **a stage isolated by an older build must be rebuilt (re-run preparation from "Reset test stack")**. The test MariaDB was never at risk: `test_db` writes its own `my.ini` with explicit `basedir`/`datadir`. The stock `httpd-xampp.conf` `LoadFile "/xampp/php/..."` lines almost certainly had the same problem but the VM's copy of that file was not available, so that is unconfirmed (it is covered by the same rewrite).

**Differences report ("Settings that won't carry over") made to make sense.** The VM listed 299 items. Causes and fixes (all in `config_diff.rs` / `path_rewrite.rs`):
- The comparison folded `D:\xampp` to `{XAMPP}` but not the stock `"/xampp/..."` form, so identical lines showed on both sides. Now folded via the same helper.
- Stock Tomcat apps (`ROOT`, `docs`, `examples`, `host-manager`, `manager`), phpMyAdmin `vendor`/`libraries`, and installer files at the top level (`uninstall.*`, `xampp-control.*`, `ctlscript.bat`, `killprocess.bat`, `xampp_shell.bat`, `properties.ini`, `img/`) are treated as vendor/installer: not counted as lost; installer files go to the review-only list. Operator content (a custom Tomcat webapp, `tenon-bulk.zip`, `php7/`) is still counted.
- The screen read the **saved** `config-differences.json`, which an older build had written, so it kept showing the old 299. New `cutover_wizard::refresh_config_differences` recomputes and saves the report from the current preview; it runs when the screen opens and just before the automatic upgrade checks the report (which refuses on any "your own files" / "replaced" entry, so a stale report would also have blocked the upgrade).
- UI: the flat list is now collapsible groups with counts and one-line notes (settings missing from new files / your own files not copied / files the new install replaces / couldn't be compared), plus the review-only list.

**Logging added** (session log, `diagnostics::record`): `apache_php_preload` - `skipped`, `nothing_to_preload`, `reconcile_started` (tree root, config root, wanted DLLs), `reconcile_done`, `reconcile_failed` (includes the `LoadFile` lines found); `production_config` - `configs_written`; `cutover_wizard` - `config_differences_refreshed` (counts); `autopilot_config_differences` - `config_differences_refresh_failed`. See [docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md#preload-and-differences-report-events-103).

**Process lessons from this session.** `cargo fmt` reformats ~16 files that are not rustfmt-clean in the repo - do not run it repo-wide (revert with `git checkout -- <those files>`). Run the **whole** workspace test suite (`scripts\check.ps1` or the release script), not just `--lib`: two integration tests (`tests/autopilot_cutover_integration.rs`) wrote a fake differences report by hand and broke once the report was recomputed; they now create real content. `check.ps1` alone does not run the Playwright UI smoke test; `build-gui-release.ps1` does. `vm-logs/` (session logs and reports copied back from the VM) is now gitignored.

**Still open / to check on the VM next**
1. Install the 1.0.3 **MSI**, re-run preparation from "Reset test stack", confirm: smoke test passes (test Apache serves its own `htdocs`), the differences count drops, and the session log shows the new events. Send the new `session-*.jsonl` into `vm-logs/`.
2. **Cutover checklist `NO_GO`** (Rehearse step; informational - the pre-flight gates are the blocker) and **4 skipped WordPress sites** (`A11yBytes17`, `a11ymelb`, `projects`, `scleroderma-wp`): reasons not yet known, they were not in the logs supplied. Need `reports\CutoverRehearsal-*\rehearsal-report.json` and the session log from a fresh preparation run.
3. `tenon-bulk.zip` and `php7/` (only in the current install) still block the automatic upgrade by design - move into `htdocs`/the new install, or use Advanced mode.
4. `apache/ssl/localhost/server.crt|key` are listed as "not copied"; whether the promote carries this tool's HTTPS files over is untested.
5. Whether the promotion preview's stock `"/xampp/..."` paths (not rewritten there; resolved on the current drive) are right when production is not on the current drive's `\xampp`.
6. The saved differences report from older builds is overwritten on first open; the old copy in `vm-logs/` is only historical.

## Pickup 2026-11-10: backup-verify blocker confirmed resolved end-to-end; new, unrelated blocker next

Confirmed from the VM's own log: the corrupt-database/backup-verify saga below is **done** — `autopilot_resume` sailed through pre-flight gates, cutover plan, service backup, and stopping the test database. It then hit a **new, unrelated** failure at Assembly preview: `httpd-xampp.conf has no LoadFile line for this installation's php8ts.dll`. Traced but not fixed (explicitly deferred to next session) — see [docs/archive/NEXT-SESSION-2026-11-10-assembly-preview-blocked-on-loadfile-anchor.md](docs/archive/NEXT-SESSION-2026-11-10-assembly-preview-blocked-on-loadfile-anchor.md) for the root-cause hypothesis (`src/php_update/preload.rs:93-146`'s insertion logic needs an existing `php8ts.dll` LoadFile line to anchor on, which a fresh XAMPP 8.2.0 ZIP's own `httpd-xampp.conf` may never have had) and what to check first (download the pinned 8.2.0 ZIP and look).

## Pickup 2026-11-10 (continued): found and fixed why repair/exclude kept producing "Backup verify" NO_GO on the VM

After the GUI fixes below, the user still hit NO_GO even after staging Exclude for all 16 corrupt databases and running the forced step. VM logs (`vm-logs/session-*.jsonl`) showed the real cause: `cutover_wizard_run_current`/`cutover_wizard_run_step_forced`/`cutover_wizard_rollback_production` built their `WizardContext` via `wizard_ctx_from_parts`, which **hard-coded `db_password: None`** — the GUI's typed "MariaDB root password" field (`#db-password`, Advanced mode) was never actually passed through to these three commands, only to things like `run_backup_cmd`/`detect_install`. On this VM, MariaDB root has a password, so the backup rerun inside `HandleCorruptDatabases` failed immediately at `SHOW DATABASES` with "Access denied for user 'root'@'localhost' (using password: YES)" — before any repair or exclusion could even apply, and before the gate ever saw a fresh backup. This was a pre-existing gap (not something introduced by this session's new steps), just not surfaced until a wizard step needed its own fresh database connection with a password.

Fixed: `wizard_ctx_from_parts` now takes an explicit `db_password: Option<String>`; the three commands each gained a `db_password` Tauri parameter, resolved via the existing `resolve_db_password` helper (explicit value, else `XAMPP_TOOLBOX_DB_PASSWORD` env var — same precedence as `run_backup_cmd`). Frontend now passes `dbPassword()` (reads the single `#db-password` field) on all three invokes. The "Run a step out of sequence" screen has no password field of its own — it deliberately reads the same Advanced-mode field rather than duplicating a secret input; documented this in both the screen's intro text and `CUTOVER_WIZARD.md`. Full gate green; rebuilding for the VM.

## Pickup 2026-11-10: corrupt-database handling, consolidated Settings screen, 1.0.0

Version bumped to **1.0.0** (from 0.13.17) across Cargo/npm/Tauri manifests; full release build (tests, Clippy, UI build/smoke, packaging regression, installers) passed and `release-hashes.json` is current.

Addresses the backup-verify corruption blocker from `docs/archive/NEXT-SESSION-2026-11-09-cutover-blocked-on-backup-verify.md` (now marked resolved): two new cutover-wizard steps, `ReviewServiceRegistrations` and `HandleCorruptDatabases`, run before the pre-flight gates. The latter lets you repair (`mariadb-check`/`mysqlcheck --auto-repair`, best-effort — reliably fixes MyISAM/Aria, often not InnoDB dictionary-mismatch corruption) or explicitly exclude each database that fails backup verification with the mysqldump 1932 signature; a new `BackupScope::FullExceptConfirmedCorrupt` lets such a backup still count as full-install for the gate/Promote without touching the gate's own check code, and without affecting any other `exclude_databases` entry point (Autopilot, the manual Prepare page). Excluding never excludes that database from the live upgrade itself. Details and CLI examples: [docs/CUTOVER_WIZARD.md § Corrupt databases and service registrations](docs/CUTOVER_WIZARD.md#corrupt-databases-and-service-registrations).

Automatic upgrade's own preparation phase calls the pre-flight gate directly and can reach it with the session's `current_step` sitting somewhere other than these two new steps. Added a "run a step regardless of current step" override — CLI `cutover wizard run --step <name> --force-step` (already existed) plus the missing CLI commands to stage the repair/exclude choices and service-registration confirmations (`corrupt-db-candidates`, `stage-corrupt-db-actions`, `service-registrations`, `confirm-service-registrations`), and a new GUI equivalent backed by `cutover_wizard_run_step_forced`. Confirmed starting a new wizard session to work around this would desync Autopilot's own progress tracking (same session file) — don't do that; the force-step path doesn't touch `current_step` or reset anything.

The first GUI cut of this (a "View"/"Stage"/"Confirm" set of buttons tucked inside a collapsed "More tools" disclosure, below the main Run button) tested badly in the user's hands on their first live attempt — the controls that change what gets run sat visually disconnected from the Run button and from each other. Reworked same day: a **Step to run** selector sits directly above the steps list (not hidden in a disclosure); picking a step immediately shows its detail panel right below the selector; there is exactly one **Run** button at the bottom of that block for every step, including `handle_corrupt_databases`/`review_service_registrations` — staging those panels' selections now happens automatically as part of clicking Run, not as a separate button. Fixed the confusion, not just reported it.

Two more rounds of user feedback on the live VM, same day: (1) the "dry run, nothing was changed" result after Run gave no reason why — added a warning banner directly above the Run button, before you click it, whenever the picked step would run as a dry run, with a **Go to Advanced mode to authorize** button that jumps straight to the right section and focuses the field; (2) the dropdown only shows each step's long GUI title ("Repair or exclude databases that failed backup verification"), not the short name ("Handle corrupt databases") used in chat/docs — worth remembering that gap exists, not something to "fix" since the title is the right UI text.

The user then asked to move the whole step-runner out of Advanced mode onto its own screen — I initially over-applied this and moved *all* step execution out, breaking Advanced mode's normal self-contained end-to-end flow (you'd have to leave it just to click "Run current step"). Corrected once the user pushed back: Advanced mode's Cutover wizard step is fully self-contained again — session setup, authorization, steps list, Run current step, Rollback/recovery, weak-baseline banner, exactly as it worked before any of this session's wizard-GUI changes. The separate mode card, renamed **Run a step out of sequence**, is now a narrow, self-contained tool for exactly one job: force a named step to run on a session another flow (notably Automatic upgrade, whose preparation phase calls the gate directly) left out of step. It has its own step picker, its own copies of the corrupt-db/service-registration panels (`jump-*` element ids, parallel to the plain ones in Advanced — `PanelIds`-parameterized render functions so the same logic drives both without either screen reaching into the other's DOM), and always calls `cutover_wizard_run_step_forced`, never the plain current-step command. The three `offerResumeOnLaunch` recovery paths go back to opening Advanced (with `goToGuideStepId("cutover-wizard")`, which the intermediate version had dropped — Rollback wasn't visible without it). Smoke suite updated to match throughout (mode-card count landed at 7, the two recovery-destination assertions check `#advanced-app` again, the step-execution confirm-dialog test no longer navigates to a second screen). Full gate green after each round — this kind of back-and-forth is expected for in-app UX; the fix each time was listening to what didn't work, not defending the previous design.

Also added a consolidated **Settings** screen (new mode card on the picker): all 16 `AppSettings` fields on one page, live-mirrored with their existing inputs in the Advanced flow's guide steps (`mirrorField`, `ui/src/main.ts`) rather than a second source of truth. Plus an "apply environment overrides on restart" relaunch mechanism for `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS`, the two `HTDOCS_RECONCILE_*` limits, and the database password (env-only, never the relaunched process's command line) — `ALLOW_PRODUCTION_WRITES`/`_READS` are deliberately excluded from this, since they're meant to be an out-of-band confirmation nothing in-app (including this screen) can grant alone.

Fixed two Playwright smoke-test regressions the Settings screen introduced (an unscoped `getByLabel("Work root")` now matching two inputs; a hardcoded five-mode-card count) before the release build.

Next: the user's own VM run (real production XAMPP, ~90 databases, several with genuine table corruption) is mid-cutover via Automatic upgrade — they're applying the force-step workaround there now. Not yet done: wiring repair/exclude directly into Autopilot's own task list (so it doesn't need the Advanced-mode detour at all) — explicitly deferred, user said CLI/GUI force-step is enough for now.

## Pickup 2026-11-07: seventh audit (docs/archive/results-2026-11-07) fixed

All 34 findings in `docs/archive/results-2026-11-07/` were valid and are fixed, one commit each with a regression test, merged into this branch (not pushed). Triaged for the actual audience (one admin upgrading their own dev XAMPP): normal-use breakage first (WIZ-N2 nested/customised vendor-folder files, AP-A02 Start over, PREP7-4 nested scan, PREP7-1 portless my.ini, PHP-A01 prepend/append, AP-A01 ABSPATH), then crash-window data loss, then UX/hardening. Full gate passed with `-IncludeUiSmoke` and the PHP protocol test: 762 lib tests + integration suites, Clippy, UI build, packaging, 709 UI smoke checks.

Operator-visible changes worth knowing: automatic mode now refuses (sends you to Advanced) when shared non-program folders such as sendmail/MercuryMail hold production-only or changed files; staging needs extracted size + 512 MB free before replacing the old stage; phpMyAdmin switch needs incoming size + 256 MB; PHP prepare disables auto_prepend/append on its test server and warns; a fixed-path ABSPATH site is skipped in rehearsal; trusting an older Local HTTPS authority lacking DNS/IPv4/IPv6 limits is refused (set up HTTPS again); test DB import/query refuse unless this work folder's own server is running; copied work-folder runs refuse to resume.

Follow-ups (same day, merged; gate passed again: 765 lib tests, 720 UI smoke checks): changed top-level files (xampp-control.ini) and settings inside vendor program folders are listed "for review" without blocking automatic mode; the phpMyAdmin storage probe verifies datadir/port/account before reading tables; wp-config.php require/include of files outside the copy is refused like a fixed ABSPATH (plain relative includes accepted); a run copied from another work folder opens an explanation page instead of Resume.

Known residuals: BAK-N4 can't inspect dictionary/redo external paths; the review-only list can't tell untouched old vendor defaults from customisations; a copied run mid-live-cutover leaves both choices refused (manual fix); PHP-A03 check facts aren't persisted across relaunch (wording says so). The audit's reproduction harnesses for INF-1/INF-2/ENT7-1/ENT7-2 now fail by design. VM additions: real CHECK TABLE after reimport, first-start crash, httpd -t with nested Include/${Define} and missing certs, aria_chk orphan locking, SMTP sendmail.ini promote, Root-store trust.

## Pickup 2026-11-07: release-readiness audits fixed

Two code audits after the backlog closed (2026-11-06: 2 High, 10 Medium; 2026-11-07: 2 Medium and Lows left by those fixes) are fully fixed with regression tests; the table is in "Release-readiness audits" in docs/PASS6-FIX-PROGRESS-2026-11-05.md. Operator-visible: Local HTTPS refuses one-word names such as `nas` (use `nas.lan`); authorities older versions issued for them can still be removed. Code is complete for launch scope. Before release: `cargo fmt` as its own commit, merge to `main`, rebuild the release artifacts (`target\release` predates these fixes), then the launch gate's VM qualification checklist.

## Pickup 2026-11-06: deferred improvements implemented

The 18 deferred (D) IDs are done as well, one commit each with a test (see the D table in docs/PASS6-FIX-PROGRESS-2026-11-05.md). Backlog: **141 implemented, 0 partial, 0 open**. Final local gate: passed. 780 workspace tests passed, 11 opt-in tests ignored; Clippy, UI build, packaging, protocol scenarios and all 690 UI smoke assertions passed. Next: the launch gate's VM qualification checklist. Cases the D work makes newly worth a VM look: locked renames and tablespace files under antivirus, the DNS check after adding a site, a junction project under htdocs, a lock held by an elevated window, and cancelling a long rehearsal.

## Pickup 2026-11-06 (later): limited-support contracts enforced

The 32 limited-support (L) IDs are done as well: each restriction is enforced with a refusal before any change and a test, or an existing refusal plus a documented manual procedure (storage repair, in PHPMYADMIN_UPDATE_GUIDE.md). Backlog: **123 implemented, 2 partial, 16 open**; only deferred (D) improvements remain. Final local gate passed (767 tests, 684 UI smoke assertions). Next: the launch gate's VM qualification checklist, including the scope-boundary proof for the L restrictions.

## Pickup 2026-11-06: must-address packages implemented

All eight must-address work packages (M1–M8, 61 report IDs) of the [launch gate](docs/PRODUCTION-LAUNCH-GATE.md) are implemented, one commit per fix on `fix/independent-review-seven-issues` (not pushed). Backlog: **91 implemented, 8 partial, 42 open**; the open ones are the L/D dispositions. The final local gate passed (746 workspace tests, Clippy, UI build, packaging, protocol scenarios, 684 UI smoke assertions). Commits and tests: [progress](docs/PASS6-FIX-PROGRESS-2026-11-05.md), "Must-address work packages (2026-11-06)".

Next: the launch gate's **release qualification checklist** on a disposable VM (supported-path runs, restore drill, interruption/failure, preservation/finalize, scope boundaries, artifacts), then enforce and test the L contracts that are adopted. Operator-visible behavior changes are listed in the progress document.

## Pickup 2026-11-05: sixth audit fixes in progress

All ten reviewer scopes are now in `docs/archive/results-2026-11-05/`. Reports
04/06/08/09 arrived in `e3e4f36`; report 07 is the descriptively named wizard
report. Start with the [recommended production launch gate](docs/PRODUCTION-LAUNCH-GATE.md),
then the [reconciled finding ledger](docs/PASS6-FINDINGS-2026-11-05.md) and
[sixth-audit progress](docs/PASS6-FIX-PROGRESS-2026-11-05.md) for the
implementation batches and test evidence. The older readiness
statement below predates these findings. The audit is not closed.

**Backlog: 141 numbered findings — 30 implemented, 17 partial, 94 open.**
The former 82-finding count omitted the four newly available reports. They
add 59 IDs. STO S3 stays partial; AP #4 partly inherits the wizard resource
checks. This reconciliation changes documentation only, not application code.

Launch triage is a separate dimension: **61 must-address report IDs in eight
work packages, 32 guarded/qualified limited-support cases, 18 deferrable
improvements.** Do not implement every compatibility feature as a launch
requirement. Some limited-support cases already refuse safely. Do not treat
a proposed restriction as implemented, waive a destructive path with a
warning, or silently disable a feature; all currently shipped modes are
assumed until an explicit enforced scope cut. Existing implemented fixes still
need the launch-gate VM qualification.

**Current pickup: all ten implementation batches are committed and pushed,
through `dac83d1` on `fix/independent-review-seven-issues`.** Latest workspace
validation passed 682 workspace tests in total: 613 library tests, 20 desktop-library tests and the
CLI/integration suites, with 11 existing opt-in tests ignored. All-target
Clippy with warnings denied passed. The complete UI/build/packaging/protocol
gate passed in batch ten, including all 23 protocol scenarios and 684 UI smoke assertions.
The actual PHP metadata probe passed with a temporary INI and no scanned
overrides; 77 PHP tests and Clippy also passed after the final message edit.

**Prepare PHP again** for the source-extras inventory; old preparations are
refused. **Prepare MariaDB again** for the rehearsal safety version. Existing
interrupted-operation recovery remains available. No real XAMPP/database or
services were changed.

**Next: BAK F3, recovery-copy endpoint binding.** Every status/list/export/
shutdown client must use the validated recorded copy endpoint, never fall
back through mutable my.ini to production 3306. Use generated-argument tests
and disposable dummy listeners only, never a real database or service.

Then prioritize HTTPS #1/#2/#8 (certificate dependencies, hosts bytes and
protected project roots), AP #1 (automatic/wizard rollback reconciliation),
AP #5/WIZ F7 (preview/content preservation), and BAK F2/F7/F8/F9/F13
(backup scope/completeness). HTTPS recovery/downtime findings, AP #2/#3/#4
and PMA F1/F2 follow. The ledger keeps all remaining IDs and subparts.
PHP F3/F4 remain open but no longer lead the queue. PHP F12 is partial:
unreadable configs now block, while ANSI support
and prepared-INI line endings remain open. Storage S12, other partial findings
and actual service/vendor/crash/resource qualification also remain open.

The following batch notes are historical. Their remaining-work statements
describe that batch's point in time; the current progress queue takes priority.

The first local batch protects newer data during storage recovery and full
promotion, journals rollback destinations before renames, detects external
InnoDB tablespaces, and hardens interrupted recovery and launch discovery.
No real XAMPP installation or database was changed. Do not release until the
remaining findings and VM qualification are complete.

That first batch was committed and pushed as `27c6612`. The second local
batch isolates MariaDB rehearsal outputs, requires readable log evidence,
uses SQL table names for the baseline, checks disk capacity before copies,
preserves the DB health endpoint, and checks Apache config before PHP stops.
Previously prepared MariaDB builds must be prepared again. See the progress
document for validation and the remaining process/downtime recovery work.

The second batch was committed and pushed as `203b62f`. The third batch adds
a durable stop-recovery record before service stops and an Advanced **Start
production again** action for pre-promote failures. Recovery verifies the
original runtime/service/directory, preserves prior stopped states, and
invalidates the old snapshot before restarting. Read/space/volume/backup
and managed-process checks run before downtime; wizard confirmation uses the
current form. Full local validation and the remaining queue are in the
progress document. Real service/crash/resource qualification still needs the VM.

The third batch was committed and pushed as `d46e641`. The fourth batch
handles lost shutdown replies and pending transitions in storage repair,
refuses a new repair of an intentionally stopped database, and closes an
untouched attempt after a verified restart. A real Windows journal-lock
regression covers failed Repairing/final checkpoints. Start/health errors
and recovery guidance now distinguish the observed states. See the progress
document for validation; storage S4 and S12–S14 remain open, alongside the
other audit findings and VM qualification.

The fourth batch was committed and pushed as `bf480d7`. The fifth adds
`phpmyadmin storage-status` (journal discovery without DB access) and
`storage-repair <version> --approve --confirm-root <install>` for GUI-free
resume. Offline work additionally requires `--allow-offline-repair`; the
root password stays in `XAMPP_TOOLBOX_DB_PASSWORD`. Existing storage-recover
can abandon a pending attempt. Storage S14 is implemented; S4 and S12–S13
and actual vendor/service qualification remain open. Validation is in the
progress document.

The fifth batch was committed and pushed as `dc2ba8d`. The sixth addresses
Storage S13: control credentials, matched account and existing grant identity
are verified before the protocol can diagnose corruption and request downtime.
Shutdown/health recovery stays independent of the control login. A PHP-8+
fixture executes the actual protocol with fake mysqli and no DB/network;
include it with `scripts/check.ps1 -ProtocolPhp <php.exe>`. Validation is in
the progress document. Storage S4/S12, other audit findings and actual
vendor/service qualification remain open.

The sixth batch was committed and pushed as `8c0390e`. The seventh addresses
Storage S4: upgrade/rebuild and unverified table-check results refuse before
offline repair; only explicit Aria corruption qualifies. A clean offline
check saves NoDamage before startup, resumes failed startup without further
repair, and closes with unresolved storage after verified health. No grant
is attempted on that path; the UI keeps validation blocked. Older startup
journals remain compatible. Regression evidence and validation are in the
progress document. S12, partial storage items, other audit findings and VM
qualification remain open.

The seventh batch was committed and pushed as `cb8aab9`. The eighth addresses
PHP F6: hashed source extras/packages/logs must still match preparation,
including added and removed files. Checks run before copying, before stopping
and after Apache stops before any rename. Old PHP preparations need to be
prepared again; existing switch recovery remains available. Unreadable carry
entries now refuse. Validation and the conservative source-inventory scope
are in the progress document; PHP F2/F12 and VM qualification remain open.

The eighth batch was committed and pushed as `bfe3e28`. The ninth fixes the
silent-skip portion of PHP F12: unreadable/undecodable Apache configs or
configuration links block PHP updates with a visible reason. Tests cover an
ANSI comment hiding CGI and a locked second-module config. ANSI support and
prepared-INI line endings remain open, as do PHP F2 and the other audit/VM
items. Validation is in the progress document.

The tenth batch (`dac83d1`) addresses PHP F2. Every inspected PHPINIDir must
point to this install's absolute php folder; a fresh CLI probe must load its
php.ini and absolute php/ext directory. Scanned INI overrides and an
Apache-specific INI refuse. Checks run during preparation, before incoming
copy and again before the stop journal. Existing preparations receive the
fresh switch check; interrupted switch recovery is unchanged. Configuration
is not rewritten. Real service/environment/vendor qualification remains open.

## Historical status 2026-11-04: superseded readiness review

This assessment and the older dated notes below are retained as history.
Their readiness claims, planned milestones and uncommitted-change statements
are superseded by the current sixth-audit progress and pickup above.

All five modes (full upgrade, PHP, MariaDB, phpMyAdmin, Local HTTPS/domains)
are implemented. A full review of the production-write paths found no
blocking design problems. These fixes were made (not yet committed or
released):

- **PHP rollback** no longer overwrites `httpd-xampp.conf` edited after the
  switch: the journal records the hash the switch wrote; if the file changed,
  only the updater's DLL preload block is put back, and an unidentifiable
  block refuses before anything stops (`config_to_restore`).
- **MariaDB status** offers only preparations the switch would accept
  (this install, current version and `my.ini`), newest first.
- **Install registry**: a work folder on a disconnected drive or share now
  blocks instead of being skipped as deleted.
- **Tablespace repair**: table names with a `.` (`@002e`) were split wrongly,
  so DISCARD could hit another table; the SQL name now comes from the file.
- **Cutover wizard** Stop test stack also stops the test site on 8080.
- **Packaging**: NSIS installs per machine. (The `sign.ps1` signing hook
  added here was removed on 2026-11-06: releases ship unsigned.)
- **Check for updates** button in the footer (GitHub releases; only on
  request).
- `LICENSE` added; yanked `async-executor` updated.

Still to do before release: publish
releases (unsigned, with SHA-256 hashes) on GitHub so the update check finds them, `cargo fmt` as its own
commit, merge to `main`, re-enable CI, then the VM end-to-end pass below.

---

Earlier notes, last updated 2026-10-31, after completing the phpMyAdmin update flow. The full design and findings are in [docs/PHP_ONLY_MODE_PLAN.md](docs/PHP_ONLY_MODE_PLAN.md), [docs/LOCAL_HTTPS_PLAN.md](docs/LOCAL_HTTPS_PLAN.md) and [docs/LOCAL_DOMAINS_PLAN.md](docs/LOCAL_DOMAINS_PLAN.md). This file is the short version: where things stand, the rules to work by, and what to do next.

## Current status at a glance (2026-10-31)

**Latest: MariaDB-only mode started; M0 research done.** The user confirmed
0.10.9 works on their install: the schema review after repair, then
**Validate prepared update**. The phpMyAdmin flow is therefore closed apart from
VM acceptance. At their request, MariaDB M0 ran on official 10.11.19, 11.4.13,
11.8.9 and 12.3.3 zips and on copies of 10.4.32 data. Results and the design
changes they cause are in [the MariaDB plan §0.1](docs/MARIADB_ONLY_MODE_PLAN.md).
The headlines:

- Direct 10.4 → any LTS upgrade with `mariadb-upgrade` works. The first start
  always logs `[ERROR]` lines, so restart before checking the log.
- A crashed 10.4 is refused non-destructively, and 10.4 can't open upgraded
  data.
- 11.8+ changes the default charset/collation and snapshot isolation, so pin
  them.
- 11.4+ clients warn on stderr for passwordless root, but the exit code is 0.
- New dumps need two edits before 10.4 can import them.
- `mariabackup` stalls writes for about 4 s at production's MyISAM volume.

`D:\xampp` was only read. Its MariaDB was not connected to, backed up or
stopped. The planned production `mariabackup` read was dropped by the user:
nothing in this mode touches production; real-service testing is on the VM.

**M1 done** (plan §0.2). It adds `mariadb check` in the CLI, plus a GUI
"Check MariaDB" page behind the enabled MariaDB card. The check reads files
only and never connects. It also adds the support table and the downgrade
blocker in the audit, pre-flight and cutover gates. Passed:

- workspace tests and Clippy with warnings denied
- the frontend build and the packaging regression
- the full UI smoke suite

**M2 done** (plan §0.3). It adds `mariadb release list [--online]`,
`mariadb release pin`, and `mariadb download`. Both published hashes must
agree, and only general-availability releases of supported long-term lines
can be pinned. Live qualification against mariadb.org passed, including the
mirror fallback.

**M3 done** (plan §0.4). It adds:

- `php test-instance create --db-port`, which gives an instance its own
  MariaDB built from XAMPP's empty template, never live data
- `mariadb test-instance start|stop`
- `mariadb prepare`, which builds the folder, makes `my.ini` acceptable to
  the new server (pinning old defaults), and rehearses on a `mariabackup`
  copy. The rehearsal takes a baseline check with the old server, upgrades,
  restarts, and checks tables, the log and site logins.

10.11 and 11.8 were qualified on a test instance, along with failure cases.

**M4 done** (plan §0.5). It adds `mariadb switch`, `mariadb rollback
[--dump-first]`, `mariadb finalize` and `mariadb status`, with a journal and
recovery. Qualified on the test instance:

- a 10.4 → 11.8 switch
- a manual rollback that lost the post-switch writes as warned, with the dump
  keeping them
- an automatic rollback on a failure after the swap
- the stale, open-journal and leftover gates
- a final 10.11 switch

**M5 done** (plan §0.6). The GUI covers versions, line-skip confirmation,
prepare, review, ready-to-switch, the 8-task switch list with Cancel off from
the stop, the result, rollback (dump-first by default), finalize and
recovery on launch. It's covered by Playwright with a mocked backend.

**0.11.0 is built** (2026-11-01). Both unsigned x64 installers (MSI and
NSIS) are in `target/release/bundle/`, with their versions and hashes
verified; see `docs/archive/COMPONENT_UPDATES_PROGRESS.md`. **Next:**

- click through the real app against a test instance
  (`php test-instance create --db-port 3308`, then point the app's XAMPP
  folder setting at it)
- M6 on the Windows VM with the real service: line jump, forced failure,
  crash, rollback after writes, finalize

**0.10.9 schema-review handoff:** the user's 0.10.8 repair restored access,
but validation then stopped at the separate changed-storage-SQL acknowledgement.
Repairing privileges does not review existing columns/indexes against a new
release; no review checkbox is automatically ticked.

The app now loads a bounded comparison of both verified official release SQL
files, using the same byte-comparison decision as backend validation. Changed SQL
is displayed in the GUI. Successful repair focuses the outstanding schema review
and explains that storage passed. Before runtime validation starts, a fresh
review preflight checks whether acknowledgement is required. If missing, the UI
shows the review step without calling validation or clearing an unused password.
An explicit acknowledgement is retained unless the comparison/preparation changes.
An SQL-comparison loading error preserves and reports the successful repair
outcome separately. Unchanged SQL does not require acknowledgement.

The comparison performs no database queries and never executes SQL. It does not
claim to verify the existing schema. Backend schema/ALTER and readiness gates
remain intact; diagnostics select the requirement flag, not SQL bodies.
Unit coverage verifies changed/unchanged SQL and size bounds; GUI regressions
cover post-repair focus, no automatic tick, preserved credentials, explicit
review, diagnostics redaction and comparison failure after successful repair.
Workspace tests, Clippy, frontend build, full UI smoke suite, targeted formatting
and packaging regression passed for 0.10.9. No production database, service or
HTTP endpoint was queried or changed by this work.
Both unsigned 0.10.9 x64 MSI/NSIS installers were built and their embedded
versions and SHA-256 hashes verified without installing them. See the artifact
table in `docs/archive/COMPONENT_UPDATES_PROGRESS.md`. A schema-review prompt alone does
not require rerunning database repair.

**0.10.8 storage recovery:** the user confirmed all 19 storage tables now pass on
MariaDB 10.4.11 after repairing the corrupt `mysql.db` Aria table and granting
the control account its storage permissions. Their remaining blank-password
warning is independent; browser login and combined validation still need to run.

At the user's explicit request, the app now performs these steps. Failed storage
checks offer **Repair storage access** with a transient root password, typed
installation folder and explicit scoped-grant approval. The fixed private PHP
protocol verifies the server datadir/port/root identity, the control account
actually matched over TCP, an existing account and grant-table health. It grants
only SELECT/INSERT/UPDATE/DELETE on the configured storage database, escaping
database wildcards; users, passwords and existing storage schema are unchanged.

Separate approval enables offline database recovery: verified layout/tools,
clean shutdown, full stopped-data backup with SHA-256 verification, targeted
Aria `mysql.db` repair/check, verified service or portable restart, scoped grant
and storage recheck. The durable repair journal resumes after interruption;
backups and failed-copy/tool/startup evidence are retained. Changed tools/config/
service identity, links, unknown layouts or unsafe process state block recovery.
Pending repair blocks competing component updates and new cutover execution.
No application data table is repaired and no backup is automatically restored.

The real disposable qualification passed for deliberate privilege-table damage,
verified backup, offline repair, portable restart and preserved application data.
Browser tests passed for typed confirmation, separate offline consent, password
clearing/redaction, protected Cancel, recheck and recovery at startup. Tests use
copied programs/templates and owned fixture processes; the vendor data directory,
services and endpoints are untouched. See the user guide for supported layouts.
Final workspace tests, Clippy with warnings denied, frontend build, full UI smoke
suite, targeted formatting and packaging regression passed. Repair approval now
shows the exact configured account, storage database and TCP endpoint before
enabling the action; that preview is not persisted to diagnostic logs.
Both unsigned 0.10.8 x64 installers were built and their embedded versions and
SHA-256 hashes verified without installation. Artifact details are in
`docs/archive/COMPONENT_UPDATES_PROGRESS.md`. The user's already-passing installation
can proceed to **Validate prepared update**; repair is offered on failed checks
or pending recovery, and never runs automatically against a passing installation.

**0.10.7:** the user's latest log (`session-20261031T054312.795Z-6460.jsonl`,
from 0.10.6) confirms preparation is now eligible for validation. Storage remains
blocked: the control account connects but SELECT checks fail on release tables.
The old log has no per-table server error numbers, so it cannot establish whether
the cause is permissions or a table/schema problem. New checks record numeric
database errors by canonical release table in the report and UI; unreadable-table
codes also appear in persistent log findings. No raw server messages or
credentials are recorded. Re-run **Check configuration storage** with 0.10.7 and
inspect the numbers before deciding on any repair. No grants/authentication
changes or validation bypasses were added.

Automatic upgrade, PHP update, Local HTTPS, Local domains and Advanced now share
the viewport-fixed progress presentation already used by phpMyAdmin. Existing
Cancel availability and protected phases are preserved. Advanced shows activity
before its first progress event and focuses the result on completion, provided
the user has not changed steps. The UI suite checks all five panels at different
scroll positions and retains the cancellation, confirmation and recovery checks.
The copied-stack storage qualification passed, including missing-table 1146 and
denied-SELECT 1142 diagnostics, in an isolated fixture with source fingerprints
unchanged. No production service, endpoint or database was queried or changed.
Workspace tests, Clippy, the frontend build, full GUI smoke suite and packaging
regression passed. Release version fields are synchronized at 0.10.7.
Both unsigned x64 MSI/NSIS installers were built and their embedded versions and
SHA-256 hashes verified without installation. See the 0.10.7 artifact table in
`docs/archive/COMPONENT_UPDATES_PROGRESS.md`. Install either bundle, re-run the storage
check and send its numeric findings or new session log.

**0.10.6:** the supplied `phpmyadmin-prepare.json` identified the exact preparation
blocker: no local patches, and only three omitted `vendor/bin` CLI stubs. The
comparison now classifies absent helpers using in-memory provenance from the
verified archive, not filename/version allowlists or saved report metadata.
They are listed separately; missing/changed runtime vendor files and changed
stubs still block. Re-preparation is required to replace the old ineligible
marker. The actual official 4.9.2 → 5.2.3 reproduction with those helpers omitted
passed in a synthetic installation, with source hashes unchanged. No XAMPP
programs, services, HTTP endpoint or database were used. The user's independent
storage-table access failure still needs account/schema diagnosis; no grants or
authentication choices were changed.
Workspace tests, Clippy, frontend/release builds, the full UI smoke suite,
packaging regression and synchronized version checks passed. Both 0.10.6 x64
MSI/NSIS installers were built and version/hash-verified without installing them.
Install 0.10.6 and prepare phpMyAdmin again; the existing verified ZIPs can be
reused. Storage-table access must still pass before installation.

**0.10.5 phpMyAdmin UI:** added a viewport-fixed progress/Cancel panel during
operations and local result/finding focus on completion, compact summaries and
correct inline checkboxes. File preparation now explicitly reports eligibility
for validation. Pending runtime validation is informational; actual preparation
blockers are prioritized and prevent the GUI from offering validation, as does
a known failed storage check. A passing recheck/approved repair restores that
action only when preparation is eligible. Diagnostics record selected blocker
and warning messages plus eligibility/storage outcome flags.
The user's new log confirms preparation completed with blockers and storage
tables were unreadable; their exact preparation findings are needed to diagnose
the remaining backend issue. No database permissions or validation gates were
waived. Long-page/short-window smoke tests and visual inspection passed.
The user supplied the storage findings: the control account connected without
a password, but table reads failed. This does not identify the separate file-
preparation blockers. The configured control account is used even if a root
fallback password is supplied. Do not change grants or bypass either gate
without diagnosing the actual preparation review and storage configuration.
Both 0.10.5 x64 MSI/NSIS installers were built and version/hash-verified without
installation. Workspace tests, Clippy, frontend build, full GUI smoke tests,
packaging regression and version checks passed. No live XAMPP changes were made.

**0.10.4:** the user's log confirms PHP 8.3.36 switched successfully. The next
phpMyAdmin preparation failed on the **4.9.2 comparison baseline**, after the
5.2.3 target had extracted successfully. Reproduced against the official,
hash-verified 4.9.2 ZIP: its three Composer CLI entries are Unix symlinks.
Comparison baselines now store bounded, validated `vendor/bin` link-target
payloads as ordinary files; no filesystem links are created or followed.
Upgrade ZIPs still reject all symlinks. ZIP failures name the version, entry and
reason. Real online/offline 4.9.2 baseline qualification passed in disposable
folders, without using XAMPP processes/services/databases. After installing
0.10.4, retry phpMyAdmin file preparation; existing verified archives are reusable.
Workspace tests, Clippy, frontend/release builds, packaging/version checks and
the real 4.9.2 baseline qualification passed. Both x64 MSI/NSIS installers were
built and metadata/hash-verified without installing them. No XAMPP service or
database was accessed by this qualification.

**Cross-version verification:** in response to the user's requirement for generic
fixes, expanded fixtures across four version labels, three CLI names and another
vendor-package path. Added and ran an official baseline matrix for 4.8.5,
4.9.11, 5.1.4 and 5.2.3; all passed, alongside the earlier real 4.9.2 test.
The rule is structure-based, with no version/CLI-name allowlist. These are
test/documentation changes only; the existing 0.10.4 installers already include
the generic runtime fix. No new installer or version bump was needed.

**0.10.3:** the next VM screenshot showed an 8.3.36-1 switch rolled back because
Apache still referenced `php/icudt71.dll`. Replaced append-only preload edits
with target-specific managed-block reconciliation, validated literal PHP DLL
references during preparation and bound the resulting Apache plan by hash.
Custom directives are preserved; missing unmarked/custom DLLs fail early.
**Prepare PHP again with this version** after finalizing the rolled-back run.
The existing rollback journal remains readable. No real XAMPP files/services
were modified here. See the PHP plan's P6 section for details.
Both 0.10.3 x64 MSI/NSIS installers were rebuilt and their metadata/hashes
verified without installation. Workspace tests, Clippy, frontend build, GUI smoke checks,
packaging regression and synchronized version checks passed. Live-service VM
acceptance remains pending.

**0.10.2:** fixed the retained-PHP folder blocker reported from the VM. Existing
`php-previous-*` folders may coexist; each switch selects an unused backup name
and records it in the journal. Recovery/finalization use that exact copy, and
deletion remains optional. Active/unreadable journals still block new switches.
Added collision, keep/delete, archive and crash-recovery regression coverage.
No real XAMPP folders or services were changed. See the current PHP plan's P6
section for details. Both 0.10.2 x64 MSI/NSIS installers were built under
`target/release/bundle/`; version metadata and hashes were verified without
installing them. Separate live-service/VM acceptance remains pending.
Workspace tests, Clippy, builds, packaging/version checks and the full UI smoke
suite passed for 0.10.2, including suffixed-backup confirmation/finalization.

The user previously requested persistent logs before testing again. Version
**0.10.1** adds per-session desktop/CLI JSONL diagnostics, progress/errors and
selected recovery outcomes, redaction, rotation/retention and an always-visible
log location/open-folder button. See [diagnostics](docs/DIAGNOSTICS.md). The
reported retained previous-PHP folder gate was left in place in that release
(superseded by 0.10.2 above). Both 0.10.1 x64 MSI/NSIS installers
were built under `target/release/bundle/`; their versions and hashes were
verified without installing them. Do not start unrelated feature work.
Workspace tests, Clippy, frontend build, packaging regression and the final full
UI smoke run passed, including the diagnostics coverage.

Release **0.10.0** was built after the phpMyAdmin completion commit. Both
x64 installers are in `target/release/bundle/`: MSI under `msi/` and NSIS
under `nsis/`. Version metadata and SHA-256 hashes were checked; installation
and Windows VM acceptance have not been run. The version bump is synchronized
across Cargo, npm and Tauri manifests/lockfiles.

The phpMyAdmin feature is implemented end to end on `feature/component-updates`.
The earlier 25–30% estimate is superseded by the milestone status below;
MariaDB is substantially larger and remains unimplemented. Local qualification
does not replace the separate Windows VM/release checks.

| Area | Current status |
|---|---|
| Earlier review fixes | Implemented and tested (`49c4ae8`) |
| Shared groundwork and component chooser | Mostly complete |
| phpMyAdmin updater | Implemented: checks/releases/preparation, config fixes, storage checks/approved missing-table creation, authenticated validation, installation, recovery, rollback, finalization and GUI |
| MariaDB updater | Planned; some shared foundations implemented |
| Existing PHP-only, HTTPS and local-domain features | Implemented; deferred VM checks remain |
| Final component-update VM qualification | Pending |

Read the [phpMyAdmin user guide](docs/PHPMYADMIN_UPDATE_GUIDE.md) for commands,
confirmation rules, runtime restrictions and recovery. The local end-to-end
qualification uses official 5.2.1/5.2.3 releases, copied Apache/PHP/MariaDB
programs, synthetic data/credentials and random loopback ports. Cookie/config
login, the swap, interrupted-journal recovery, rollback/finalization and warm
opcache are exercised. The vendor source hashes are checked before/after.
No real XAMPP services, database data, hosts file or Trusted Root were changed.

**Stop point requested by the user:** finish phpMyAdmin, update the docs, then
stop. Do not start MariaDB work automatically. Separate VM/installer acceptance
remains pending. See [component progress](docs/archive/COMPONENT_UPDATES_PROGRESS.md)
for the final check results and remaining qualification scope.

## Component features implemented (2026-10-31)

Current branch: **`feature/component-updates`**, from safety commit `49c4ae8`.
Read [docs/archive/COMPONENT_UPDATES_PROGRESS.md](docs/archive/COMPONENT_UPDATES_PROGRESS.md) first.
The first increment adds the two-level chooser, a read-only phpMyAdmin check
in the CLI and GUI, recorded/online release listing, shared versions/ranges
and swap mechanics, a cross-component journal guard, and backup exclusions
for component remnants. The second increment adds verified release pinning
and raw extraction in CLI/GUI: two published hashes must agree with the ZIP,
saved pins are validated, and extraction records file hashes. MariaDB updating
is still planned. The third increment adds separate archived baselines and
phpMyAdmin file preparation for review (CLI and GUI), carry-over/patch/theme
comparison, opt-in configuration fixes, and prepared/source hashes. The fourth increment adds
`phpmyadmin web-check <version> [--port 8189]` and a GUI **Check release page**
action after preparation. It starts temporary Apache with a credential-free,
generated configuration, verifies the PHP/SAPI/nonce and fetches the cookie
login page plus local CSS/JS. Only verified upstream files run; preserved
config/custom themes are not executed. It uses the cached pinned archive,
keeps sessions/logs under disposable work folders and stops/reaps its child.
The fifth increment adds `phpmyadmin storage-check <version>` and **Check
configuration storage** after preparation. It validates local main/control
endpoints, maps the target release's storage tables to configured names and
checks SELECT access with the control account, config-auth account or an
explicit ephemeral root-password fallback. Missing tables and unreadable tables
are reported separately. Credentials go through stdin to a fixed PHP probe,
never through arguments, disk files or settings. No tables or grants change.
The completion increment adds `validate`, `switch`, `rollback`, `recover`,
`finalize`, `status`, approved missing-table creation and credential-free test
instance creation. Validation binds exact preparation/runtime hashes; editing
files invalidates readiness. Old preparations without `validation_eligible`
must be prepared again. Standalone web/storage reports cannot authorize a
switch. Cookie login is tested with transient credentials; skipping requires
explicit acknowledgement. Switches have typed-root/write authorization, a
durable journal, verified incoming copies, health checks and automatic rollback.
The GUI restores recovery state on launch. Apache is not restarted by a swap.

**The user authorized automated testing along the way.** The workspace tests,
Clippy, frontend build, UI smoke tests and packaging regression pass, including
the first increment's previously deferred coverage. An isolated official-release
pin/download/extraction qualification also passed and cleaned up its temp folder.
Archived 5.2.1 retrieval and file preparation from official old/current archives
also passed against a synthetic install, with its source tree unchanged.
Storage SQL in 5.2.1 and 5.2.3 was byte-identical; no new tables were defined.
HTTP fixtures cover cookie/token handling, rejected redirects, failed login,
assets, error redaction and cancellation. Recovery tests cover crashes between
renames and journal writes. GUI tests cover schema approval, validation,
confirmation, switching, rollback, finalization and startup recovery. The
disposable real-stack qualification now exercises actual Apache/phpMyAdmin.
VM acceptance and PHP 8.4/8.5 research remain separate; runtime errors still
block an unsupported-PHP override.

## Pickup review (2026-10-31)

The review fixes are implemented on **`fix/component-update-safety`**, before any new modes. See [docs/archive/REVIEW-2026-10-31.md](docs/archive/REVIEW-2026-10-31.md), especially its resolution section. PHP recovery reconciles completed folder renames and persists Apache's backup before mutation; prepared PHP and its incoming copy are hash-checked, with source-config drift rejected; HTTP checks include client errors and body failures. Full upgrades preserve the user's phpMyAdmin config, staged phpMyAdmin uses the isolated database, and process-list failures no longer imply dead lock holders. `sys` is excluded from database listing, and phpMyAdmin warnings use dated upstream PHP ranges on patch updates as well as line changes.

**Previously prepared PHP must be prepared again:** older markers have no file hashes and are refused. Compatibility metadata is an offline snapshot of phpmyadmin.net's `version.json`, recorded 2026-10-31; it warns for unknown versions and needs refreshing until release discovery is built. N0 research remains next in the feature plan. No production settings changed.

Checks: workspace tests (outside the sandbox), Clippy, UI build, UI smoke tests and packaging regression; the optional synthetic PHP runtime test was also run successfully. VM qualification is still outstanding.

## Local HTTPS (fourth mode, added 2026-10-31)

Built and tried on a stock-XAMPP test instance (`test-instance create --ssl-port 8443`, then `https apply --no-trust --approve --confirm-root <instance folder>` and `https remove --approve --confirm-root <instance folder>`). **Next on the VM:** apply for real (the Apache service; Windows' Trusted Root dialog; a browser showing the padlock), "every account" as administrator, Firefox, then remove. Details and open items: [LOCAL_HTTPS_PLAN.md](docs/LOCAL_HTTPS_PLAN.md) §6–7.

- **Don't add test certificates to this machine's Trusted Root.** Tests use a private store; end-to-end runs here use `--no-trust`.
- Browsers refuse `*.localhost`-style wildcards (one-word parent); the tool refuses them too.
- The served-certificate check asks `httpd -S` where each name goes (a `_default_:443` host loses to any `*:443` host).

## Local domains (fifth mode, added 2026-10-31)

Built and tried on the same stock-XAMPP test instance with a scratch hosts file (`sites add --hosts-file <file> --approve --confirm-root <instance folder>`). **Never write this machine's real hosts file in tests.** Next on the VM: add and remove for real, with and without HTTPS, and a WordPress folder. Details: [LOCAL_DOMAINS_PLAN.md](docs/LOCAL_DOMAINS_PLAN.md).

## Next modes: MariaDB-only and phpMyAdmin updates (planned 2026-10-31)

phpMyAdmin is implemented; MariaDB M0 research is done (plan §0.1) and M1 is next. Plans with decisions taken: [docs/MARIADB_ONLY_MODE_PLAN.md](docs/MARIADB_ONLY_MODE_PLAN.md) and [docs/PHPMYADMIN_UPDATE_MODE_PLAN.md](docs/PHPMYADMIN_UPDATE_MODE_PLAN.md).

**Order:** shared groundwork (phpMyAdmin plan §8) → phpMyAdmin mode (N0–N6) → MariaDB mode (M0–M6). Start with N0 research.

- **Mode chooser goes two levels:** the "Update PHP only" card becomes **Update part of XAMPP**, which opens a screen with PHP, MariaDB and phpMyAdmin cards (phpMyAdmin plan §8.8).
- **MariaDB can't be rolled back by swapping programs:** the new server must never open the old data. The old `mysql` folder keeps the original data, and the new one gets a copy made while MariaDB is stopped. Rollback loses writes made since the switch.
- **A later full upgrade would put 10.4 programs on upgraded data,** so it becomes a blocker in the audit and pre-flight.
- **Facts checked on 2026-10-31:**
  - `D:\xampp` runs MariaDB 10.4.32 (end of life) and phpMyAdmin 5.2.1.
  - MariaDB 11.8.9's zip still ships `mysqld.exe`, `mysql.exe` and `mysqldump.exe`, and its SHA-256 matches both the REST API and `sha256sums.txt`.
  - phpMyAdmin 5.2.3 declares PHP `<8.4`.
- **Fixed on the safety branch after review:** the full upgrade now preserves phpMyAdmin `config.inc.php`; `sys` is filtered; PHP-mode warnings use the recorded published ranges; staged phpMyAdmin's normal and control connections are forced to the isolated TCP endpoint.
- **Never stop or write to `D:\xampp`'s MariaDB in tests.** Don't connect to it or back it up either (user, 2026-10-31); live-server work uses test instances and the VM.

## What this is

A third mode for xampp-toolbox, **Update PHP only**. It replaces an XAMPP install's `php` folder with a newer official build from windows.php.net (8.2, 8.3, 8.4 or 8.5; the newest build of each line only) and leaves Apache, MariaDB and the sites alone. The user is building it to upgrade PHP later, on their own schedule and on other machines. **They are not upgrading anything now.**

## Rules for working on it

- **Never change the user's real XAMPP (`D:\xampp`).** Reading it is fine. No writes, no stopping its services, nothing on its ports. Try switches on a **test instance** (below). Fingerprint `D:\xampp` before and after any real run and compare.
- **No machine-specific paths in code.** Everything comes from `--xampp-root`, `--work-root` or the app's settings.
- **GitHub CI is manual-only until release prep.** Test locally before committing:
  `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run build`, `npm run test:ui` (or `scripts\check.ps1`).
- **Commands that start a test Apache:** wrap them in `timeout` when piping output, as a safeguard. (The inherited-handle hang is fixed in `60a1cd1`, but the guard costs nothing.)
- **Edit Rust or Markdown containing backslashes with the Edit/Write tools,** not Python or sed through Bash. The shell halved `\\` and turned `\n` into real newlines several times.

## Done

| Milestone | What | Commits |
|---|---|---|
| Plan and decisions | `docs/PHP_ONLY_MODE_PLAN.md`; decisions Q1–Q6 in its §9 | `3b4d952` |
| P0 research | windows.php.net hashes, XAMPP's PHP wiring, Apache build (§0) | `3d30e26` |
| P1 check | `php check`; GUI mode **Update PHP only** with a check page; mode-chooser warning; audit and pre-flight warnings | `287fb0f`, `16a0090` |
| P2 releases | `php release list [--online]`, `php release pin <line> --approve`, `php download <version>` | `927458f` |
| P3 prepare | `php prepare <version>`: carry-over, `php.ini`, extension checks, test Apache on 8080 (§0.1) | `5ab6bad` |
| P4 switch | `php switch`, `php rollback`, `php finalize`, `php status`, `php test-instance create/start/stop` (§0.2) | `60a1cd1` |
| P5 GUI | Pages Choose version, Prepare, Ready to switch, Switching, Finished (incl. recover); IPC; Playwright tests (§0.3) | see `git log` |

Code: `src/php_update/` (`inventory.rs`, `support.rs`, `release.rs`, `prepare.rs`, `switch.rs`, `test_instance.rs`), `src-tauri/src/php_update_commands.rs`, `ui/src/php-update.ts`, the CLI in `src/main.rs` (`PhpCommands`). UI tests: `testPhpCheck`, `testPhpUpdateFlow`, `testPhpUpdateStopsAndRecovery` in `ui-tests/smoke.mjs` (shared mock `phpUpdateMock`).

Things a new session would otherwise rediscover (details in the plan's §0.1 and §0.2):

- **XAMPP's Apache ships older `libssh2.dll` and `nghttp2.dll` than PHP 8.2.35+ needs**, and Windows loads Apache's first, so curl fails. Prepare detects this by comparing DLL versions and preloads PHP's copies with `LoadFile`; the switch adds the same lines to `httpd-xampp.conf` and restores it on rollback. PHP's copy is preloaded only when it's newer: never OpenSSL, where Apache's is newer.
- **The development machine's `PATH` contains `D:\xampp\php`, but XAMPP doesn't add it** (P6, plan §0.4). Stock XAMPP relies on copies in `apache\bin`. Prepare now reads PE import tables and preloads every DLL PHP needs that Apache lacks or has older (e.g. 8.2.35's curl needs `brotlidec.dll`). **Test with the XAMPP folder removed from `PATH`**, or against a test instance made from the official zip, or this machine hides the problem.
- **XAMPP's `extras\browscap.ini` has to be carried over,** or PHP won't start.
- **PHP 8.4 deprecates `session.sid_length` and `session.sid_bits_per_character`,** which XAMPP's `php.ini` sets. Prepare comments out deprecated settings in the new `php.ini` only.
- **Only the current build of each line can be pinned:** archived builds only publish SHA-1.

## Reproducing the test setup

The scratch folders from the last session are gone. To set them up again, from `xampp-toolbox`, with any empty folders for `<work>` and `<instance>`:

```text
cargo build
target\debug\xampp-toolbox --xampp-root D:\xampp --work-root <work> php test-instance create --to <instance> --port 8181
set X=target\debug\xampp-toolbox --xampp-root <instance> --work-root <work>
%X% php test-instance start
%X% php release pin 8.2 --approve
%X% php prepare 8.2
%X% php switch 8.2 --approve
%X% php rollback --approve
%X% php finalize --delete-old
%X% php test-instance stop
```

Prepare's test Apache needs port 8080 free; the test instance uses 8181. On the instance, `php switch` needs no production opt-in. On a real install it also needs `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` and administrator rights.

## What's left

### P6: real rehearsal on a Windows VM (in progress)

First VM prepare: curl and intl didn't load under Apache (no PHP on `PATH`); fixed in 0.7.10 (§0.4). With 0.7.10 the VM's patch update (8.2.12 → 8.2.35-1) prepared and switched through the GUI. Still to do on the VM: a line change, a forced failure, a crash during the switch, rollback and finalize. Also find out why the VM's `apache\bin` has OpenSSL 3.0.11 when stock 8.2.12 ships 3.1.3.

The switch has only run against a test instance, whose Apache is a process, not a Windows service. P6 is the first run against a real service: a VM with XAMPP installed by the official installer, a patch update, a line change, a forced failure, a crash during the switch (then `php rollback`), and a check that Windows services and `PATH` behave as on the user's machine.

**Include at least one run through the GUI.** The P5 pages are only tested with Playwright against a mocked backend. The library calls are the ones the CLI ran in P4, but the IPC layer and the pages have never driven a real switch. Before the VM, a cheap check: point the app's XAMPP folder setting at a test instance (`php test-instance create`) and click through the GUI against it. No administrator rights needed; the typed folder is still asked for.

### Open items

- **Component backup exclusions are implemented on the feature branch:** several concrete top-level exclusions for previous/failed/incoming folders, plus `mysql/data`; regression coverage passes.
- **Prepared-folder verification is implemented on the safety branch:** complete file hashes, incoming-copy verification, and source `php.ini` / Apache config hashes. Reuse it for the next component modes.
- **Prepare's test port 8080 is fixed.** Add a `--port` option, as the test instance has.
- **Switch progress is a single line**, not a task list like the automatic upgrade's. Cancel is disabled by matching the "Stopping …" progress message (`PAST_CANCEL_PREFIX` in `php-update.ts`), so renaming that message in `switch.rs` breaks it silently. If it's changed, move the cut-off into the switch's report or a dedicated event.

### Unrelated items noted along the way

- **Production config leftover (not fixed, user's call):** `D:\xampp\apache\conf\extra\httpd-autoindex.conf` aliases `/icons/` to `D:/xampp-upgrade/staged/xampp-8.2.12/xampp/apache/icons/`, which no longer exists. It's probably a staging path that leaked in during an earlier full-upgrade run, so the full upgrade's config carry-over is worth checking.
- **WordPress review items the user chose to skip (2026-10-30):** the test URL of sites in a subfolder (e.g. `site/public` is served at `/site/`); the Options step's Scan button replacing the automatic scan; and the length of generated `wp_*` MySQL usernames.
