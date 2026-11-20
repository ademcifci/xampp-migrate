# Independent source review — 17 October 2026

**Historical review:** implementation has since changed. See `FIX-RESULTS.md` for fixes, current validation, and remaining qualification limits. The companion harness now asserts corrected behavior rather than reproducing the original defects. Source line references below describe the reviewed version.

The highest-priority findings concern rollback, cold-snapshot provenance, path containment, service ownership, and incomplete preparation of the test stack. Passing unit tests do not cover these failure modes sufficiently to establish that a live upgrade is safe.

This review used application source and tests directly. No existing audit reports, audit documentation, or generated audit findings were used as evidence.

Scope: the `xampp-migrate` Rust core and CLI, automatic preparation and cutover, cutover wizard, backup/verification, staging/isolation, WordPress rehearsal, Tauri command/settings/elevation code, frontend flows, release tooling, and existing tests. The separate top-level `scripts/latest` operational toolkit was not reviewed line by line. This is not a dependency vulnerability assessment or a live production migration test.

Priority: P1 = fix before relying on the affected migration/recovery workflow; P2 = significant correctness/reliability issue; P3 = smaller test/tooling issue. Except where explicitly described as reproduced, findings come from tracing the source; destructive scenarios were not executed.

## 1. P1 — Rollback fails when the work folder is on a different drive

**Evidence:** `xampp-migrate/src/cutover_wizard/steps.rs:1074–1082`; `src/autopilot/prepare.rs:174–180`; `src/autopilot/preflight.rs:110–120`.

The preflight explicitly permits a work folder on another drive. Only production and the rollback folder must share a drive. However, rollback first renames the promoted production tree into `work_root/cutover-wizard/displaced-promoted-*`. A directory rename cannot move a tree across Windows volumes.

**Trigger:** production and rollback are on D:, work is on E:, promotion has populated production, and validation/start/health then fails. Automatic or manual rollback stops the services and fails at that cross-volume rename before restoring the old tree. The old installation remains available, but the advertised recovery path cannot restore it.

**Fix:** displace the promoted tree to a unique sibling on the production volume. Validate both rollback renames before entering downtime. Add a recovery integration test using different volumes, or an injected filesystem that rejects cross-volume renames.

## 2. P1 — Promote can use an old cold snapshot that never completed in the current session

**Evidence:** `src/cutover_wizard/steps.rs:575–588, 618–625, 642–649, 854–865`; `src/main.rs:710–727`.

Promote rejects a latest failed snapshot attempt, but it does not require a completed `ColdDbSnapshot` record. Its data check accepts any nonempty `mysql-data-recovery` directory. `snapshot_is_stale()` returns false when there is no snapshot completion timestamp.

**Trigger:** reuse a work folder containing an earlier snapshot, start a new wizard session, complete assembly/review/production-stop, and invoke `--step promote_tree` without taking a new snapshot. The CLI supports this step override. The old snapshot passes these checks and can replace the current database contents. A leftover nonempty partial directory has the same provenance problem.

**Fix:** require a live, successful snapshot in the current session after the latest production stop. Write a completion manifest identifying the production root and session only after the copy succeeds, and validate it before any rename.

## 3. P2 — Initial path validation accepts nonexistent paths containing `..`

**Evidence:** `src/cutover_wizard/safety.rs:146–167`; `src/autopilot/prepare.rs:151–185`. **Reproduced by the included harness.**

When canonicalization fails, containment uses lowercase string prefixes without resolving parent segments or fully normalizing separators. A work path such as `<fixture>/missing-parent/../production/work` passes `validate_inputs()` even though its normalized location is inside production. The harness uses an existing fake production directory and a nonexistent work directory.

**Re-check qualification:** after creating the destination, a second `validate_inputs()` call correctly rejects it, because canonicalization then succeeds. The automatic GUI persists settings before starting preparation, and preflight's source-level `run_audit_with_password()` also creates the work folders. Those operations can make the later preparation validation catch this path. The original helper reproduction therefore does **not** establish that the complete ordinary automatic flow reaches backup or promotion with overlapping paths. The priority has been reduced from P1 to P2.

The demonstrated problem is initial validation accepting an unsafe destination and allowing output-directory/settings creation before a later rejection. Direct library/CLI entry points also need their own consistent containment checks, but the destructive automatic-workflow consequences were not reproduced. `src-tauri/src/autopilot_commands.rs:310–320` persists settings through `remember_inputs()` before backend preparation validation; settings persistence creates the work directory.

**Fix:** resolve absolute normalized paths, resolving existing ancestors/junctions even for destinations that do not exist yet. Validate before writing settings or creating output directories. Enforce the same guard at public backup/stage/session boundaries, rather than only in the automatic workflow.

## 4. P1 — Service selection can stop an installation other than the selected production tree

**Evidence:** `src/services.rs:100–130`; callers in `src/cutover_wizard/steps.rs:115–131, 482–488`.

Service ownership is checked using `image_path.contains(production_root)`. Selecting `D:\xampp` can therefore match a service running from `D:\xampp-old` or `D:\xampp2`. The first component match wins. If no match is found, the code returns stock service names without establishing that those names belong to this installation.

**Impact:** an elevated cutover can stop or restart an unrelated Apache/MySQL service. Discovery errors also collapse into the same fallback.

**Fix:** parse the service executable path, normalize it, and require an exact expected executable or path-segment-contained location. Treat missing/ambiguous ownership as a blocking condition before sending service-control commands.

## 5. P1 — Import into a fresh test database does not create the destination schemas

**Evidence:** `src/jobs.rs:362–376`; `src/test_db.rs:22–75, 202–244`; `src/autopilot/prepare.rs:60–65`.

The backup runs `mysqldump ... <database>` without `--databases`. The isolated server is initialized from the vendor system-table template. The importer immediately selects `rec.name` as its connection database, with no preceding `CREATE DATABASE`. A normal single-database dump does not provide the missing schema setup, and selecting the database fails before the SQL stream can run.

**Trigger:** prepare a fresh test server and import an ordinary application database that is absent from the vendor template. Preparation stops at Import test database with an unknown-database error.

**Fix:** explicitly create each safely quoted schema with appropriate charset/collation before importing, or produce self-contained database dumps and import them without selecting a nonexistent schema. Test the real dump/import combination against a fresh, disposable MariaDB instance.

## 6. P1 — Preparation never copies application sites onto the test stack

**Evidence:** `src/autopilot/executor.rs:156–205, 228–244, 319–321`; `src/wordpress_rollout.rs:275–277, 519–527`; `src/cutover_wizard/assembly.rs:49–69`.

Stage extracts the vendor archive. Compare/config/isolate tasks handle reports and configuration, but no task copies the backed-up application `htdocs` into the staged tree before WordPress rehearsal or manual testing. WordPress rehearsal then reads `staged/.../htdocs/<site>/wp-config.php`, which a clean vendor archive does not contain.

The existing htdocs overlay happens later, into the separate promotion preview, not into the test tree. Apache's smoke test only requests a generated text file, so it cannot detect missing application sites.

**Impact:** selected WordPress sites fail rehearsal on a clean run; with none selected, the manual test stack can serve vendor content rather than the applications that will be upgraded.

**Fix:** add an explicit test-content assembly task before rehearsal, with isolated database settings and side-effect guards applied before starting the sites. Verify that a fixture application from the backup is actually served by the test stack.

## 7. P2 — The supplied backup password is not used for automatic database discovery

**Evidence:** `src/backup.rs:25–27, 103–110`; `src/discover.rs:45–47`; `ui/src/autopilot.ts:559–563`.

`run_backup()` receives `db_password` but calls `discover()`, which uses only the environment variable. The explicit password is applied later to exports. When the default empty database list means “all detected databases,” a password entered in the GUI can successfully pass preflight but fail discovery during backup.

The automatic UI deliberately leaves `databases` empty and records exclusions, so this is the normal selection path, not just a library edge case. It can produce a backup with zero SQL exports and fail at verification; the Advanced backup command counts failed export records and can return success when discovery failed and no records were created.

**Fix:** resolve credentials once and pass them to `discover_with_password()`. Fail a requested automatic database enumeration explicitly when discovery fails, rather than equating zero export records with zero failed exports.

## 8. P2 — Production credentials are reused against the unrelated fresh test-server accounts

**Evidence:** `src/autopilot/executor.rs:66–69, 214–215, 240`; `src/test_db.rs:64–75, 224–234`; `src/wordpress_rollout.rs:317–324`.

The isolated server's accounts come from the vendor template; production's `mysql` schema/accounts are not restored during logical rehearsal. Nevertheless, the production root password is sent to test-server imports and WordPress administration queries. There is no task configuring the fresh test root account to use that password.

**Impact:** a password-protected production install can pass its connection check and export successfully, then fail against the fresh test instance due to authentication. Fixing schema creation alone does not solve this.

**Fix:** use separate production and isolated-server credentials. Initialize the isolated account deliberately and use its credentials consistently, including shutdown. Keep both secrets out of persistent run files.

## 9. P2 — Resume treats missing test database state as still valid

**Evidence:** `src/autopilot/executor.rs:328–338`; `src/autopilot/prepare.rs:263–268`. **Reproduced by the included harness.**

`still_valid()` falls through to `true` for `InitTestDb`, `StartTestDb`, and `ImportTestDb`. The first harness check demonstrates this at helper level. A strengthened reproduction preserves the earlier backup and staged-directory prerequisites, records initialization/start as completed, and invokes the actual `resume_prepare_with(..., &RealExecutor)`. It skips init/start and fails import with `run test db-init before starting MariaDB`. The persisted task records confirm that init/start remain Done while import becomes Failed. This does not depend on replacing the real executor with a fake.

**Trigger:** close/reboot after starting the test database, then resume an import or WordPress task. Completed start/init tasks are skipped even if the server is gone. Deleting the isolated data directory has the same problem. `start_test_site_with()` restarts Apache only, so reopening a manual test session does not restore MariaDB either.

**Fix:** validate persistent outputs and live processes separately. Restart the owned test database on resume when needed, and invalidate import/rehearsal results when their database has disappeared or been reinitialized.

## 10. P2 — File backup verification accepts truncated or corrupted application files

**Evidence:** `src/verify.rs:140–175`; `src/manifest.rs:44–52`. **Reproduced by the included harness.**

The verifier compares file/directory counts, without checking the saved files' sizes or hashes. The harness creates a valid backup fixture, truncates its PHP file to zero bytes, and still gets `file_copy_ok = true` with no verification errors. Same-count substitutions also go undetected.

Comparing only the robocopy “copied” column also omits the expected total inventory when a destination already contained skipped files.

**Fix:** save a relative-path inventory with lengths and hashes while creating the backup, then check every recorded file. Propagate walk/read errors. Until that exists, describe this result as a copy-count check rather than integrity verification.

## 11. P2 — Locking has races and does not provide one mutual-exclusion boundary

**Evidence:** `src/cutover_wizard/lock.rs:57–70, 114–120`; `src/work_root_guard.rs:27–55`; `src/autopilot/prepare.rs:194–197`; `src/cutover_wizard/steps.rs:168–179`; `src-tauri/src/commands.rs:50–67`.

There are several related gaps:

- A contender can see the newly created lock file before its owner writes the PID. Empty/unparseable content is immediately considered stale and deleted, permitting two holders.
- Wizard and automatic runs check for the other lock before acquiring separate lock files. Concurrent starts can both pass the checks and acquire their respective locks.
- Independent operations only check other holders; they do not acquire a common mutation lock. Locks owned by the same process are ignored, and `run_job()` replaces its current-job flag rather than rejecting an existing job.
- All locks are scoped to the work folder, so different work folders do not exclude simultaneous operations on the same production installation.

**Impact:** shared staging, snapshot, session, and production operations can interleave despite the guards. GUI disabling reduces some ordinary interactions but is not a backend guarantee.

**Fix:** use an OS-held lock with one documented resource scope for mutually exclusive operations, including production identity. Make acquisition atomic and gate concurrent GUI jobs. Test concurrent processes and threads, not only sequential acquisition.

## 12. P2 — Wizard session writes are not crash-safe, undermining recovery

**Evidence:** `src/cutover_wizard/session.rs:153–168`; `src/cutover_wizard/steps.rs:677–683`; `src-tauri/src/autopilot_commands.rs:238–240`.

`save_session()` truncates and overwrites the live session JSON. A crash or write failure can leave it unreadable. This is particularly consequential immediately after the production-to-rollback rename, when the session is saved again. Loading then returns `None`, and the GUI recovery authorization path requires that session through `ensure_session()`.

The separate promote marker signals trouble but does not contain the session's production/rollback paths or reconstruct the session. The automatic run file already uses write-then-rename, showing an available pattern that the wizard session lacks.

**Fix:** atomically replace the session file, retain a last-known-good session, and make the recovery journal sufficient to recover the swap's paths and phase independently of the main session JSON.

## 13. P2 — Test-database shutdown can target a different server on port 3307

**Evidence:** `src/test_db.rs:120–166, 170–181`.

Presence of a PID file is enough to attempt `mysqladmin ... --port=3307 shutdown`. That happens before checking whether the recorded process is still the owned server. A stale PID file plus another passwordless server on 3307 can therefore shut down that other server. The force-kill fallback checks only the executable name, not executable path, start time, or datadir, so PID reuse by another `mysqld.exe` also passes.

**Fix:** prove instance ownership before both protocol shutdown and force-kill. Track process start time and executable/config identity, verify that the owned process holds the endpoint, and preserve tracking information if shutdown cannot be confirmed.

## 14. P2 — Database discovery and exports do not select the configured production endpoint

**Evidence:** `src/discover.rs:294–308`; `src/jobs.rs:362–372`; compare `src/production_endpoints.rs:64–80`.

These clients explicitly use `127.0.0.1` but do not set the configured server port, defaults file, or protocol. Effective connection settings depend on client defaults/environment rather than the production endpoint the application uses for readiness and quiescence checks.

**Trigger:** the chosen install serves MariaDB on a nondefault port, while a different instance is available on the client's default port. The app can inspect one endpoint for readiness and export data from another, or fail against the wrong endpoint.

**Fix:** derive a single explicit connection configuration from the selected production install and pass host/port/protocol/defaults consistently to discovery and dump clients. Add a two-instance test proving the selected server is the source.

## 15. P2 — Release packaging can publish a stale executable after a failed build

**Evidence:** `installer/build-release.ps1:12–18`.

The script invokes `cargo build --release` but never checks `$LASTEXITCODE`. In Windows PowerShell, `$ErrorActionPreference = 'Stop'` alone does not make a failed native executable throw. If an older release executable is already present, `Test-Path` succeeds, the old executable is copied to the output directory, and the script prints “Built.”

**Fix:** check the cargo exit code immediately and abort before copying. Restore location with `try/finally`. Test a failed build with a preexisting release binary.

## 16. P3 — The browser smoke suite currently fails on a stale step-count assertion

**Evidence:** `ui-tests/smoke.mjs:465–475, 885`; `ui/src/autopilot.ts:897–903`; `src/autopilot/cutover.rs:52–65`. **Observed in the test run.**

The mock and backend list ten cutover tasks. The frontend renders the supplied list, but the assertion expects nine list items. This is a test expectation defect, not evidence that the frontend omitted steps.

**Fix:** assert the intended task IDs/titles and ordering, or derive the expected count from the fixture. Preserve a separate check that the mock contract agrees with the backend.

## Additional operational concern

`src/test_db.rs:237–244` reads each SQL dump completely into a UTF-8 string and writes it to a child before waiting for completion. Large dumps can consume excessive RAM. The operation has no job cancellation checks or cancellable wait, and writing stdin before draining stderr can block when an erroring client fills its stderr pipe. Stream the dump from a file, drain errors concurrently, and use the existing cancellable-process pattern. This path was inspected but not stress-tested in this review.

## Validation performed

- `cargo test -p xampp-migrate --offline`: **205 passed** across core, CLI, and integration tests.
- `cargo test -p xampp-migrate-gui --offline`: **10 passed**.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: **passed**.
- `npm.cmd run build`: **passed** (TypeScript and Vite).
- `npm.cmd run test:ui`: **failed with one assertion**, described in finding 16.
- Independent fixture harness: **three issues reproduced**, described in findings 3, 9, and 10. It creates and removes only its own temporary fixture directory.

Run the reproduction harness from the repository root:

```powershell
cargo run --offline --manifest-path review-2026-10-17/Cargo.toml --target-dir xampp-migrate/target
```

Its assertions encode the observed defects, so a successful run means those defects were reproduced. It does not claim that the application behavior is correct. The harness reuses the application's locked dependencies and does not require a live database, service-control operations, or downloads.

No application implementation was changed. This review added only this report and the independent harness/package lock; normal builds/tests also regenerated ignored build output. No live production stop, promote, database import, or rollback was attempted.

## Confidence re-check after the review was challenged

The original summary presented too uniform a level of certainty. These distinctions matter:

- Findings 9 and 10 now have reproductions through the actual resume/verification entry points using synthetic fixtures.
- Finding 3 has a reproduced initial-validation defect, but later validation catches the created path in the ordinary automatic flow; its original P1 impact claim has been narrowed and downgraded above.
- Finding 16 was observed directly in the browser suite and is a test expectation issue.
- The remaining findings are source-traced conclusions with the stated preconditions, not reproduced live production failures. Their priorities describe the consequence if those preconditions occur, not evidence that every installation encounters them.

For example, the cross-drive rollback issue does not affect installations whose work folder shares production's volume. The old-snapshot issue requires a reused work folder plus a manual CLI step override; the normal automatic sequence takes a fresh snapshot. Service-selection concerns require ambiguous ownership or a fallback to stock names.

The preparation integration tests explicitly use `FakeExecutor` (`tests/autopilot_prepare_integration.rs:1–4, 19–31`). They establish orchestration behavior under mocked task results; they do not demonstrate successful exports/imports or WordPress rehearsal with `RealExecutor` and a fresh MariaDB/XAMPP installation. This is one concrete reason these findings can coexist with the passing test suite. The scope and results of earlier reviews were not assessed.
