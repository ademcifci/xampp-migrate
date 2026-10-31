# Implementation plan for the independent review findings

This plan covers corrected review findings 1–16 and the additional large-import/cancellation concern. Execution is complete; see [FIX-RESULTS.md](FIX-RESULTS.md) for the implemented behavior, validation results, and qualification limits. The sections below retain the original implementation plan.

The review's initial path finding remains P2: its reproduction establishes an initial-validation gap, not a demonstrated bypass of the complete automatic migration flow. Source-only findings must receive a focused regression test or disposable integration reproduction before behavior changes are accepted. If a suspected defect is disproved, correct the finding rather than forcing a change to satisfy it.

## Implementation order

| Order | Change set | Review findings | Depends on |
| --- | --- | --- | --- |
| 0 | Reproduction and acceptance tests | All; especially source-only findings | None |
| 1 | Shared path validation and operation ownership | 3, 11 | 0 |
| 2 | Durable session and recovery journal | 12 | 1 |
| 3 | Service/process identity | 4, 13 | 1 |
| 4 | Snapshot provenance and rollback repair | 1, 2 | 1, 2, 3 |
| 5 | Production database connection and backup integrity | 7, 10, 14 | 1 |
| 6 | Fresh test database, streaming imports, and resume | 5, 8, 9, additional concern | 3, 5 |
| 7 | Application-content rehearsal and progress integration | 6, remainder of 9 | 5, 6 |
| 8 | Packaging and browser-test corrections | 15, 16 | 0; finalize after 7 |
| 9 | Integrated qualification and compatibility checks | All | 1–8 |

Each change set should be independently reviewable. Avoid one large rewrite of cutover and preparation together. Tooling corrections can be implemented earlier without waiting for the migration work, but the final browser expectations must match the completed workflow.

## 0. Establish evidence and acceptance tests

- Preserve the current working changes; do not reset the repository or use the old audit documents as the basis for fixes.
- Record the current validation baseline: 215 Rust/backend tests pass, Clippy and frontend build pass, and the browser suite has one known step-count failure.
- Convert the independent harness's observed-bug assertions into normal regression tests that assert the desired behavior. Keep the original evidence harness clearly labeled until those tests replace it; a successful observed-bug reproduction is not a passing application acceptance test.
- Use deterministic failure injection for filesystem/journal/process boundaries. Keep pure tests for ordering, but add real Windows filesystem/process tests and real disposable MariaDB/Apache tests for the boundaries mocks cannot establish.
- For high-impact source-only findings, demonstrate the stated precondition explicitly: different volumes, reused snapshot plus CLI step override, ambiguous services, or a fresh vendor database template. Record which scenarios are reproduced versus source-traced.

**Acceptance:** each retained finding has a test scenario, an expected outcome, and a clear boundary between mocked and real components. No test fixture invokes service control on the developer's production installation.

## 1. Normalize paths before writes and replace check-only locking

**Files:** `src/cutover_wizard/safety.rs`, `src/work_root_guard.rs`, `src/cutover_wizard/lock.rs`, `src/autopilot/prepare.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/autopilot_commands.rs`; public mutator entry points.

### Path validation — finding 3

- Introduce one Windows-aware normalized-path representation for production, work, rollback, staging, snapshot, and displacement destinations.
- Resolve relative paths to absolute paths, normalize separators and dot segments, resolve existing ancestors/junctions, and handle nonexistent destination suffixes without falling back to raw string prefixes. Reject paths whose identity cannot be established safely for the intended operation.
- Compare path segments and volume identity, including UNC/extended paths where supported. Preserve the distinction between a filesystem root and an empty path.
- Validate overlap and destination roles before settings persistence, workspace creation, copying, or deletion. Validate again immediately before destructive operations.
- Apply validation at the CLI, Tauri, and public library boundaries so using Advanced mode does not bypass it.
- Separate a read-only preflight from output creation. The source audit helper currently calls `ensure_dirs()`; either defer that creation or validate its output destination first.

**Tests:** nonexistent destination with `..`; mixed separators/case; sibling prefix; relative path; junction into production; production/work/rollback overlap; unsupported roots; invalid settings cause no directory/settings writes. Include the ordinary GUI flow's later rejection so the regression does not exaggerate the original defect.

### Operation ownership — finding 11

- Replace PID-file existence/staleness checks with an OS-held lock. Keep PID/activity metadata for diagnostics only.
- Define shared lock identities for the canonical production installation and work folder. The production lock must remain stable while production is temporarily renamed away and must be shared across different work folders targeting that installation.
- On Windows, use an OS primitive with a deliberate namespace/security scope so elevated and unelevated instances contend on the same resource. An abandoned holder must trigger recovery inspection, not permission to ignore an unfinished swap.
- Define one acquisition order for multiple resources. Pass an operation guard into internal helpers instead of treating every call from the same PID as authorized concurrent work.
- Reject a second mutating GUI job atomically before replacing the current cancellation flag. Release job/operation ownership through guards on success, error, cancellation, or panic.
- Load mutable sessions after acquiring the relevant lock, avoiding stale in-memory sessions loaded before another operation completes.

**Tests:** two threads; two processes; simultaneous wizard/automatic starts; same production with different work folders; same work folder with different tasks; elevation boundary; killed lock holder; legitimate nested helper calls; cancellation flag still belongs to the first job.

## 2. Make session persistence and recovery independent of one JSON file

**Files:** `src/cutover_wizard/session.rs`, `src/cutover_wizard/steps.rs`, `src/autopilot/run.rs`, recovery/authorization commands.

- Add a shared atomic JSON persistence helper using same-directory temporary files and Windows-compatible replacement. Flush written data before reporting a durable checkpoint; retain a last-known-good copy where recovery depends on it.
- Version the session and recovery-journal formats. Record an operation/session identifier, normalized source/production/rollback/displacement paths, volume identities, snapshot generation, and explicit swap phase.
- Write the intended transition before each rename; record its completion afterwards. A crash between the two must be recoverable by checking both the journal and actual filesystem state.
- Keep the journal until filesystem restoration and the necessary recovery checkpoint are complete. Do not clear it merely because the main session is absent or a flag is false.
- Let recovery inspect a valid journal when the session JSON is damaged. Require fresh production authorization and validated recorded paths; never infer authority from serialized flags.
- Preserve enough evidence to diagnose failed recovery, including displaced promoted data. Treat inconsistent or ambiguous states as requiring explicit recovery inspection.

**Tests:** failed writes and replacement; truncated main session; crash before/after each rename; crash before saving the promote flag; repeated recovery; corrupted journal; an old-format session with an unfinished promote.

**Acceptance:** a damaged main session does not destroy the information needed to restore the old installation, and recovery cannot silently choose a different target.

## 3. Verify service and child-process ownership before controlling them

**Files:** `src/services.rs`, `src/discover.rs`, `src/test_db.rs`, `src/apache_smoke.rs`, cutover callers.

### Production services — finding 4

- Parse quoted/unquoted Windows service command lines, extract executable identity, and compare the normalized executable location to the selected installation.
- Replace substring matching with segment/executable identity checks. Return explicit missing/ambiguous/discovery-failed results.
- Remove the unverified stock-name fallback. A stock name is acceptable only after its registration is verified against the selected installation.
- Resolve and record service identities before downtime. Revalidate them before stop/start/recovery actions rather than silently selecting different registrations mid-operation.
- Keep portable/no-service installations supported through explicit manual status/steps; do not manufacture service ownership to keep the workflow moving.

### Test server ownership — finding 13

- Record PID, process creation time, executable/config identity, and datadir identity when launching a test server.
- Before protocol shutdown or force-kill, confirm that the tracked instance still owns the expected endpoint and matches those identities. A process name or PID alone is insufficient.
- Apply the same identity rules to test Apache, which currently also recognizes a process by PID and executable name.
- Verify termination before deleting process tracking or scratch data. Preserve tracking and report an actionable failure if termination cannot be established.

**Tests:** `xampp` versus `xampp-old`/`xampp2`; renamed services; quoted paths with spaces; unrelated stock-named service; failed discovery; stale PID reused by another mysqld/httpd; unrelated listener on 3307; shutdown failure. Assert that no control command is sent to the unrelated target.

## 4. Bind snapshots to the maintenance window and repair rollback placement

**Files:** `src/cutover_wizard/steps.rs`, session/journal types, `src/autopilot/cutover.rs`, preflight checks.

### Cold snapshots — finding 2

- Give every live stop/snapshot attempt a generation identifier bound to the current session and production identity.
- Invalidate snapshot readiness before copying. Use an in-progress destination or completion marker so an old nonempty folder is never evidence of success.
- Require successful copy completion, expected inventory checks, and a completed snapshot manifest after the latest live stop. Ensure read/copy errors cannot yield a completion marker.
- Before promotion, require matching session/source/stop generation and confirm production is still quiescent. A dry run or missing history must not satisfy the contract.
- Enforce this invariant inside promotion itself, including explicit CLI `--step` calls.
- Leave old snapshots available for manual recovery inspection, but do not automatically promote from unbound legacy snapshots.

### Rollback — finding 1

- Choose a unique displacement directory on the production volume, preferably beside production/rollback. Record it in the recovery journal before the swap.
- Validate the rollback source, displacement destination, and both rename operations' volume/overlap requirements before downtime.
- Never solve cross-volume rollback by copying a live database directory. A rename-based restoration on the production volume keeps the recovery sequence bounded and preserves displaced data.
- Recheck service/process state before restoring files. If quiescence cannot be proven, retain the journal and report a recoverable blocked state instead of reporting restoration complete.
- After restoration, confirm the expected tree is in place, restart the verified services, and report service/health failures separately from filesystem restoration.
- Explain in recovery results that restoring the pre-upgrade database does not merge writes made after the upgrade. Preserve the displaced tree for investigation/reconciliation.

**Tests:** work on E:, production/rollback on D:; failed validation after a complete promotion; failure during preview copy; missing/partial/foreign/old snapshot; stop repeated after snapshot; CLI step bypass; crash in every journal transition; rollback retry. Include one real two-volume Windows qualification run when volumes are available, in addition to injected cross-volume failures.

## 5. Use one production connection specification and verify backup contents

**Files:** `src/discover.rs`, `src/production_endpoints.rs`, `src/jobs.rs`, `src/backup.rs`, `src/manifest.rs`, `src/verify.rs`, backup command adapters.

### Connections and discovery — findings 7 and 14

- Introduce a production database connection specification: explicit host/bind target, port, protocol, username, and separately supplied credential.
- Parse server settings with section awareness; do not assume the first `port=` line belongs to `[mysqld]`. Handle supported configuration includes, or report unsupported ambiguity explicitly.
- Pass the same resolved specification to connection checks, discovery, and exports. Select defaults deliberately so ambient client config cannot redirect the command to a different server.
- Resolve the GUI password/environment fallback once and pass it through discovery and export. Ensure an absent password does not accidentally inherit an unrelated `MYSQL_PWD` value.
- Distinguish a successful empty database list, intentional exclusions, and discovery failure. Propagate discovery failure before creating a misleading successful zero-export result.

### File integrity — finding 10

- Add a versioned relative-path inventory of copied regular files, byte lengths, and SHA-256 hashes. Record the saved backup's contents after copying, not a potentially changing live-source view.
- Check inventory paths stay inside the backup root. Define treatment of junctions/reparse points explicitly, avoiding unintended traversal or recursive backup copies.
- Verify every recorded file and propagate walk/read/hash failures. Retain copy counts as diagnostics, not proof of integrity.
- Publish the backup's completion state/latest pointer only after required inventory/manifest writes succeed. Use a unique backup identifier rather than relying solely on second-resolution timestamps.
- Treat partial export policy separately from unreadable manifests, missing files, and integrity failures; an opt-in for failed database exports should not suppress unrelated corruption.
- Keep older backup manifests readable, but label missing file-integrity evidence accurately. Require an appropriately verified/new backup for workflows that promise full integrity; do not invent hashes retroactively and claim they prove the original copy.

**Tests:** correct password supplied only through GUI; wrong password; empty install versus discovery failure; two database servers on distinct ports; conflicting ambient defaults; truncated/same-size-corrupted/deleted files; unreadable file; relocated backup; malformed inventory paths; skipped copies; legacy manifest behavior.

## 6. Make fresh test-database imports and resume work with the real executor

**Files:** `src/test_db.rs`, `src/jobs.rs`, `src/autopilot/executor.rs`, `src/autopilot/prepare.rs`, run state, WordPress database calls.

### Initialization, credentials, and schema creation — findings 5 and 8

- Verify the actual packaged database seed's account behavior with a disposable instance; do not assume it matches production.
- Separate production credentials from isolated-server administration credentials in types/callers.
- Deliberately initialize the isolated administration credential and use it for import, rehearsal queries, reconnect, and clean shutdown. Production credentials must never be the implicit test-server credential.
- Preserve the existing absence of plaintext credentials in run/session JSON and logs. If a generated administration secret must survive app restarts, store it through an OS-protected secret store, outside those JSON files, and bind its reference to the isolated database generation. If it cannot be recovered, rebuild the disposable test state rather than try production credentials.
- Capture database charset/collation metadata during export. Create each selected schema with safely quoted identifiers and the recorded metadata before selecting it for import.
- Keep the dump/import format contract explicit. Prefer explicit schema creation for the existing per-database export format rather than silently changing all existing dumps' interpretation.

### Large imports and cancellation — additional concern

- Stream the SQL file to the client instead of loading the dump into a String. Use byte streaming so legitimate dump bytes need not be decoded as UTF-8 first.
- Drain stderr concurrently, retain bounded diagnostics, and use cancellable process waiting with child cleanup. Define a configurable timeout where useful rather than treating an arbitrary duration as proof an import is stuck.
- Mark a cancelled/failed import incomplete and rebuild or clean its test schema before retrying; do not present partially imported data as ready for testing.

### Resume and generations — finding 9

- Track isolated-database generation and import completion against the actual backup identifier/hash set.
- Treat persistent database contents and a running server as separate prerequisites. Restart the owned server after app/system restart without unnecessarily discarding valid imported data.
- Missing datadir/config means reinitialize and reimport; a changed backup or DB generation invalidates dependent rehearsal/manual-test results.
- Update manual-test restart to ensure both owned MariaDB and Apache are available, not only Apache.
- Version task records when new tasks are added. Migrate old runs explicitly, supplying missing task records without panicking. Do not retain a completed/manual-reviewed status for outputs whose dependencies changed.

**Tests:** real production-password-protected fixture exported into a fresh isolated seed with different credentials; multiple schemas; charset/collation; large dump; client error before stdin completes; cancellation and retry; app restart; missing datadir with intact backup/stage; dead server with intact data; changed backup. These must exercise `RealExecutor`, not only `FakeExecutor`.

## 7. Assemble and verify application content before offering manual testing

**Files:** `src/autopilot/prepare.rs`, `src/autopilot/executor.rs`, `src/wordpress_rollout.rs`, `src/apache_smoke.rs`, `src/cutover_wizard/assembly.rs`, frontend progress/results.

- Add an explicit content-assembly task before WordPress rehearsal/manual testing. Take content from the backup recorded for this run, not a mutable global latest-backup pointer.
- Copy content into a non-serving preparation location first. Configure test DB hosts/accounts and supported WordPress side-effect guards before exposing a site through test Apache.
- Only expose selected applications whose isolation succeeded. Unsupported/non-WordPress configurations require explicit manual setup rather than serving copied production credentials by default.
- Preserve the production assembly path: production htdocs resync must use production content, never the test copy containing rehearsal passwords/guards.
- Validate a real fixture application's route and database read, beyond the existing generated-text Apache smoke test.
- Make rehearsal retry idempotent: recognize a matching already-configured isolated site or recreate owned test state, rather than failing permanently because a user/guard was created before an interrupted task.
- Wire dependency invalidation into task records. Rebuilding test content or reimporting data clears any manual-test acknowledgement for the old generation.
- Update GUI/CLI progress, errors, manual-test URLs, and results for the new task(s). Keep unsupported setup and failed isolation visible to the operator.

**Tests:** clean archive plus backed-up fixture WordPress site; original production password differs from test account; selected/unselected sites; nested/root layouts explicitly supported or clearly rejected; interruption during account/config creation; repeat rehearsal; database read through HTTP; test guards never appear in the production preview or promoted content.

## 8. Correct packaging and browser assertions

**Files:** `installer/build-release.ps1`, `ui-tests/smoke.mjs`, and workflow-contract tests.

- Finding 15: check cargo's native exit status immediately. Abort before copying or printing success on failure. Restore the working directory with `try/finally`.
- Test a failing build with an existing old executable; verify that no stale binary is copied or represented as newly built. Check missing compiler and invalid output-directory errors too.
- Finding 16: replace the obsolete literal nine-step expectation with intended task identities and order. A count derived only from the same mock is insufficient to prove that mock and backend agree.
- Compare the frontend mock contract against the backend task list, or generate the fixture from a stable backend contract. Update it for any newly introduced preparation tasks.

**Acceptance:** packaging failure exits nonzero without publishing stale output, and the browser suite passes while still detecting omitted/reordered required tasks.

## 9. Compatibility and release qualification

### Existing artifacts

- Read existing backup/session/run formats through explicit version handling. Reject unknown future schemas clearly.
- Preserve old backups and snapshots; do not delete them to satisfy new validation rules.
- Legacy snapshots without current-session provenance cannot qualify a new promotion. Guide the operator to take a fresh snapshot after a verified stop.
- Existing in-progress swaps must retain a recovery route. Establish and test a conservative migration/inspection path for legacy session plus marker combinations before enabling the new cutover path.
- Missing or unreadable secrets rebuild only disposable test state. They must not reset production accounts or data.
- New ownership checks may expose previously hidden unsupported/ambiguous configurations; report those explicitly and keep manual recovery information available.

### Qualification matrix

| Scenario | Required result |
| --- | --- |
| Ordinary same-volume install | Fresh preparation, real application test, authorized cutover, health check, finalize |
| Different work/production volumes | Successful promotion and a deliberately induced rollback |
| Password-protected production; different isolated credentials | Discovery/export/import/rehearsal succeed against the intended servers |
| Nondefault production DB port plus unrelated default-port server | Only the selected production instance is read/controlled |
| Restart/cancel during preparation | Owned processes recover; partial imports/rehearsal are rebuilt consistently |
| Crash at each cutover boundary | Journal identifies a safe next recovery action; old data remains available |
| Old snapshot plus manual CLI step override | Promotion blocked before renaming production |
| Multiple GUI/CLI processes and work folders | Mutating operations cannot interleave on the same resources |
| Corrupted backup/session and stale PID | Accurate failure/recovery result; no unrelated process control |
| Legacy backup/run/session | Explicit supported migration, weaker-evidence status, or actionable refusal |

Run the established checks after the relevant change set and once after integration:

```powershell
cargo test --workspace --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
npm.cmd run build
npm.cmd run test:ui
```

Add the real disposable-stack qualification command to the repository's check tooling. If binaries/volumes are unavailable, report that scenario as not run; do not let a skipped integration test imply full qualification. Perform production-touching scenarios only on disposable installations with owned processes/services and fixture data.

## Completion criteria

- Every retained finding maps to an implemented change and meaningful regression coverage, or is explicitly withdrawn with evidence.
- Backup verification, real preparation/resume, and same-/cross-volume recovery pass their acceptance scenarios.
- Existing unfinished migrations remain recoverable under the documented compatibility path.
- All standard checks and available disposable integration checks pass; unrun environment-specific checks are recorded.
- The review and operator-facing instructions describe final behavior and remaining limits. No statement equates mocked orchestration success with a real migration test.
