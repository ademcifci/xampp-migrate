# Current code review — 2 November 2026

Reviewed XAMPP Toolbox 0.11.0 at `19e067ede34c9cbf43bc84c3130d52db128838b2`.

**Follow-up:** implementation of these findings is recorded in [the current review fix plan](CURRENT-REVIEW-FIX-PLAN.md). The findings and validation below describe the reviewed input commit, before those changes.

**Verdict: further code fixes are needed before VM acceptance.** The recent fixes are substantive and present in the current implementation. This review found six remaining gaps, concentrated in database shutdown, recovery completion, and concurrency. These do not justify a rewrite, and they do not mean that the ordinary upgrade path always fails. They do prevent a production-readiness sign-off for the supported failure paths.

No subagents were used. No application source was changed. No production database was connected to, and no production service was started or stopped. Disposable probes and audit logs remain under `.local-work/`; this report is the only tracked addition.

## Findings

### 1. P1 — Full upgrades do not establish an upgrade-safe MariaDB shutdown

**Locations:** [pre-stop checks](../../src/cutover_wizard/steps.rs#L1553), [service stop](../../src/cutover_wizard/steps.rs#L688), [cold snapshot](../../src/cutover_wizard/steps.rs#L1255). Source-traced; vendor failure injection was not run.

The full upgrade's series-change precheck executes `SELECT 1` to prove the root login. It then stops the Windows services and checks that the process/port are gone. Neither the stop nor cold snapshot checks `innodb_fast_shutdown` or verifies a successful engine shutdown in the new portion of the MariaDB log. The snapshot is subsequently copied into the newer engine's data directory.

This matters when the source is configured with `innodb_fast_shutdown=2`, or when the server exits unsuccessfully during shutdown. A stopped service and a hash-consistent copy do not establish that the data is ready for a newer engine. MariaDB specifically excludes mode 2 for migration between major versions. The component-only switch already has a stronger implementation: it sets and reads back mode 0, records the log offset, and requires `Shutdown complete` before copying.

The new post-start `mariadb-upgrade` step does not resolve this: the new engine must first open the data successfully before that client can run. Automatic rollback can recover the original tree, but it does not make the missing precondition safe to omit, and automatic rollback is configurable.

**Required code:** use a shared upgrade-safe shutdown procedure for full cutover and the component switch. For a series change, set and verify `innodb_fast_shutdown=0` while the old server runs, record the correct error-log offset, then require successful shutdown evidence before declaring Stop production services complete or allowing the snapshot. Tie that evidence to this maintenance window; preserve recovery if any persistence step fails.

**Regression tests:** assert the setting/verification happens before the service stops; block when it cannot be set, remains 2, or the newly appended log lacks clean-shutdown evidence. Ensure no snapshot/promotion occurs. Add a VM case upgrading an old MariaDB with mode 2 initially enabled and another with a forced shutdown failure.

Primary references: [MariaDB SHUTDOWN](https://mariadb.com/docs/server/reference/sql-statements/administrative-sql-statements/shutdown), [MariaDB InnoDB system variables](https://mariadb.com/docs/server/server-usage/storage-engines/innodb/innodb-system-variables). Mode 0 is the conservative fix, matching the existing component implementation; this finding does not claim that the normal mode 1 is always unsuitable.

### 2. P2 — Standalone wizard rollback drops restart responsibility before services restart

**Locations:** [rollback](../../src/cutover_wizard/steps.rs#L1384), [checkpoint before restart](../../src/cutover_wizard/steps.rs#L1447), [pending-state predicate](../../src/cutover_wizard/steps.rs#L1070). Reproduced with injected service failures.

After restoring the old tree, `run_rollback_production` saves `promote_live_completed=false` and removes the incomplete-promotion marker **before** starting MariaDB and Apache. If a start fails, it returns an error. On retry, the function sees no live promotion and returns `Skipped` before attempting either start. The restore journal already says `restored=true`, so the shared pending-state guard also permits independent changes.

The probe restored disposable directories using the current rollback implementation with fake service calls. Both starts failed on the first attempt. After reloading the actual saved session, retry was skipped, no additional start was attempted, and `ensure_no_full_upgrade_open` allowed changes. The automatic-upgrade orchestrator has a separate interrupted/restart path; this finding concerns standalone Advanced/CLI wizard recovery.

**Required code:** distinguish files-restored from services-restarted in durable rollback state. A retry after files are restored should verify their identity, retry the starts, and only close recovery after both services are confirmed running. Include that pending restart in `recovery_pending` and startup/status reporting. A crash between the checkpoint and restart must take the same path.

**Regression tests:** fail either service start, reload state, retry, and assert a successful restart closes recovery without another folder swap. Assert independent updates/session reset remain blocked while restart responsibility is pending.

### 3. P2 — Cross-work-folder protection ignores journal read failures

**Location:** [install-registry state scan](../../src/install_registry.rs#L128), especially line 132. Reproduced through the public registry API.

`open_state` uses `let Ok(raw) = std::fs::read(...) else { continue; }` for component journals. Every read error is treated like a missing journal, including permission errors, sharing violations and other I/O failures. This contradicts the intended rule that unreadable recovery state blocks another work folder. Invalid JSON blocks correctly once the bytes can be read; an inability to read them does not.

The probe registered work folder A, wrote an open PHP journal and confirmed B was refused. It then replaced only the journal path with a directory to deterministically force a read error. The path still existed, but B's registry claim succeeded. No real install was used.

The LocalConfig branch also uses `load_state(...)->Option` for HTTPS/domains, which cannot distinguish missing management records from unreadable/invalid ones. That needs the same audit so one workspace cannot silently overwrite another workspace's managed configuration after a read failure.

**Required code:** treat only `ErrorKind::NotFound` as absent; every other read failure must produce a conflict with the path and reason. Use checked state loaders for local configuration. Do not remove the unreadable evidence automatically.

**Regression tests:** two registered work folders with an existing journal that cannot be read, invalid JSON, and unreadable local management state. Assert B cannot claim the install until A's state is readable and closed.

### 4. P2 — MariaDB rehearsal servers still lack complete lifetime cleanup

**Locations:** [rehearsal server](../../src/mariadb_update/prepare.rs#L317), [identity capture](../../src/mariadb_update/prepare.rs#L336), [shutdown](../../src/mariadb_update/prepare.rs#L363), [error cleanup](../../src/mariadb_update/prepare.rs#L638). Shutdown failure reproduced; capture failure source-traced.

The new `StartupChild` guard protects the test-instance launchers, but `RehearsalServer` still drops its original `Child` after identity capture and has no cleanup `Drop`. Its consuming `stop(self, ...)` returns immediately if setting/verifying slow shutdown or invoking `mysqladmin shutdown` fails. Dropping `OwnedProcess` does not stop the server.

The rehearsal's outer error handler then attempts to delete its scratch directory, even though the child may still be using it. On Windows this can leave a partly removed rehearsal, locked files and a live server on the rehearsal port. The identity is not persisted for later application recovery. Identity-capture failure immediately after spawn has the same ownership gap.

A probe compiled the current `RehearsalServer`, `client` and `run` implementations verbatim into a harness. It supplied a disposable sleeping child and a fake `mysql.exe` returning an error. `stop` returned an error and the child remained alive. The probe explicitly killed and waited for that child afterward. No MariaDB executable or service was involved.

**Required code:** use the startup guard until launch commits, then retain ownership/cleanup responsibility for the server's whole lifetime. Keep graceful shutdown first; on an error, confirm termination before deleting scratch data. Persist identity when shutdown cannot be confirmed so a later run can recover the child safely. Ensure failures in any pre-shutdown SQL command cannot simply consume the owner.

**Regression tests:** identity capture fails; the first/second shutdown SQL command fails; mysqladmin fails; cancellation or a later check fails. Assert no child/port survives an unsuccessful rehearsal, or that durable recoverable ownership remains when termination fails.

### 5. P2 — MariaDB rollback reads its journal before taking operation locks

**Location:** [component rollback](../../src/mariadb_update/switch.rs#L599): journal read at line 602, locks at line 609. Source-traced concurrency defect; no live race test was run.

`rollback` loads and accepts an open journal, then calls `db_control`, which can enumerate Windows services, and only afterward takes the install/work locks. Another process can finalize the update during that interval. The first process subsequently acquires the now-free locks and uses its stale in-memory journal without rereading it.

If finalization retained the old folder, rollback can resurrect the archived journal and undo an already finalized update. If finalization deleted the old folder, rollback stops the new server and then fails its old-version check because there is no retained old copy. That path does not restart the new server. The nonblocking operation mutex does not prevent this sequence: finalization can finish before rollback attempts to acquire it.

**Required code:** acquire both locks before loading/validating the journal and deciding whether rollback remains available. Resolve service control under the same ownership, then validate the current recovery files before stopping the server. The PHP/phpMyAdmin rollback functions already load journals after locking.

**Regression test:** pause rollback before lock acquisition, finalize from another process, then continue. The rollback must observe that the journal is gone and return before any stop, dump, rename or journal write. Test retaining and deleting the old folder.

### 6. P2 — phpMyAdmin storage mutations omit the same-work-folder full-upgrade guard

**Locations:** [create missing tables](../../src/phpmyadmin_update/schema.rs#L10), [repair storage](../../src/phpmyadmin_update/storage_repair.rs#L224). Source-traced; no production SQL was issued.

Both functions check other component journals and call the install registry. Neither calls `ensure_no_full_upgrade_open_for`. The registry deliberately skips its own work folder, and `ensure_no_other_update` does not inspect full-upgrade state. Consequently these functions can reach production mutation while an unaccepted or interrupted full upgrade in that same workspace remains open, provided their preparation/runtime checks pass.

A later full rollback restores the old datadir and undoes those grants/tables/repairs. An offline repair that leaves an unfinished component journal also creates a recovery dependency: the full wizard refuses its rollback while that repair journal remains open. Other component switches and tablespace repair already enforce the full-upgrade guard.

**Required code:** apply the shared full-upgrade guard under the existing locks before starting new storage mutations. Preserve an explicit path to recover pre-existing repair state, rather than making an already interrupted repair impossible to finish. Keep the other-work-folder registry check as well.

**Regression tests:** same workspace with unaccepted promotion, interrupted promotion marker, and each open automatic-cutover state. Assert both new mutation entry points refuse before SQL/service changes; verify normal mutation works after acceptance or successful rollback, and existing repair recovery remains possible.

## Validation performed

| Check | Result |
| --- | --- |
| Full `scripts/check.ps1 -IncludeUiSmoke` attempt | Stopped at two Rust tests denied Windows access in the sandbox; not a clean full-gate pass |
| Initial library suite | 499 passed, 2 failed, 9 ignored |
| Workspace suite excluding those two tests | 561 top-level tests passed; 11 opt-in tests ignored; the subprocess test also reported its nested successful invocation |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed |
| `npm run build` | Passed, including TypeScript checking |
| `npm run test:ui` | All smoke assertions passed; runner exited successfully |
| Packaging failure regression | Passed |
| Disposable probes | Confirmed findings 2–4 as described above |
| Rust dependency audit | Fresh advisory database fetched into the workspace; 0 entries in the vulnerability list, informational maintenance/unsoundness warnings remain |
| npm dependency audit | One moderate advisory for development dependency Vite 6.4.4 |

The two access-limited tests are `local_https::store::tests::adds_finds_and_removes_in_a_private_store` (private certificate store denied) and `recovery_copy::tests::the_source_must_be_a_stopped_xampp_tree_apart_from_production_and_work` (PowerShell process enumeration denied). They remain unverified here; the failures alone do not establish code defects. No antivirus setting was changed and no test restriction was disabled.

Logs: `.local-work/review-rust-tests.log`, `.local-work/review-clippy.log`, `.local-work/review-npm-audit.json`, `.local-work/review-cargo-audit-workspace.json`. Probes: `.local-work/current-review/`, including source-generation scripts, extracted Rust code and recorded results. The extracted-code harnesses replace only external interactions as described; they are supporting failure-path evidence, not full vendor integration tests.

## Dependency and release follow-up

The [Vite maintainer advisory](https://github.com/vitejs/vite/security/advisories/GHSA-8g5g-mxqh-grgj) identifies 6.4.4 as affected and 6.4.5 as patched. It concerns development-server file restrictions when the server is explicitly exposed to the network. This repository normally binds locally, but `TAURI_DEV_HOST` can expose it. Update the development dependency/lockfile to a patched release and rerun the UI gate. This is not evidence that the packaged Tauri app exposes a Vite server. npm's audit response reported no automatic fix despite the maintainer listing a patched version.

The Rust audit reports unmaintained `proc-macro-error` and `zbus_names`/`zvariant` packages, plus informational unsoundness advisories involving `glib` and Tokio's Unix `AsyncFd`. Do not describe that as a completely warning-free audit. Inspect target-specific dependency trees and update transitive dependencies where feasible; the Unix-specific warnings do not demonstrate a reachable defect in this Windows-only app. The fetched database's last commit was dated 30 October 2026.

The existing CI workflow is manual-only. Enable the established check on pull requests/release changes before release so the recovery regressions do not depend on someone remembering to run it. Consider adding the dependency audits to that gate, with explicit handling of platform-specific informational warnings.

## What the recent fixes got right

The inspected implementation has real safeguards: verified/pinned artifacts, prepared-file and source fingerprints, path separation, OS-backed operation locks, installation ownership, disk-aware promotion markers, retained original data, directory identity checks during full rollback, durable local-configuration intent/snapshots, owner-specific hosts blocks, pending certificate-trust cleanup, and bounded health response reads. The earlier seven findings are not simply repeated here as if those fixes were absent. Findings 2–4 concern paths that remain outside or incomplete within those safeguards.

## Code-completion and VM acceptance

Fix the six findings and add their targeted failure regressions before declaring code complete. Rerun the full gate with normal Windows access so the two excluded tests also pass. Updating Vite and reviewing dependency warnings are separate release-maintenance tasks.

Your planned VM end-to-end qualification remains necessary afterward. In addition to the normal install/elevation, full upgrade, each component update, rollback and finalize flows, test forced exits at persistence/rename boundaries, failed service starts, mode-2/crashed database shutdown, two processes racing finalization against rollback, unreadable recovery state across work folders, locked files/antivirus and low disk space. Enable the ignored vendor/database qualification tests there. Use an explicitly identified release build and test recovery after relaunch, not only recovery within the original process.

This review provides source and disposable failure-path evidence. It does not claim that installers, Windows service behavior or database-version combinations have passed the deferred VM tests.
