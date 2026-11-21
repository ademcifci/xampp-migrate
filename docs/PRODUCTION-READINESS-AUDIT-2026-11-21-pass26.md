# Production readiness audit — pass 26

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows desktop app and CLI  
Reviewed HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Review target: the current working tree, including its existing uncommitted health and recovery-output fixes.

**Current status:** M1 is corrected in the working source. Following clarification of the intended personal, owner-admin use case, its severity was reassessed as **LOW**, rather than MEDIUM. There are no remaining open findings from this report in the working source. Existing release installers have not been rebuilt. The original audit assessment and reproduction below are retained as history.

## Assessment before remediation

**One open MEDIUM issue was confirmed: phpMyAdmin preparation can make private configuration secrets readable by other local accounts.** No CRITICAL or HIGH issue was established in the reviewed paths. Correct this permission gap before treating preparation artifacts as having the same privacy protection as normal backups and recovery SQL.

| Severity | Open findings |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 1 |
| LOW | 0 |

This is a sampled source audit with automated checks and a focused native filesystem reproduction. Passing checks do not establish correctness of every configuration or certify the existing release binaries.

## Use case and severity

The operator owns the machine, has unrestricted access, and intentionally replaces part or all of its XAMPP stack. Elevation, executing installed tools, reading configuration, stopping services, and explicitly approved replacement or deletion are expected capabilities. Those capabilities are not vulnerabilities by themselves. An attacker who already controls the operator's account or has administrator access is outside this assessment's threat model.

The priorities are preserving application data, recoverability, avoiding unintended downtime, reliable checks, and avoiding unnecessary exposure to other ordinary accounts.

- **CRITICAL:** a credible intended workflow can cause substantial irreversible data loss or comparable impact.
- **HIGH:** a plausible workflow threatens substantial data or sustained availability with inadequate recovery.
- **MEDIUM:** a material conditional operational, confidentiality, or safety-control defect with practical mitigation or recovery available.
- **LOW:** a bounded usability, diagnostic, or documentation defect.

[Accepted risks](ACCEPTED-RISKS.md) were respected. First-use XAMPP pinning, the intentionally hidden update checker, unsigned releases, documented live-export consistency limits, and explicitly acknowledged rollback loss of later writes are not new findings.

## M1 — MEDIUM: phpMyAdmin preparation broadens access to configuration credentials

**Status:** corrected after this audit; reassessed LOW for the intended use case. The evidence and original MEDIUM classification below describe the pre-fix source.

**Affected code:** [phpMyAdmin preparation](../src/phpmyadmin_update/prepare.rs), `build`, especially lines 368, 485–491, 542, and 603. The relevant shared writer is [safety_io.rs](../src/safety_io.rs), `atomic_write` / `atomic_write_with`, lines 206–207 and 395–420.

**Trigger:** the operator uses an NTFS work folder with inherited read access for other Windows users and prepares a phpMyAdmin update. The installed `config.inc.php` contains credentials or a cookie secret. The installed file can have restricted permissions; the preparation does not preserve that restriction when writing its content to these outputs.

The preparation creates its work subdirectories with ordinary inherited permissions. It then:

1. Writes the resulting configuration into the scratch tree with `std::fs::write`, later publishing that tree as the prepared version.
2. When any of the cookie-secret, cookie-auth, or retired-settings fixes is selected, writes the complete original configuration to `phpmyadmin-prepared/phpMyAdmin-<version>.config-original.php` using ordinary `atomic_write`.

Neither path creates a private destination directory or uses the private-file writer. `artifact::work_path` constrains where these paths resolve; it does not restrict their access permissions. The original-configuration backup is outside the scratch tree, so scratch cleanup does not remove it.

**Impact:** another ordinary Windows account with access to the work folder can read copied database passwords, control-user credentials, or cookie secrets. Selecting the cookie-auth fix clears the prepared login credentials, but the separate original-configuration backup still contains them. Rotating the prepared cookie secret likewise leaves the old value in that backup. The exposure exists during preparation, before any production switch is approved.

This is an additional exposure beyond the operator's intended access. It is not a claim that all machines have other accounts, that all work folders are broadly readable, or that every configuration contains a database password.

### Reproduction and evidence strength

A disposable fixture inside `.local-work/audit-pass26/fixture` was given an inheritable Builtin Users read rule (`S-1-5-32-545`). The harness created a synthetic `config.inc.php` with `atomic_write_private`, read its bytes, then used the same writers and destination layout as the preparation code. Only a synthetic password was used; no real XAMPP configuration, database, or service was accessed.

| File | Builtin Users read rule present? | DACL inheritance protected? |
| --- | --- | --- |
| Synthetic source written with `atomic_write_private` | No | Yes |
| Original-config backup written with the actual `atomic_write` helper | **Yes** | No |
| Prepared config written with `std::fs::write` | **Yes** | No |
| Control copy written with `atomic_write_private` | No | Yes |

The broad-access outputs also inherited Authenticated Users access in this fixture. Their contents matched the synthetic private source. The test establishes actual NTFS permissions for the affected writing operations; the connection to preparation is established by source tracing. It does not claim a complete `prepare` run or a login as another account.

Retained evidence: [harness](../.local-work/audit-pass26/src/main.rs), [Cargo manifest](../.local-work/audit-pass26/Cargo.toml), [execution log](../.local-work/audit-pass26-repro.log), and [ACL results](../.local-work/audit-pass26-acl-results.json). The harness also probes the generic production-snapshot helper; that auxiliary observation is not counted as a separate finding or as a phpMyAdmin call path.

**Why MEDIUM:** exploitation requires a broadly accessible work folder, sensitive configuration content, and another account able to read it. Private work storage mitigates the issue. No remote exploit or irreversible data-loss path was demonstrated.

**Recommended correction:** protect configuration-bearing preparation directories before writing any secrets, and use private atomic writes for the original-config backup and prepared configuration. Account for existing preparation directories and existing output files; securing only newly created parents is insufficient for old broadly accessible files. Fail before writing secrets if the required permissions cannot be established. Keep the eventual deployed configuration readable by the intended Apache service identity when applying the update.

**Acceptance checks:** use a private synthetic installed configuration and a work parent with inherited Builtin Users read access. Exercise preparation with no fixes and each optional fix. Verify original backups, scratch files, published prepared configs, and interrupted/failed outputs exclude unrelated accounts. Include pre-existing broad outputs and a permission-setting failure. Confirm the operator and the intended service can still complete validation and the switch.

**Immediate mitigation:** choose a work folder private to the operator, Administrators, and SYSTEM, and review permissions on existing `phpmyadmin-prepared` contents. Changing credentials in the prepared configuration does not remove secrets from earlier backups.

## Review coverage

Source inspection sampled the following areas, supported by the repository's existing regression suites:

| Area | Checks considered |
| --- | --- |
| Full upgrade and cutover wizard | Service-stop and promotion ordering, journals, component-update conflicts, retained recovery state, health capture and comparison |
| PHP update | Incoming copy verification, configuration changes, rollback, finalization, health integration |
| MariaDB update | Data-copy and swap flow, rollback dump selection, private recovery output, capacity reserve, partial-file cleanup and publication |
| phpMyAdmin update | Preparation provenance, configuration transformations, validation gates, incoming copy, rollback and finalization |
| Backup and recovery | Backup privacy, export capacity checks, verification, recovery-copy output and retention |
| Shared safeguards | Path separation, operation ownership, cross-work-folder install registry, durable writes and snapshots |
| Local domains and HTTPS | Configuration transactions, pending recovery, hosts handling, certificate and private-key protections |
| Desktop and distribution | Settings persistence and cleared production opt-ins, elevation handoff, CSP/capabilities, UI smoke coverage, notices and packaging regressions |

The health and recovery-output defects described in preceding reports have corrections and regression coverage in the reviewed tree. Those corrected findings are not repeated as open issues here. The newly found configuration-copy issue is a different output path from the corrected recovery SQL exports.

## Validation

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | **Not a clean pass:** core library reached 1,028 passed, 5 failed, 15 ignored; Cargo stopped before the remaining workspace suites |
| Workspace tests excluding the five environment-sensitive failures | **1,137 passed**, zero failed, 22 ignored, 5 explicitly excluded; an additional nested child-test invocation passed |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed |
| `npm.cmd run build` | TypeScript check and Vite build passed |
| `npm.cmd run test:ui` | Passed; all UI smoke checks completed, exit code 0 |
| `node scripts/third-party-notices.mjs --check` | Passed; notices current for 334 components and 213 license texts |
| Packaging regression script | Passed with process-scoped `-ExecutionPolicy Bypass`; expected failure fixtures emitted diagnostics |
| Synthetic configuration ACL reproduction | Confirmed permission broadening; private controls excluded broad access |
| Existing release files against `release-hashes.json` | All five files matched the manifest's sizes and SHA-256 hashes |

The five unfiltered Rust failures were:

- `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: process-identity assertion failed.
- `discover::tests::the_service_manager_fallback_agrees_with_cim`: PowerShell service enumeration failed.
- `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: private test certificate-store access denied.
- `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener lookup failed; the implementation treated the port as occupied.
- `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process enumeration failed.

These match the restricted-environment failures recorded previously. They limit validation and are not, by themselves, established application defects. The nested process-lock test launches a child filtered to one test, which accounts for another 14 filtered entries in its own result line; those are not 14 additional exclusions from the parent suite. The filtered pass is not a successful unfiltered release gate.

Rust, lint, packaging and reproduction logs are retained under `.local-work/audit-pass26-*`. No refreshed dependency-advisory scan was performed, so this report makes no claim about current advisory status.

The release manifest identifies commit `3009c9be2f63e03d099b7622a92486eb1cb66e87`, not the reviewed HEAD and working-tree corrections. Matching hashes establish consistency with that manifest, not delivery of the reviewed source. No release rebuild or MSI extraction was performed.

Application implementation files and existing user changes were left untouched. Audit fixtures contain synthetic data only; normal build/test outputs were regenerated.

## Remediation and follow-up verification

The audit's original no-implementation-change statement above applies to the audit phase. At the owner's subsequent request, [preparation](../src/phpmyadmin_update/prepare.rs) now:

- Restricts the preparation parent directory before creating new secret-bearing outputs.
- Restricts existing original-config backups and prepared configs for the selected version, including explicit broad file permissions, even when no optional fix is selected.
- Restricts the scratch tree after copying the vendor archive and before carrying over custom files or configuration.
- Uses private atomic writes for both the original-config backup and the resulting prepared configuration. Temporary files are restricted before content is written.
- Refuses the preparation if establishing the required protection fails. Existing behavior for directory permissions on filesystems without ACL support is retained; such storage cannot provide account-level isolation.

The production configuration and its permissions are not rewritten during preparation. Native Windows regression coverage in [prepare_tests.rs](../src/phpmyadmin_update/prepare_tests.rs) exercises actual `build` calls, rather than only reproducing its writers:

- No optional fixes, cookie-secret regeneration, cookie-auth conversion, and retired-setting handling all produce private configuration outputs beneath a broadly readable parent.
- Existing configs and backups with explicit Builtin Users read access are secured even when a later preparation phase fails. Their contents remain intact and the failed scratch tree is removed.
- A blocked preparation directory refuses before copying secrets.
- Source configuration bytes and permissions remain unchanged, and prepared-file inventories still verify.
- The switch's shared incoming copier uses destination inheritance rather than transplanting the private work-file DACL. This checks that work-file restrictions do not replace the install directory's inherited runtime access policy; it does not claim a live service run under every custom identity.

All 104 phpMyAdmin unit tests passed, with eight explicitly ignored tests. Focused preparation coverage passed 11 tests, with two download-dependent tests ignored. The final workspace run passed 1,140 tests plus the nested child-test invocation, with 22 ignored and the same five environment-sensitive tests excluded. Workspace Clippy passed with warnings denied; formatting and diff-whitespace checks passed for the changed Rust files. Final workspace and lint results are recorded in `.local-work/pass26-fix-workspace.log` and `.local-work/pass26-fix-clippy.log`.

The fix secures outputs when preparation is run. It does not proactively scan unrelated historical work folders or revoke credentials that may already have been copied. Existing user changes elsewhere in the working tree were preserved.
