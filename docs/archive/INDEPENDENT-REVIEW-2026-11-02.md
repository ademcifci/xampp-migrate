# Independent code review — 2 November 2026

Reviewed **XAMPP Toolbox 0.11.0** in `xampp-migrate` on branch `fix/independent-review-seven-issues` at commit `2a99c12`. No subagents were used. No application source was changed for this review.

Related documents:

- [Current code review (pre-fix baseline)](CURRENT-CODE-REVIEW-2026-11-02.md)
- [Current review fix plan](CURRENT-REVIEW-FIX-PLAN.md)

## Verdict

**The codebase is in strong shape for code and automated gates.** The six gaps from the November current review are reflected in the tree (shared MariaDB slow shutdown for full cutover, rollback restart responsibility, fail-closed registry reads, rehearsal child ownership, rollback locking before journal load, phpMyAdmin storage guards, plus Vite/CI/audit follow-up per the fix plan).

**Do not treat this as full production sign-off yet:** VM/vendor qualification remains the real gate, and there are a few **consistency/UX gaps** around corrupt journals and session loading—not new “rewrite the safety model” problems.

## Validation performed (2 November 2026)

| Check | Result |
| --- | --- |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `cargo test --workspace` | Passed |
| `cargo test -p xampp-toolbox` | Hundreds of tests passed; 9–11 opt-in `#[ignore]` vendor/network tests still skipped (expected) |
| `npm run build` | Passed (TypeScript + Vite 6.4.5) |
| `npm audit --audit-level=moderate` | 0 vulnerabilities |
| `cargo audit --target-os windows --target-arch x86_64` | 0 vulnerability entries; 5 **informational** warnings on Linux-only Tauri stack crates (documented in the fix plan) |

Full `scripts/check.ps1 -IncludeUiSmoke` (Playwright) was **not** re-run in this review pass.

## Prior review items — spot-check

The November findings appear **implemented**, not only documented:

| Finding | Evidence in tree |
| --- | --- |
| Full-upgrade MariaDB shutdown | `require_shutdown_proof` / `SessionShutdownProof` gate snapshot/promotion in `cutover_wizard/steps.rs` |
| Wizard rollback restart | Separate `services_restarted` on restore journal + `rollback_restart_pending` gating steps |
| Cross-work-folder registry | `install_registry::open_state` treats non-`NotFound` read failures as conflicts; HTTPS/domains use checked loaders |
| MariaDB rollback race | `with_rollback_journal` takes `mariadb_update_locks` **before** `load_journal` (`mariadb_update/switch.rs`) |
| phpMyAdmin storage vs full upgrade | `ensure_no_full_upgrade_open_for` on schema/repair entry points |

Regression coverage is unusually thorough (`cutover_wizard/current_review_tests.rs`, `tests/safety_regressions.rs`, component switch tests, UI smoke for rollback-restart launch).

## New / remaining issues

### P2 — Process (release gate, not a code bug)

1. **VM qualification still outstanding** — Eleven ignored tests (real vendor roots, downloads, isolated ports) remain the right place to prove service behavior, mode-2 shutdown, AV/locked files, and finalization/rollback races. Code regressions are strong; **Windows + real XAMPP + services** is still untested as an automated gate in this workspace.

2. **CI not proven on GitHub Actions yet** — `.github/workflows/ci.yml` is wired for PRs/main and `-IncludeUiSmoke`, but the fix plan notes no hosted run from this workspace. First green Actions run should be an explicit milestone before release.

### P3 — Recovery UX / API consistency

Safety is mostly preserved; operators can be misled by messaging or status APIs.

3. **PHP/MariaDB journals use the weak `Option` loader; phpMyAdmin uses the strong `Result` pattern.**  
   MariaDB/PHP `load_journal` swallows read/parse failures as `None`. Switch **start** correctly blocks with “journal is unreadable” when the file exists; **rollback/finalize** often say “there’s no … to roll back/finalize” instead.  
   phpMyAdmin `load_journal` + `status()` surfaces `error` properly.

4. **PHP status API doesn’t expose unreadable journals.**  
   `PhpUpdateStatus` has an `error` field but `update_status` never sets it for a present-but-corrupt journal (unlike MariaDB `status()`). Backend blocks a new switch; the UI may look idle.

5. **Launch resume prompts are inconsistent.**  
   MariaDB launch treats `status.error && status.xampp_root` as resume-worthy (`ui/src/main.ts`). PHP launch only checks `journal.step`, so a corrupt PHP journal may **not** trigger “Resume PHP update?” even though starting another update will fail.

6. **MariaDB component screen doesn’t render `status.error`.**  
   The type includes `error`, and launch logic uses it, but `mariadb-update.ts` `refreshStatus` / `renderLifecycle` never show backend unreadable-journal text—users only see it if they hit an action or the launch path.

7. **`ensure_session` vs `checked_session` messaging gap.**  
   Gates like `open_full_upgrade` / `start_session` use `checked_session` and fail closed with “unreadable recovery state.”  
   `ensure_session` still uses permissive `load_session` and returns “no cutover wizard session; run Initialize first” when the primary session file is corrupt but evidence files still exist. Safety is mostly preserved (Initialize goes through `checked_session`), but **Advanced wizard/CLI paths can show the wrong diagnosis**.

### P4 — Low / maintenance

8. **Corrupt UI settings file** — `settings_store::load` treats bad JSON like “no file”; `load_or_create` writes fresh defaults. Safe, but can silently reset paths (production-write flags are correctly stripped on load).

9. **Unsigned binaries / AV** — Documented in [README.md](../../README.md); still a support risk for release builds without exclusion guidance.

10. **Monolithic UI** — Very large `ui/index.html` plus multi-module TypeScript; workable today (skip link, live regions, no `innerHTML`, CSP on Tauri shell), but harder to review over time.

11. **Transitive Rust audit noise** — Informational `glib` / `zvariant` / etc. on Windows audit; acceptable if CI documents “vulnerabilities fail, warnings inform” (dependencies job already does).

## What’s working well

- **Layered production gates:** in-memory-only cutover opt-ins, env vars, wizard session authorization, per-action typed XAMPP path, elevation checks.
- **Concurrency model:** install + work operation locks, work-root autopilot/wizard locks, wizard session lock + revision check in `run_step`.
- **Fail-closed cross-work-folder registry** and atomic JSON writes via `safety_io`.
- **Diagnostics:** IPC logging deliberately strips secrets; UI wraps `invoke` with redaction (`ui/src/diagnostics.ts`).
- **Test culture:** Clippy denied, broad integration tests, explicit safety regression suite—appropriate for the blast radius of this app.

## Recommended next steps

1. Push branch and get one green GitHub Actions run (`check.ps1 -IncludeUiSmoke` + audit job).
2. Run the VM qualification matrix (mode 2 / crashed shutdown, rollback-restart interruption, finalization vs rollback race, two work folders + unreadable state).
3. **Optional hardening:** align PHP/MariaDB with phpMyAdmin—`Result`-based journal load, populate `update_status.error`, show `status.error` in component UIs, use `checked_session` inside `ensure_session`, unify rollback error text when the journal file exists but won’t parse.
4. Keep AV/unsigned-binary warnings for any build shared outside the dev machine.

## Summary

Recent fix work landed; automated Rust/UI build quality is high, and this review did not find a new P1 safety hole in the areas the November review targeted. Remaining work is mostly **qualification on real XAMPP**, **proving CI in the cloud**, and **polishing recovery messaging** so corrupt journals do not look like “nothing to do” on PHP/MariaDB paths.
