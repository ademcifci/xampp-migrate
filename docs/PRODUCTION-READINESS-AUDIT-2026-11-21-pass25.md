# Production readiness audit — pass 25

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows CLI and desktop app  
Reviewed HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Target: current working source, including the uncommitted health-check fixes present when this audit began.

**Remediation status:** M1 and M2 are corrected in the working source. Neither remains open in that source. The original findings below are retained as audit history; see [Remediation and follow-up verification](#remediation-and-follow-up-verification). Existing release installers have not been rebuilt with these corrections.

## Original assessment before remediation

**Two open MEDIUM findings concern recovery data: its permissions and the disk consumption of MariaDB's dump-before-rollback operation.** Correct these before relying on recovery operations to provide the same protections as normal backups. No CRITICAL or HIGH issue was confirmed in the reviewed paths.

| Severity | Count | Findings at audit time |
| --- | ---: | --- |
| CRITICAL | 0 | None confirmed |
| HIGH | 0 | None confirmed |
| MEDIUM | 2 | M1: recovery SQL exports inherit broad permissions; M2: dump-before-rollback can consume the remaining disk space |
| LOW | 0 | None confirmed |

This is a sampled source audit with automated validation and a focused filesystem reproduction. It does not certify every workflow or the existing release binaries. Previous health findings corrected in the working tree are not repeated as open issues.

## Context and severity

The operator owns the machine, has unrestricted access, and intentionally updates part or all of its XAMPP stack. Elevation, running the installation's executables, reading its configuration, changing services, and deliberately accepting rollback or deletion are expected capabilities. They are not findings merely because they change the machine.

The priorities are accidental data loss, downtime, recoverability, accurate safety checks, and avoidable disclosure beyond the operator. A malicious administrator or an actor who already controls the operator's account is outside this assessment's threat model. M1 specifically concerns access granted to **other ordinary Windows accounts**, when the chosen work folder allows it; it does not assume such accounts are present on every machine.

- **CRITICAL:** a credible intended workflow threatens irreversible loss of substantial application data or comparable impact.
- **HIGH:** a plausible workflow threatens substantial data or sustained availability with inadequate recovery.
- **MEDIUM:** a conditional but material operational or confidentiality defect, or a failed safety control, with recovery or straightforward mitigation available.
- **LOW:** bounded diagnostic, usability, or documentation defects.

[Accepted risks](ACCEPTED-RISKS.md) were respected. First-use XAMPP pinning, the intentionally hidden update checker, and the documented unsigned-release policy are not findings. The documented consistency limits of live SQL exports and the explicit loss of post-switch writes on rollback are also not treated as new defects.

## M1 — MEDIUM: recovery SQL exports lose the privacy protection applied to normal backups

**Evidence:** [recovery export](../src/recovery_copy.rs), `export`, lines 296–352, especially directory creation at lines 330–331; [shared dump writer](../src/jobs.rs), `mysqldump_database_from`, line 915; [MariaDB rollback dumps](../src/mariadb_update/switch.rs), `dump_all`, lines 1299–1340, and `write_dump_for_old_version`, line 1459. Compare [normal backup creation](../src/backup.rs), `new_backup_dir`, lines 79–95.

**Trigger:** the operator chooses a work folder whose inherited NTFS permissions allow other local users to read it. This is a supported location choice; the app does not require the entire work folder to be private.

Normal backups explicitly restrict their new backup directory to the operator, Administrators, and SYSTEM before writing sensitive data. Recovery-copy exports instead create their output directory with `create_dir_all`; the shared dumper creates its `.partial` SQL file with ordinary `File::create`. Completion renames that file into place without restricting its permissions.

MariaDB's manual rollback with `dump_first` has the same omission. Its report directory is created with inherited permissions, the vendor dumper writes the full SQL dump there, and the compatibility dump is created with ordinary `File::create`. There is no corresponding restriction in the rollback entry point or workspace directory initializer.

**Impact:** recovery exports can disclose application records and embedded secrets to another non-administrator account that can read the parent folder. The all-databases rollback dump also includes the `mysql` system database and its account/grant information. These are useful, persistent recovery artifacts, so exposure can outlast the recovery operation. A failed operation can leave output in the same broadly readable location.

**Confirmed reproduction:** a disposable fixture inside `.local-work/audit-pass25/fixture` was given an inheritable read rule for Windows Builtin Users (`S-1-5-32-545`). A small Rust harness created the same recovery-export directory layout and invoked the actual public `jobs::mysqldump_database_at` writer. Its `mysqldump.exe` was a copy of the harness itself, emitting only synthetic SQL; it contacted no database. As a control, the harness called the actual `backup::new_backup_dir` and wrote the same synthetic content there.

| Output | Builtin Users read permission inherited? | Other broad inherited access observed? |
| --- | --- | --- |
| Recovery-export SQL through the real shared dump writer | **Yes** | Authenticated Users also appeared in this fixture's ACL |
| Normal-backup SQL under `new_backup_dir` | **No** | No Builtin Users or Authenticated Users entry |

The test verifies actual NTFS ACLs, not a guessed permission model. It exercises the writer used by recovery exports; the connection to `recovery_copy::export` and MariaDB rollback is established by source tracing. It does not claim a complete recovery-copy or rollback run, or an actual login as another account.

**Why MEDIUM:** this crosses a boundary that normal backups already protect, but requires a broadly readable work location and another account able to use that access. The operator's own unrestricted access is not the problem. A private work folder limits exposure.

**Recommended correction:** create private recovery-output directories before writing any dump, using the existing owner/Administrators/SYSTEM restriction and failing closed if it cannot be applied. Cover recovery-copy exports, MariaDB rollback dumps, partial files, and compatibility copies. Handle pre-existing destination directories and filenames without retaining broad permissions. Prefer one shared helper for sensitive output directories.

**Acceptance checks:** use a synthetic parent with inherited Builtin Users read access. Verify that final and partial recovery SQL files exclude that group and Authenticated Users, while the owner, Administrators, and SYSTEM retain access. Failure to restrict the destination must stop the export before it writes database content. Check both successful output and failed/cancelled attempts.

**Immediate mitigation:** keep the entire work folder private to the operator, Administrators, and SYSTEM, and review permissions on existing recovery SQL exports.

## M2 — MEDIUM: dump-before-rollback lacks disk-capacity protection and retains failed output

**Evidence:** [MariaDB rollback](../src/mariadb_update/switch.rs), `rollback`, lines 1201–1235; `dump_to`, lines 1272–1290; `dump_all`, lines 1299–1340; `write_dump_for_old_version`, lines 1457–1474. Compare the capacity checks in [normal backups](../src/backup.rs), `check_backup_capacity` and `check_export_space`, and [recovery-copy exports](../src/recovery_copy.rs), `export`.

**Trigger:** after a MariaDB switch, the operator requests a dump before rollback while the work drive has limited free space. This is an ordinary recovery option and is selected by default in the GUI's rollback flow. The work folder can share a volume with the running XAMPP installation.

The rollback path writes:

1. A full all-databases dump.
2. A second dump of user databases.
3. A compatibility copy of the user dump for the old server version.

The second dump is removed only after the compatibility copy succeeds. All three files can therefore coexist. For example, if the full dump and user dump are each approximately 8 GiB, the transient output can approach 24 GiB before other files and ongoing server writes are counted. This is an illustrative size calculation, not a measured database fixture.

There is no capacity query or reserve check in this rollback/dump/conversion chain. The switch's earlier incoming-data capacity checks do not cover a later manual rollback or its three-file peak. `dump_to` writes directly to its final `--result-file` path, and a dump or conversion error leaves the accumulated output behind. Repeating the operation in a later timestamped directory can consume additional space.

**Impact:** on a shared volume, the recovery attempt can exhaust the space needed by the still-running MariaDB server, application uploads, or logs. Even on a separate work volume, the attempt can fail after creating substantial unusable output and leave too little room to retry recovery. The rollback correctly refuses to rename the databases when dumping fails, but that refusal does not restore the consumed disk space.

**Evidence strength:** source-confirmed control-flow and resource-management omission. The normal backup and recovery-copy paths explicitly perform capacity checks; the rollback path does not. No real disk was filled and no production server failure or corruption was induced. This finding establishes a missing guard and retained-output behavior, rather than claiming that every full-disk event will corrupt a database.

**Why MEDIUM:** low available space and sizable databases make this a plausible recovery failure, particularly after an upgrade has already created several copies. Retained old and new database folders remain available, and freeing space permits recovery. No irreversible data-loss outcome was demonstrated.

**Recommended correction:** estimate peak output for the full dump, user dump, and compatibility copy, including BLOB expansion and an explicit reserve. Refuse before dumping if capacity is unknown or insufficient. Recheck capacity between phases and preserve a running server's reserve during long writes. Use temporary filenames and remove incomplete outputs on failure; retain completed useful dumps and identify them clearly. Reduce peak storage where practical, and give conversion failures the same actionable “nothing was rolled back” context as dump failures.

**Acceptance checks:** inject low and unknown free-space results and confirm refusal before starting the first dump. Cover sufficient room for the first dump but insufficient room for later phases. Inject write failure during both dumping and conversion: incomplete output must be cleaned up, completed recovery data must remain identifiable, the database folders must remain unchanged, and a retry must not silently accumulate abandoned partial dumps. Verify peak accounting includes simultaneous input and output during conversion.

**Immediate mitigation:** before requesting dump-before-rollback, reserve space for the full dump plus two user-database dumps and a server operating margin. If an attempt fails, inspect its specific `reports/mariadb-rollback-*` directory and distinguish complete recovery dumps from incomplete files before retrying.

## Review coverage and existing protections

Source inspection sampled backup scope and export handling, manifest verification, component switch ordering, retained folders and journals, MariaDB manual rollback/finalization, full-upgrade stop/snapshot/promote/recovery ordering, filesystem identity and operation locks, health target generation and redirect handling, local configuration snapshots, desktop permissions and settings, CI, and packaging safeguards. The historical PowerShell archive outside `xampp-migrate` was excluded from the shipped-app scope.

Useful protections present in the reviewed source include verified incoming component copies, retained original folders, journal-based recovery, separation of production and work paths, cold MariaDB data copying with the original retained, and explicit finalization/deletion authorization. The existing working-tree corrections preserve explicit health requirements, bind named hosts to their configured endpoints, retain Host routing through relative redirects, and reject unreadable or malformed health-probe files in operational capture paths. Their regression coverage passed in this audit's filtered workspace run.

These observations do not eliminate the two recovery-output findings above. No application-source fixes, installer rebuilds, or live XAMPP configuration, database, service, or certificate changes were made by this audit. Added files are this report and disposable evidence under `.local-work`; the UI production build regenerated `dist`.

## Automated verification

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | **1,020 passed, 5 failed, 15 ignored** in the core library; Cargo stopped before the remaining suites. |
| Workspace rerun excluding the five failing test names below | **1,130 passed, 0 failed, 22 ignored, 19 filtered** across test binaries. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | TypeScript check and Vite production build passed. |
| `npm run test:ui` | All Playwright UI smoke checks passed. The suite mocks Tauri IPC and does not perform real component swaps. |
| Third-party notices check | Passed: 334 components, 213 license texts current. |
| Packaging regression script | Passed with process-scoped `-ExecutionPolicy Bypass`; the initial invocation was blocked by PowerShell script execution policy. Expected negative-test diagnostics appeared. |
| Release artifact consistency | All five files matched the byte sizes and SHA-256 values in `release-hashes.json`. |
| Recovery export ACL reproduction | Confirmed inherited broad access; normal-backup control excluded it. |

The five unfiltered Rust failures were:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: process-identity assertion failed.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: PowerShell service enumeration failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: private test certificate-store access denied.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener lookup failed; the implementation conservatively treated the port as occupied.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.

These match the restricted-environment failures recorded in the preceding audit. They remain validation limitations, rather than newly established production defects. The filtered result is **not** a clean full release-gate pass. Ignored tests and skipped names remain outside that result.

No refreshed dependency-advisory scan was performed, so this report makes no claim that current dependencies are free of known advisories. The existing release manifest records source commit `3009c9be2f63e03d099b7622a92486eb1cb66e87`, rather than the reviewed HEAD and its working-tree fixes. Matching artifact hashes establish consistency with that manifest; they do not establish delivery of the current source. MSI extraction and a release rebuild were not performed.

## Retained evidence

- [ACL reproduction harness](../.local-work/audit-pass25/src/main.rs), [manifest](../.local-work/audit-pass25/Cargo.toml), [execution log](../.local-work/audit-pass25-acl.log), and [ACL results](../.local-work/audit-pass25-acl-results.json).
- Logs under `.local-work`: `audit-pass25-rust.log`, `audit-pass25-rust-filtered.log`, `audit-pass25-clippy.log`, `audit-pass25-build.log`, `audit-pass25-ui.log`, and `audit-pass25-packaging.log`.

The harness uses synthetic SQL only. Its fixture's inherited Builtin Users rule was intentionally added inside the audit directory to make the permission difference observable. Re-running the harness uses the repository's shared build directory:

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target'
cargo run --manifest-path .local-work/audit-pass25/Cargo.toml --offline
```

## Remediation and follow-up verification

Both findings are corrected in the working source:

- **M1:** [recovery output helpers](../src/recovery_output.rs) create a new directory for each attempt and apply the existing owner/Administrators/SYSTEM permission restriction before database content is written. Both recovery-copy exports and MariaDB rollback dumps use this helper. Random suffixes prevent attempts in the same second from sharing a directory or reusing a prior output file's permissions. The callers retain their existing timestamp conventions. Rollback temporary files and compatibility copies also receive private file permissions. Failure to establish permissions stops the operation. As with normal backups, filesystems without ACL support cannot provide that access restriction.
- **M2:** MariaDB rollback estimates three simultaneous SQL outputs from twice the measured data-folder size, with a 1 GiB operating reserve. Unknown or insufficient capacity refuses before dumping. A second gate uses the actual full-dump size and initial estimate before the user dump, and conversion checks its own additional space. The dump streams through a writer that bounds individual writes, enforces an initial byte budget, and rechecks available capacity during output. It retains the database-tool timeout and supports cancellation while dumping. A worker failure stops and waits for the child process. Only complete dumps are published, using an atomic replacement after flushing and syncing the temporary file. Normal error and cancellation paths remove incomplete temporary files; completed full and user dumps remain available when a later phase fails, and the error identifies their directory. Cleanup failures are recorded in diagnostics. An abrupt process termination can leave a clearly named `.partial` file; it is not published as a complete SQL dump.

Compatibility conversion retains the existing SQL lexer and its handling of literal data, executable comments, non-UTF-8 bytes, collations, and the sandbox header. The component swap, service actions, journal transitions, and rollback data-folder renames were not changed by these fixes. [Operator guidance](OPERATOR.md#getting-data-back-after-a-rollback) now explains the output locations, privacy policy, space requirements, and retained files on failure.

Regression coverage in [recovery_output.rs](../src/recovery_output.rs) and [MariaDB switch tests](../src/mariadb_update/switch_tests.rs) verifies:

- An explicitly broad Builtin Users parent ACL does not reach either recovery-output directory, private temporary files, published output, or ordinary files created inside the protected directory. The operator can still read the outputs.
- Unknown, insufficient, and overflowing capacity calculations fail. The reserve boundary passes at the required capacity.
- A depleted write budget, newly insufficient space, and unreadable space stop writes; incomplete temporary files disappear while an existing completed destination remains unchanged.
- Successful output is published whole, and multiple attempts get distinct directories.
- Synthetic dump subprocess success, nonzero exit, truncated SQL, timeout, cancellation, and writer failure take the expected paths. Timeout and writer failure return promptly instead of leaving the dumper running through its full timeout.
- A locked compatibility destination causes publication to fail while preserving both the completed source SQL and the earlier completed destination; the new temporary file is removed.

| Follow-up check | Result |
| --- | --- |
| Dedicated recovery-output tests on final source | **4 passed**, zero failed, including native Windows ACL checks. |
| MariaDB switch/rollback/finalization suite on final source | **45 passed**, zero failed, including the subprocess and locked-output tests and existing SQL compatibility cases. |
| Workspace rerun excluding the same five environment-limited test names | **1,138 passed, zero failed, 22 ignored, 19 filtered** across test binaries. |
| Initial unfiltered workspace run during remediation | **1,026 passed, the same 5 environment-limited failures, 15 ignored** in the core library. Later regression additions are covered by the filtered and focused results above. |
| Workspace Clippy, all targets, warnings denied | Passed. |
| TypeScript check and Vite production build | Passed. |
| Playwright UI smoke suite | All checks passed; Tauri IPC remains mocked by this suite. |
| Diff whitespace check | Passed. |

The filtered run is not an unqualified full-gate pass. No new failure was observed in the executed checks; that is regression evidence, not a guarantee that all defects have been excluded. The five pre-existing restricted-environment failures remain as described above. Focused tests were also rerun after the final timestamp-preservation adjustment.

Follow-up logs under `.local-work`: `pass25-fix-output-tests.log`, `pass25-fix-switch-tests.log`, `pass25-fix-dump-tests.log`, `pass25-fix-rust.log`, `pass25-fix-rust-filtered.log`, `pass25-fix-clippy.log`, `pass25-fix-build.log`, and `pass25-fix-ui.log`.

The original disposable ACL harness retains the pre-fix directory-creation sequence as historical reproduction evidence; it does not represent the corrected export entry point. Permanent tests exercise the new helper and output writer. Existing recovery files are not retroactively restricted or deleted; the operator guidance calls that out. Release artifacts, the manifest, and live XAMPP services, configuration, and databases were not changed during remediation.
