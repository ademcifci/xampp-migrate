# Fix execution — 17 October 2026

The application changes below implement the corrected review findings. Existing working changes were preserved. The top-level operational PowerShell toolkit was not rewritten, and the old audit documents were not used as implementation authority.

| Finding | Implemented behavior | Main validation |
| --- | --- | --- |
| 1 — Cross-drive rollback | Displace on production's volume; retain data; checkpoint and verify the restored directory's identity | Real C: work / D: production filesystem fixture, interrupted-rename and repeat-restore tests |
| 2 — Stale cold snapshot | Require completed current-session snapshot plus matching stop/source and verified inventory | Missing completion, different session, and maintenance-window checks |
| 3 — Initial path validation | Resolve existing ancestors and nonexistent suffixes; reject role overlap before settings/output writes | Nonexistent `..` path, sibling prefix, GUI settings/library boundaries |
| 4 — Wrong service selection | Exact normalized executable ownership; missing/ambiguous registrations fail closed | Renamed services, unrelated stock name, shared prefix, case-insensitive matching |
| 5 — Missing test schemas | Version-2 self-contained database dumps create their schemas with source collation | Real fresh-MariaDB import and latin1 collation assertion |
| 6 — Missing application files | Copy selected sites from this run's backup to a non-serving area, isolate, then publish | Real copied fixture, repeat rehearsal, Apache/PHP database read |
| 7 — Backup password propagation | Use the supplied credential for both discovery and exports; discovery failure is explicit | Real password-protected fixture, automatic database discovery |
| 8 — Production/test credential mix | Generate a separate isolated admin credential protected by Windows DPAPI | Deliberately different credentials; wrong production password cannot redirect isolated administration |
| 9 — Resume validity | Validate datadir/config/import generation, restart owned DB, rebuild dependencies and clear prior test acknowledgement | Actual `RealExecutor` resume after removing only the test datadir |
| 10 — File integrity | Hash/length/path inventory; reject changed/missing/extra files and unsafe paths | Same-size corruption, truncation, traversal, real backup round trip |
| 11 — Concurrent operations | OS-held resource locks, nested guard lifetime ownership, conflicting-job rejection | Independent thread/process exclusion and out-of-order guard drop |
| 12 — Crash-unsafe session | Atomic versioned writes, valid previous copy, recovery journals, filesystem identity on restore | Missing/damaged session fallback, interrupted restoration, idempotent retry |
| 13 — Unowned process shutdown | Track PID/start time/executable/config and check the owned listener before protocol shutdown | Real source instance remains alive after test shutdown; stale legacy tracking cannot authorize control |
| 14 — Wrong database endpoint | Explicit no-defaults TCP host/port and section-aware server settings | Conflicting client/server port configuration and real nondefault source port |
| 15 — Stale packaged executable | Propagate cargo failure before publishing; always restore location | Failing stub build with a preexisting fake executable |
| 16 — Browser assertion | Verify the intended ten cutover task titles and order | Browser smoke suite |
| Additional — Import memory/cancel | Stream bytes while concurrently draining bounded diagnostics; kill/wait on cancellation; invalidate incomplete import | 4 MiB input plus over-pipe-capacity stderr test, existing cancellation coverage, real import |

## Compatibility choices

- Existing backups/snapshots are retained. Old manifests are readable, but missing integrity/schema evidence is reported rather than fabricated; automatic migration needs a fresh qualifying backup/snapshot.
- New dumps use `--databases` instead of adding separate schema metadata fields to every export record. The real integration check verifies that the resulting database collation is preserved.
- The operator-entered production administrator password remains in memory/environment only. Source configuration backups still preserve their existing application credentials. The generated disposable-server credential uses account-bound encrypted storage outside JSON progress files.
- Legacy unfinished-session recovery can use the old valid session plus marker; new journals contain a full recovery session. Fallback selection prefers the newest matching session rather than a stale journal from a previous completed run.
- Unsupported/ambiguous service ownership and unsafe copy-source reparse points require manual handling; the application does not guess.

## Qualification limits

The real-stack tests use synthetic fixture data and copied binaries. No live production database or Windows service was stopped, imported into, promoted, or rolled back. The two-volume test covers the actual filesystem restoration helper rather than a full SCM/service cutover. Recovery tests simulate specific interruption boundaries, not every possible power-loss/storage failure. Alternate Windows accounts/elevation combinations and arbitrary WordPress/plugin configurations have not been fully qualified.

Operator-facing behavior and commands are documented in `xampp-migrate/docs/MIGRATION-SAFETY.md`. The historical review harness now checks the corrected behavior; the current application regression suite is the maintained verification source.

## Final validation

Completed on 17 October 2026:

- `cargo test --workspace --offline`: 233 passed; the opt-in real-stack test is excluded from this default command.
- The real-stack test was explicitly run using copied binaries from `D:\xampp`: 1 additional test passed, including fresh import, collation, isolated credentials, PHP/Apache database access, restart, and actual resume after disposable datadir removal.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed after the final endpoint validation change.
- `powershell.exe -NoProfile -File scripts/check.ps1 -IncludeUiSmoke -RealStackVendorRoot D:\xampp`: passed, covering Rust checks, frontend production build, browser smoke, packaging failure regression, and the real-stack fixture. The subsequent Rust/Clippy runs include the final additional endpoint regression.
- The standalone original-reproduction harness passed all four acceptance assertions (initial unsafe path, created alias, missing database outputs, and truncated backup).
- `git diff --check`: passed.

No release was published and no live-service cutover was performed. The code changes are left in the existing working tree for review.
