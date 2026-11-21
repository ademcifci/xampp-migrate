# Production readiness audit — pass 27

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows desktop app and CLI  
HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Target: current working source, including the existing uncommitted fixes. This report does not certify previously built executables or installers.

**Remediation status:** M1 is corrected in the working source. Backups, recovery-copy exports, and dump-before-rollback now use the same bounded streaming runner and retain a 1 GiB reserve during SQL output. Previously built release artifacts have not been rebuilt. The original assessment below is retained as history; follow-up verification is recorded at the end.

## Original assessment before remediation

One **MEDIUM** issue remains in the sampled paths: database backups and recovery-copy exports do not enforce their free-space reserve while a database is being dumped. No CRITICAL or HIGH issue was established. This is a conditional operational risk, not evidence of existing corruption or inevitable data loss.

| Severity | Open findings |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 0 |

## Context and ranking

The intended operator owns the machine and has unrestricted access to update some or all of its XAMPP stack. Elevation, executing installed tools, reading configuration, stopping services, replacing components, and expressly authorized deletion are expected functionality. An attacker already controlling that account or holding administrator rights is outside this assessment.

Severity reflects the operator's practical risks: preserving data, recovering from interrupted operations, avoiding unintended downtime, and obtaining accurate verification results.

- **CRITICAL:** a credible intended workflow can cause substantial irreversible data loss or comparable damage.
- **HIGH:** a plausible workflow threatens substantial data or sustained availability with inadequate recovery.
- **MEDIUM:** a conditional operational or safety-control defect with material impact and available mitigation or recovery.
- **LOW:** a bounded usability, diagnostic, documentation, or incidental confidentiality defect in this personal-administrator context.

[Accepted risks](ACCEPTED-RISKS.md) were respected. Existing working-tree corrections were assessed as present, rather than repeated as unresolved findings. No issue is raised merely because the app can change the operator's machine.

## M1 — MEDIUM: backup and recovery-copy SQL writers can consume the disk reserve during a single export

**Status:** corrected in the working source after this audit. The evidence below describes the pre-fix implementation.  
**Confidence:** high for the missing runtime limit; resulting downtime depends on available space and the workload.  
**Affected workflows:** ordinary database backup and export from the isolated recovery copy. This finding does not apply to the newly bounded dump-before-rollback writer.

### Evidence

The recovery-copy exporter estimates output using twice each schema's reported data and index size. It checks total capacity before starting, then checks again before each database, retaining a nominal 512 MiB margin:

- [src/recovery_copy.rs](../src/recovery_copy.rs), lines 325–350: estimate, capacity checks, and call to `mysqldump_database_at`.
- [src/recovery_copy.rs](../src/recovery_copy.rs), lines 376–416: estimate parsing and `EXPORT_MARGIN` check.

The ordinary backup path likewise checks estimated space before each database, then calls the same underlying dumper:

- [src/backup.rs](../src/backup.rs), lines 465–510 and 572–587: sizing, capacity gate, and `mysqldump_database` call.

Both wrappers reach `mysqldump_database_from` in [src/jobs.rs](../src/jobs.rs), lines 868–961. That implementation opens the `.partial` file and passes its handle directly to the child's stdout at lines 915–917. It waits for completion or cancellation at line 930. There is no output budget, free-space poll, or reserve-triggered termination while the child writes.

The reported database metrics describe storage rather than a guaranteed maximum SQL serialization size; MariaDB documents the engine-specific meaning of these columns in its [Information Schema TABLES reference](https://mariadb.com/docs/server/reference/system-tables/information-schema/information-schema-tables/information-schema-tables-table). Treating the doubled figure as an estimate is appropriate; treating it as a runtime bound is not supported.

The current rollback path already provides an implementation contrast: `dump_command_into` streams through `recovery_output::Output`, whose `Write` implementation checks its remaining byte budget and available disk capacity before writes. See [src/mariadb_update/switch.rs](../src/mariadb_update/switch.rs), line 1293, and [src/recovery_output.rs](../src/recovery_output.rs), lines 88–108. The backup and recovery-copy calls bypass that writer.

### Trigger and impact

The operator exports a large database to a volume with limited remaining capacity. During that individual export, its SQL exceeds the estimate, or normal activity elsewhere on the volume consumes space that was available at the pre-export check. The dumper continues writing past the intended reserve until it finishes, is cancelled, or encounters an operating-system write error. The next database's check cannot protect the current export.

For example, suppose an export is estimated at 2 GiB and 2.6 GiB is free when it begins. The 512 MiB check passes. If the export actually needs 2.4 GiB and other programs write another 0.3 GiB during it, the combined demand exceeds available space. These are illustrative values, not measurements from a production database.

On a volume shared with live XAMPP, this can cause database, application, upload, or log writes to fail while the export runs. On a separate work volume, it can interrupt the export and prevent other recovery work from writing its state. Cleanup of a failed `.partial` file helps after failure, but does not preserve the reserve during the export.

**Why MEDIUM:** it requires limited disk headroom plus underestimated output or concurrent disk use. Source data and retained recovery folders remain available, the shared dumper removes its failed partial in the usual failure path, and freeing space allows a retry. No permanent corruption or irreversible loss was demonstrated. The potential interruption of a live database makes this more consequential than a cosmetic warning.

### Correction

Keep the pre-export estimates, and route the shared dumper through a bounded streaming writer that checks available space during output. On reserve exhaustion or inability to measure space, stop and reap the child, remove the incomplete output, preserve any previously completed destination, and report the reason. Reuse the rollback writer's mechanics where appropriate, with an explicitly chosen reserve for each workflow.

Validate this with an injected capacity provider: allow the preflight check, lower reported capacity while a synthetic dump is streaming, and verify that output stops before consuming the reserve, the child exits, and the prior completed export survives. Also cover output larger than its estimate and capacity becoming unreadable. No full-disk experiment is needed to test the guard.

**Evidence limit:** this is a source-confirmed control-flow finding. This audit did not fill a disk, run a production dump, or induce a live database failure.

## Review coverage

The review sampled the shared component journal and finalize mechanics; PHP, MariaDB, and phpMyAdmin switch and rollback paths; backup and recovery-copy output handling; configuration snapshots and local configuration recovery; health target construction, redirects, and body checks; download/extraction controls; desktop startup/settings; and installer/release guards.

Particular attention went to the current health, private-preparation, and recovery-output changes. Their presence was verified in source and exercised by the applicable automated checks. This is a sampled code audit, not an exhaustive proof of every configuration or failure interleaving. Existing application source was not changed by this audit.

## Verification

| Check | Result |
| --- | --- |
| Initial `cargo test --workspace --offline` | Library stage: 1,031 passed, 5 failed, 15 ignored; Cargo stopped before later test binaries. See qualifications below. |
| Workspace tests with those five cases explicitly filtered out | **1,141 passed**, 22 ignored, 5 filtered out; no failures. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | TypeScript check and Vite build passed. |
| `node scripts/third-party-notices.mjs --check` | Passed; notices current for 334 components and 213 license texts. |
| Packaging regression | Passed using process-local `-ExecutionPolicy Bypass`; the first invocation was refused by the shell's execution policy. |
| `npm run test:ui` | Passed; all UI smoke checks completed successfully. |

The initial five Rust failures involved unavailable Windows process/service inspection or access to a private certificate test store in this restricted execution environment:

1. `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind` — process identity assertion failed.
2. `discover::tests::the_service_manager_fallback_agrees_with_cim` — `Get-CimInstance Win32_Service` failed.
3. `local_https::store::tests::adds_finds_and_removes_in_a_private_store` — opening the test certificate store returned access denied.
4. `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named` — listener process lookup failed.
5. `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started` — listing processes through PowerShell failed.

These outcomes are not counted as app findings for the unrestricted-owner use case. They also are not claimed as passes: the successful filtered run leaves those checks unverified here. The ignored tests remain ignored; they were not counted as successful qualification.

Logs are in the sibling `xampp-migrate-scratch` directory: `audit-pass27-rust.log`, `audit-pass27-rust-filtered.log`, `audit-pass27-clippy.log`, `audit-pass27-packaging.log`, and `audit-pass27-ui.log`. Dependency advisory databases were not refreshed or audited in this pass; no claim of advisory clearance is made.

## Remediation and follow-up verification

The shared `jobs::dump_command_into` runner now streams the child's stdout through `recovery_output::Output` for normal backups and recovery-copy exports as well as MariaDB rollback dumps. It checks capacity before each bounded write and enforces a total output budget based on initial free space. Failure stops and reaps the child, removes the private partial output, and preserves any earlier completed destination. Cancellation remains distinguishable from export failure; the existing rollback timeout is retained, and ordinary backups have no new time limit.

The recovery-copy preflight margin was raised from 512 MiB to 1 GiB to match the runtime writer and the existing normal-backup reserve. Preflight estimates remain useful, but no longer substitute for capacity checks during output.

The new regression uses synthetic subprocess output and injected capacity readings. It lets construction and the first write succeed, then simulates insufficient space or an unreadable capacity reading. It also checks budget exhaustion, verifies the failed process is no longer running, checks partial-file cleanup and preservation of a completed export, and accepts a larger successful dump when capacity permits. No real database, XAMPP service, or disk-exhaustion scenario is used.

Follow-up verification passed:

- Focused synthetic disk-capacity/process-cleanup regression.
- Workspace Rust tests: **1,143 passed**, 22 ignored, 5 filtered out. The same five environment-dependent checks listed above remain excluded; they are not claimed as passes.
- Workspace Clippy across all targets, with warnings denied.
- Diff whitespace checks on the changed tracked source and operator documentation.

The existing rollback regressions also passed through the shared runner, including incomplete output, nonzero child exit, timeout, cancellation, and writer failure. Logs: `xampp-migrate-scratch/fix-pass27-focused.log`, `fix-pass27-rust.log`, and `fix-pass27-clippy.log` in the sibling scratch directory. No UI or dependency files changed during remediation, so their earlier results were not rerun. Existing installers were not rebuilt.

**Remaining open findings from this report: CRITICAL 0, HIGH 0, MEDIUM 0, LOW 0.**
