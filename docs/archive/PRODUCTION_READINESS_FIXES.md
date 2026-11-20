# Production readiness fixes

Branch: `fix/production-readiness-recovery`.

All eight findings from the independent source review are implemented:

1. Block Local HTTPS removal while local-domain virtual hosts reference its certificate; test the generated configuration dependency.
2. Route cutover persistence errors through recovery, and keep restart/rollback attempts independent of status-file writes; inject write failures in regression tests.
3. Persist wizard acceptance before finalization unlocks later changes; reject missing/mismatched sessions and block inconsistent legacy finalization records.
4. Convert rollback dump collations with a byte-preserving SQL lexer, leaving literals, quoted identifiers and ordinary comments intact; test multiline and non-UTF-8 content. MySQL/MariaDB executable schema comments are parsed as SQL.
5. Verify logical backup files before MariaDB reuses a recent backup; test missing, truncated and same-size changed dumps.
6. Verify the old PHP identity before recording rollback success; preserve interrupted-restore recovery and test a missing retained copy.
7. Keep failed service restarts recoverable and return their errors; test failure followed by retry.
8. Lock before loading component finalization journals, match the installation and verify its live version; test wrong-install and wrong-version finalization.

Implementation decisions:

- Local HTTPS removal refuses while generated local-domain virtual hosts reference the shared certificate. Removing those domains keeps their website folders.
- Recovery attempts continue when status persistence fails, and report both the original error and any recovery/persistence errors. A failed restart stays recoverable, including across another crash.
- Finalization saves wizard acceptance before deleting the old install or unlocking component changes. Inconsistent records from older releases block further changes until acceptance is repaired by finalizing again.
- New PHP journals record the old/new executable hashes. Legacy journals use PHP version checks; a consumed backup is accepted only when the original PHP is already verified in place.
- MariaDB backup reuse verifies actual files, and a fresh backup is returned directly rather than searching again for a latest manifest.

Validation completed on 2 November 2026:

| Check | Result |
| --- | --- |
| `cargo test --workspace --quiet` | 548 passed, 0 failed, 11 existing opt-in tests ignored |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed |
| `npm run build` | Passed |
| `npm run test:ui` | All smoke assertions passed |
| Packaging failure regression | Passed |
| `git diff --check` | Passed |

Eleven new regression tests cover all eight findings. The full Rust suite ran with normal Windows access, so the certificate-store and process-enumeration tests passed without exclusions. The UI runner's sandbox-blocked server cleanup was completed manually after its assertions passed.

VM end-to-end qualification remains a release prerequisite. Real-stack/vendor opt-in tests were not enabled during this change.
