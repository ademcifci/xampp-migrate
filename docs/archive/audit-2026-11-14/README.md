# Readiness-review reproductions

These probes demonstrate observed defects in commit `802e8b6`. Passing them means the defects reproduced; it does **not** mean the application is fixed. They create synthetic folders beneath the repository's `.local-work`, use the real operation mutex on a separate thread, and remove only their own newly created fixture directory. They do not start vendor programs, access a database, change Windows services or modify a real XAMPP install.

These are historical probes for 1.0.15. Their old-behavior assertions intentionally fail against the fixed 1.0.16 library. Use the normal regression suites to validate the fixes; do not treat this archived program as a current release gate.

Current regression commands, from the repository root:

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target'
cargo test --lib carry_forward::tests
cargo test --lib autopilot::failed_exports::tests
cargo test --lib cutover_wizard::steps::tests
cargo test --test autopilot_cutover_integration
npm.cmd run test:ui
```

Observed on 14 November 2026:

```text
PROBE 1: apply_choices wrote carry-decisions.json while another thread held the work-folder operation lock
PROBE 2: ReviewConfigDifferences refused new mail before refresh_config_differences and passed after the refresh, without rebuilding the preview
PROBE 3: review view shows zero items/zero unsettled while the upgrade gate requires decisions for 1 item(s)
```

The root application's full gate passed separately. See the [review report](../PRODUCTION-READINESS-AUDIT-2026-11-14.md) for findings, scope and qualification limits.

> Note (2026-11-20): the `Cargo.toml` and `Cargo.lock` that built `reproduce.rs` were removed from the tree so dependency scanners stop reading a lock file for crates that no longer ship. The defects were fixed long ago; the source is kept as a record. To run it again, make a package named `readiness-audit-2026-11-14` with `[workspace]` and a `[[bin]]` pointing at `reproduce.rs`, plus a path dependency on this repo.
