# Production readiness review — 14 November 2026

**Verdict: production readiness is not confirmed.** The findings below describe the initial 1.0.15 review. R14-01 through R14-04 are remediated in 1.0.16 as described below; the previously required real-service/VM qualification remains open.

## Remediation in 1.0.16

- **R14-01:** carry choices now acquire the production and work/session locks before saving anything, reload and validate session identity/revision under the locks, and refuse pending recovery, component changes and active/completed live cutovers. The installation registry is checked before rebuilding. Tests cover work/install contention with unchanged session/decision evidence, and pending component/storage recovery.
- **R14-02:** `config-differences.json` remains the assembly baseline; display refresh writes a separate `config-differences-current.json`. Both the desktop results and automatic readiness check consume the fresh display comparison without rewriting preservation evidence. Repeated display refreshes cannot make a new message in an omitted folder pass the real review or automatic cutover checks.
- **R14-03:** fresh candidates absent from the saved plan are included in the view and set `needs_rebuild`. Production drift also sets that state. Automatic and Advanced screens offer an explicit rebuild, including when the saved candidate list was empty. Rebuilding produces the current plan before choices are applied.
- **R14-04:** failed-export handling now holds the installation lock as well as the work lock, checks pending component/storage/wizard recovery, and claims installation ownership before live repair. A fake repairer is never called on contention, pending recovery, or conflicting recovery in another registered work folder.

The original reproduction program is retained as historical evidence; its assertions describe the old defects and intentionally fail on fixed source. The corresponding passing regressions now live in the normal library, cutover integration and UI smoke suites. Qualification on the exact release MSI remains separate. Start a fresh preparation for VM acceptance; the fix cannot reconstruct review evidence overwritten by an older app.

**Remediation validation:** the complete `scripts/check.ps1 -IncludeUiSmoke` gate passed on 1.0.16: 874 core tests, 32 desktop tests, 13 cutover integration tests and the remaining workspace suites; Clippy with warnings denied; frontend build; dependency audits; packaging regression; all UI smoke checks, including the new automatic/Advanced rebuild scenarios. Six previously allowed Rust advisory warnings remain. Log: `.local-work/fix-1.0.16-check.log`.

**Release built:** clean source commit `41b87dac1b97b3d13023b136b9437ded6e396e9a`, using the required script without skips. The full gate passed again during that build. The updated [release manifest](../../release-hashes.json) records 1.0.16 and all three artifacts. Independent SHA-256/size checks passed; the published desktop exe, CLI exe and MSI each match the corresponding `target/release` artifact. The CLI reports `xampp-toolbox 1.0.16`. No installation or VM acceptance was performed. Build log: `.local-work/release-1.0.16-build.log`.

Reviewed source: **XAMPP Toolbox 1.0.15**, commit **802e8b6**. The worktree was clean at the start. This review adds documentation and an isolated reproduction program only; application code and release artifacts were not changed. No release was built, and no real XAMPP services, databases, hosts file or trusted root certificates were changed. The normal suite uses its private test certificate store.

## Scope and confidence

This is a current readiness and change-focused review, not a claim to have repeated every line of the previous six-area audit. It uses the 11–12 November audits and remediation commit `778e93c` as a baseline, examines the subsequent changes and their integration with existing safety boundaries, reruns the full local gate, and checks the available VM/release evidence.

The substantive changes since that remediation span carry-forward settings/files, automatic failed-export repair/exclusion, retry after recovery, quick htdocs checks and progress, dashboard replacement, full-database selection enforcement, stock-config isolation fixes, MySQL output parsing, and MSI-only packaging. Relevant paths reviewed include `carry_forward.rs`, `config_diff.rs`, wizard assembly/promotion/pre-stop checks, automatic preparation/cutover/failed exports, their Tauri entry points, frontend decisions, settings, and release scripts. Existing component, backup, HTTPS/domain and recovery suites were exercised by the gate; a fresh independent deep audit of every unchanged component was not performed.

Severity follows the prior local-administrator use case: the operator is trusted; wrong-target changes, unsafe overlap, preservation and truthful readiness remain relevant. A retained rollback copy bounds loss but does not make an outage acceptable. Code signing and manual-only CI remain existing owner decisions, not new blockers.

## Findings

| ID | Severity | Finding | Evidence |
| --- | --- | --- | --- |
| R14-01 | High | Carry-forward rebuilding bypasses the shared operation locks and wizard guards | Reproduced lock bypass; outage consequence source-traced |
| R14-02 | Medium | Display refresh overwrites the baseline that detects unreviewed content drift | Reproduced through the real review step |
| R14-03 | Medium | Review view omits new candidates that the upgrade gate requires | Reproduced view/gate disagreement |
| R14-04 | Medium | Automatic live database repair does not acquire the installation lock | Source-traced; concurrent live repair not executed |
| R14-05 | Medium, release gate | Current release lacks completed qualification against real services/VM | Existing open gate; repository evidence checked |

### R14-01 — Carry-forward rebuilds do not participate in shared locking

**Code:** `src/carry_forward.rs:1399` (`apply_choices`), `src-tauri/src/autopilot_commands.rs:392` and `:489`; compare `src/cutover_wizard/steps.rs:331` (`run_step_with_options`).

`apply_choices` loads a session, saves decisions and calls `run_step_locked(AssemblyPreview)` directly. It never acquires the production or work-folder operation lock or the wizard session lock, and bypasses the normal wrapper's work-root, component-update and revision checks. The automatic GUI command checks the run before dispatch, but the Advanced command calls the same unguarded library function. `run_job` reserves a slot in that app process; it cannot serialize a second app or CLI process.

**Reproduction:** a separate thread owns the real work-folder OS mutex. A normal `operation_lock` attempt refuses. `apply_choices` nevertheless writes `carry-decisions.json`, then reaches the fixture's missing preflight gate. This confirms entry into mutation despite contention; the probe intentionally stops short of rebuilding a real stack.

With a legitimately prepared session, the same path proceeds to mirror/rebuild the shared preview and save session history. A second window can begin that work while a wizard or automatic process is checking or consuming the preview. The `promote_live_completed` test uses a session loaded before the rebuild and cannot protect a rebuild already in progress. The second process can replace files being checked/copied or overwrite newer session history. Recovery copies remain, but an inconsistent promoted tree and outage are plausible. No live production corruption was attempted in this review.

**Required fix:** acquire the same production/work/session exclusion as the regular wizard path before saving decisions; reload and validate the session under those locks; enforce pending-recovery/component guards and phase restrictions there. Use the guarded step wrapper or a shared internal implementation with explicit lock ownership. Test contention from another process/thread, including a rebuild attempted during preparation, promotion and recovery. Contention must leave decisions, preview and session unchanged.

### R14-02 — Reading the differences report rebases the preservation guard

**Code:** `src/cutover_wizard/steps.rs:706` (`refresh_config_differences`), `:781` (`ensure_no_unreviewed_content`), `src/config_diff.rs:269` (`content_added_since`), `src-tauri/src/autopilot_commands.rs:722`, `ui/src/autopilot.ts:1135`.

Assembly preview saves `config-differences.json`, including recursive fingerprints of folders that will be left in the rollback copy. The pre-stop check uses that saved report to detect content arriving after preparation. The supposedly display-oriented report refresh recomputes and overwrites the same file. Showing the report can therefore accept a new folder fingerprint without rebuilding the preview or explicitly renewing the decision.

**Reproduction:** prepare a synthetic report with `MercuryMail/MAIL/` summarized as one omitted folder; add a message. The real `ReviewConfigDifferences` step refuses with “production gained files.” Call `refresh_config_differences`, then run that same step again: it passes without rebuilding the preview. The saved folder fingerprint has changed. This reverses the protection introduced for PR-06.

The automatic upgrade checks drift before doing its own refresh, which is good, but the frontend's earlier report display can already have rewritten the baseline. A previous “leave this folder” decision is keyed by its path and still settles the folder after its contents change. The added content remains recoverable in the rollback tree; it is not proved to be destroyed, but its omission can bypass the promised new-content review.

**Required fix:** retain an immutable assembly/review baseline separately from display output. A read must not refresh that baseline. Bind omission decisions to the relevant content fingerprint or explicitly renew review when it changes. Regression: create new mail, open/reopen the results page, then attempt cutover; it must still refuse until the changed content has been addressed.

### R14-03 — The view and readiness gate use different candidate sets

**Code:** `src/carry_forward.rs:1310` (`view`), `:1357` (`unsettled`), `:1399` (`apply_choices`).

`view` renders only candidates from the saved plan, using a fresh plan merely to determine whether each saved candidate remains. `unsettled` instead evaluates every candidate in the fresh plan. A production addition after assembly can therefore require a decision in the gate while being absent from the screen. `apply_choices` also discards IDs absent from the saved plan.

**Reproduction:** a saved empty plan plus a newly present omitted folder yields zero displayed items and zero unsettled items from `view`, while `unsettled` returns one required decision. The empty saved plan models an originally matching install; this is not dependent on malformed JSON.

The upgrade refuses safely. The usability/correctness problem is that the review can claim nothing is dropped while it cannot offer the requested decision. Other drift checks may refuse earlier; that does not make the view truthful or provide the missing review control.

**Required fix:** detect candidate additions/removals and return an explicit rebuild/review-required state, or merge fresh candidates into a consistently versioned plan. Do not report zero pending decisions when the readiness gate disagrees. Cover production changes while the results page is open and after an app restart.

### R14-04 — Automatic corruption repair omits installation exclusion

**Code:** `src/autopilot/failed_exports.rs:132` (`resolve_failed_exports_with`), `src/cutover_wizard/repair.rs:348` (`repair_database`); compare `src/autopilot/prepare.rs:282` and `src/autopilot/cutover.rs:146`.

The new resolver acquires the automatic run's work-folder lock and checks state, candidates and authorization. Those checks are sound for the cases examined. However, it does not acquire `operation_lock(run.inputs.production_root)`, check pending component/storage recovery, or claim/check installation ownership before invoking the production repairer. `repair_database` verifies endpoint identity but does not add those operation guards.

Consequently an authorized repair from a failed preparation can overlap an operation using a different work folder for that installation, even though ordinary prepare/cutover/component operations acquire the installation lock. Identity verification establishes which server answers; it does not establish that another migration is not stopping, copying or changing it. This is a concurrency gap, not a demonstrated wrong-server repair or a claim that InnoDB is automatically corrupted by concurrent clients.

**Required fix:** acquire the production lock before repair, validate pending recovery and installation ownership under it, and retain the guards through repair and recording the result. Test with a fake repairer that is never called while another thread/process owns the installation, and with pending component/storage recovery. Concurrent live repair was not run against any real database in this review.

### R14-05 — Real-service release qualification remains open

This carries forward **PR-07 / A6-01**. The normal gate leaves the opt-in `real_stack` test ignored. It does not prove SCM transitions, actual engine upgrades, DLL loading, MSI installation, power-loss recovery or restoration including accounts/grants on the candidate being shipped.

Available VM evidence does not close this:

- The supplied `vm-logs/rehearsal-report.json` says `NO_GO` because a database export failed verification.
- The latest supplied session identifies **1.0.12 / 49b6799**, and records preparation/resume refusals for a selected-database backup. The 1.0.15 change addresses that input mismatch, but there is no successful 1.0.15 VM run here.
- Pickup notes explicitly leave end-to-end promotion with the new dashboard and the quick htdocs option unverified, and the wider qualification matrix pending.

These are missing acceptance results, not evidence that every untested operation fails. Do not close this gate on the strength of the unit/UI suite.

## Validation performed

`scripts/check.ps1 -IncludeUiSmoke`, with `CARGO_TARGET_DIR` set to this repository's `target`, completed successfully on 14 November 2026:

| Check | Result |
| --- | --- |
| Core library | 867 passed, 0 failed, 13 ignored |
| Desktop library | 32 passed, 0 failed |
| Other workspace/CLI/integration tests | Passed; optional real-vendor tests remained ignored |
| Workspace Clippy, all targets, warnings denied | Passed |
| TypeScript/Vite production build | Passed |
| npm audit, moderate threshold, including development tools | 0 vulnerabilities reported |
| cargo audit, Windows x86_64 | Passed; 6 allowed advisory warnings remained visible |
| Packaging failure regression | Passed |
| Playwright UI smoke | All checks passed |
| Isolated review probes | All 3 observed-defect assertions reproduced |

The initial sandboxed run had 863 core passes and four failures involving process inspection, CIM/services or access to the private test certificate store. An approved unrestricted rerun passed all four and the entire gate. They are not counted as app defects. The packaging fixture deliberately exercises an `AllowDirty` warning; that warning does not describe a release built during this review.

The Rust audit warnings concern `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib` and `rustix`. A successful audit exit is not a claim of zero warnings. Their existing platform disposition was not independently re-audited here.

Local full output: `.local-work/readiness-2026-11-14-check-unrestricted.log`. Reproductions and their run instructions are in [audit-2026-11-14](audit-2026-11-14/README.md). These probes use synthetic folders, no vendor programs or network endpoints.

## Release provenance and acceptance

`release-hashes.json` records **1.0.14 / 472bf0902bf84c0112aeee2bb29e36034c1bae53**. All three local artifacts exist and match those SHA-256 values. This establishes consistency with that manifest, not production qualification. The latest 1.0.15 source changes are not in those artifacts.

To confirm readiness:

1. Fix R14-01 through R14-04 and add focused contention, review-baseline and view/gate regressions. Rerun the normal gate.
2. Commit the candidate and build it only with `scripts/build-gui-release.ps1`, without `SkipTests` or `AllowDirty`. Verify the manifest and artifact hashes; do not qualify the old 1.0.14 MSI as if it contained 1.0.15 fixes.
3. On a disposable Windows VM, qualify the exact MSI/hashes: full upgrade through the GUI, carry/leave choices and post-preview drift, failed-export repair/exclusion, recovery and retry after interruption, dashboard replacement and keep-old behavior, default and quick htdocs checks, and a new-write rollback/finalize scenario.
4. Complete the existing supported-mode matrix: PHP/MariaDB/phpMyAdmin updates; HTTPS/domain changes; backup restoration including users/grants; interruption boundaries; custom supported paths; low space; locked files; bad credentials; and competing local servers. Record actual outcomes and retained/recovered data. Enforce refusal or remove unqualified mutation paths if narrowing release scope.

Until the defects and qualification evidence are closed, the justified status is **local checks passing, production sign-off pending**.
