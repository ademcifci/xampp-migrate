# Fix plan (Windows-only)

This document tracks remediations from the independent code review (2026-10-17). The app targets **Windows only**; fixes use Win32 APIs and Windows tooling (`sc.exe`, robocopy, DPAPI) where relevant.

## Principles

- **Fail closed** on production safety; **explicit errors** instead of silent defaults in gates.
- Each fix ships with tests (unit and/or integration).
- Non-Windows `cfg` stubs may remain until trimmed; Windows binaries refuse to build elsewhere (`compile_error!`).

## Priority overview

| P | ID | Issue | Effort | Status |
|---|-----|--------|--------|--------|
| P0 | F1 | Path overlap (junctions / same volume) | Medium | **done** |
| P0 | F2 | Split “under production” vs overlap validation | Small | **done** |
| P1 | F3 | Deeper htdocs completeness before promote | Medium | **done** |
| P1 | F4 | Stronger “MariaDB fully stopped” checks | Medium | **done** |
| P1 | F6 | Health baseline aligned with production-read policy | Small | **done** |
| P2 | F5 | Stricter / explicit endpoint parsing in gates | Medium | **done** |
| P2 | F7 | Reduce `MYSQL_PWD` exposure | Medium | **done** (production + WordPress rollout; isolated test DB still uses env) |
| P3 | F9 | GUI version list without `innerHTML` | Trivial | **done** |
| P3 | F10 | Remove duplicate `same_drive` check | Small | **done** |
| P3 | F13 | Sensible default `work_root` on Windows | Small | **done** |
| P3 | F8 | Lock-file limitations (docs + UX) | Small | **done** |
| P4 | F11 | Logical backup vs physical datadir (messaging + gate) | Small | **done** |
| P4 | F12 | Windows-only crate layout | Small | **done** |
| P4 | F14 | Atomic `known-releases.json` in `pin_release` | Small | **done** |
| P4 | F15 | WordPress rollout mysql client password via defaults file | Small | **done** |
| — | — | Cold snapshot messaging (audit/plan/stage warn; stage not hard-fail) | Small | **done** |
| — | — | `health-probes.json` probe specs + optional `body_contains` | Medium | **done** |
| P1 | F17 | Robocopy `files_failed` enforced on backup, verify, assembly preview, overlay | Small | **done** |
| P2 | F18 | Rollback fails loudly when services cannot be confirmed started | Small | **done** |

| P2 | F16 | GitHub Actions on `windows-latest` (`scripts/check.ps1`) | Small | **done** |
| P3 | F19 | `release pin --approve` requires feed MD5 or `--without-feed-md5` | Small | **done** |
| P3 | F20 | Operator notes (htdocs limits, weak baseline, health redirects, tiered snapshot) | Small | **done** |

## November 2026 review ([review-2026-11-01/REVIEW.md](review-2026-11-01/REVIEW.md))

| P | ID | Issue | Status |
|---|-----|--------|--------|
| P1 | F21 | Hosts file encoding + fail-closed read; `production_backup`; atomic writes | **done** |
| P2 | F22 | Tablespace repair production lock + `ensure_no_other_update` | **done** |
| P2 | F23 | MariaDB switch backup reuse covers all DBs (incl. `mysql`) | **done** |
| P3 | F24 | MariaDB switch uncancellable section, slow shutdown verify, version match | **done** |
| P3 | F25 | MariaDB journal save/rollback, status, locks, table baseline timing | **done** |
| P3 | F26 | PHP switch absolute root, rename retry, pre-swap rollback parity | **done** |
| P3 | F27 | Local HTTPS + site add all-or-nothing rollback | **done** |
| P3 | F28 | MariaDB UI cancel PONR + finalize/delete-old messaging | **done** |
| — | F29 | OPERATOR.md + CLI finalize hint | **done** |

## Deferred (later)

Larger optional backlog: same-volume promote rename, deeper symlink scan, robocopy log progress, mock-server `release pin` test, rich vhost merge, `wizard.ps1` expansion.

## Implementation notes (completed)

- **F1/F2:** `safety_io::{paths_must_not_overlap, path_is_strictly_nested, paths_same_physical_location, final_path}`; junction test on Windows; autopilot `validate_inputs` uses strict nesting + overlap checks.
- **F3:** `FileInventory::htdocs_missing_from_preview` after htdocs resync (depth 12, 100k files cap).
- **F4:** `services::assert_production_mariadb_stopped_for_cutover` (SCM STOPPED + port + mysqld list).
- **F5:** `endpoint_confidence` + extra gate checks in `cutover::run_gates_scoped`.
- **F6:** `WizardStepId::reads_production_network`; baseline/health dry-run without read opt-in; autopilot `must_go_live` uses `reads_production()`.
- **F7/F15:** `MysqlClientDefaults` + `--defaults-extra-file` in `configure_client` and `wordpress_rollout::mysql_query_as_user`.
- **F8:** Stronger lock-file warnings in `lock.rs` and `work_root_guard.rs`.
- **F9:** `loadVersionOptions` uses DOM `option` elements.
- **F10:** Removed duplicate `same_drive` check in `validate_inputs`.
- **F11:** Verified backup required immediately before promote rename; message references cold snapshot vs SQL.
- **F13:** `xampp_toolbox::default_work_root()` (`%LOCALAPPDATA%\xampp-toolbox-work`); CLI `Option` + resolver; Tauri default settings aligned.
- **F12:** `compile_error!` on non-Windows for CLI and GUI binaries; README states Windows-only.
- **F14:** `pin_release` uses `safety_io::atomic_write`.
- **Health probes:** `HealthProbeSpec` in `health-probes.json` (`url`, optional `host_header`, optional `body_contains`); legacy `urls` array still loaded.
- **F17:** `jobs::require_robocopy_integrity` shared by promote, cold snapshot, backup file copy, assembly preview, and htdocs overlay; `verify_backup` rejects manifests with `files_failed > 0`.
- **F18:** `RollbackProduction` returns an error after a successful file swap if Apache/MySQL did not reach a confirmed running state (operator must start services manually).
- **F16:** `.github/workflows/ci.yml` runs `scripts/check.ps1` on `windows-latest`.
- **F19:** `pin_approve_allowed` / `release pin --without-feed-md5`; GUI second confirm when feed omits MD5.
- **F20:** `docs/OPERATOR.md` — robocopy failed files, htdocs reconcile env vars, weak baseline, health redirects, cold snapshot inventory.
- **F21–F29:** See `production_backup`, `local_sites/hosts` read/write, MariaDB/PHP switch hardening, `local_https::rollback_after_apply`, OPERATOR MariaDB/local-domains notes.

## Acceptance criteria

| Fix | Done when |
|-----|-----------|
| F1 | Junction / same directory id overlap rejected |
| F2 | Invalid paths → clear `Err`; write guards unchanged |
| F3 | Promote fails on nested missing files after resync |
| F4 | Cold snapshot + promote require SCM STOPPED + port free |
| F5 | Gates show Review/Blocker when endpoints unknown |
| F6 | Baseline dry-runs without read opt-in |
| F7 | No `MYSQL_PWD` on primary production client path |
| F8 | Operator-facing lock warning |
| F9 | No `innerHTML` for version list |
| F10 | Single `same_drive` check |
| F13 | Default work root without requiring `D:\` |
| F11 | Partial logical backup blocks promote by default |
| F12 | Windows-only policy documented; non-Windows build fails at compile time |
| F14 | `pin_release` uses atomic write |
| F15 | WordPress rollout mysql invocations use defaults-extra-file |
| F16 | Windows workflow runs workspace tests + clippy + UI build (when scheduled) |
| F17 | Backup/preview/overlay fail when robocopy logged failed files; verify surfaces same |
| F18 | Rollback step errors if services not confirmed running after file restore |
| F16 | CI workflow green on Windows for test + clippy + UI build |
| F19 | Approve-pin blocked without MD5 unless explicit opt-in |
| F20 | Operator doc covers reconcile limits and health/snapshot caveats |
| F21 | Hosts read fails closed; production snapshots under work-root; restore never deletes on read error |
| F23 | Tablespace repair holds install lock; blocks open component journals |
| F24 | Switch won't reuse partial or subset SQL backups |
| F25 | Switch confirms slow shutdown; VERSION() match is exact; cancel disabled after step 3 in library |
| F26 | PHP switch uses absolute paths and rename retry; pre-swap failures restart Apache when auto-rollback off |
| F27 | HTTPS site add rolls back cert/state when Apache/sites step fails |
| F28 | GUI reflects cancel PONR and delete-old vs SQL backup messaging |
