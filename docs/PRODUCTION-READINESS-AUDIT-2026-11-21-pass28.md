# Production readiness audit — pass 28

Date: 2026-11-21 (Australia/Sydney)  
Application: XAMPP Toolbox 2.0.22, Windows CLI and desktop app  
Repository HEAD: `8d82bdf74619db0c36697720c7e7a814049d45b1`  
Review target: the current working source, including the existing uncommitted fixes and new source files. Existing release binaries and installers were not rebuilt or certified by this review.

## Assessment

**No additional actionable production-readiness finding was established in the reviewed paths.** The recent health-target, phpMyAdmin preparation-permission, and SQL-output corrections are present in the working source. Findings already corrected are not counted as open issues.

| Severity | Confirmed open findings in this review |
| --- | ---: |
| CRITICAL | 0 |
| HIGH | 0 |
| MEDIUM | 0 |
| LOW | 0 |

This is a sampled source and automated-test assessment. Zero confirmed findings does not establish that every configuration, interruption sequence, or previously built artifact is correct. There is no new remediation item from this pass.

## Operating context and severity

The intended operator owns the machine, has unrestricted access to it, and deliberately updates part or all of its XAMPP stack. Administrator elevation, execution of installed XAMPP tools, database access, service control, filesystem replacement, and expressly selected cleanup are expected functionality. An attacker already controlling that account or holding administrator rights is outside this assessment.

The review prioritizes preservation of data, recoverability after failure, unintended downtime, and the accuracy of preparation and health results.

| Severity | Meaning in this context |
| --- | --- |
| CRITICAL | A credible intended workflow can cause substantial irreversible data loss or comparable damage. |
| HIGH | A plausible workflow threatens substantial data or sustained availability with inadequate recovery. |
| MEDIUM | A material, conditional operational or safety-control defect with practical mitigation or recovery available. |
| LOW | A bounded usability, diagnostic, documentation, or incidental confidentiality defect. |

[Accepted risks](ACCEPTED-RISKS.md) were respected. First-use XAMPP pinning, the intentionally hidden update checker, unsigned releases, and documented choices concerning live-backup consistency and rollback of later writes were not repackaged as new findings.

## Review coverage and evidence

| Area | Sources examined and assessment |
| --- | --- |
| Full upgrade and interruption recovery | [Automatic cutover](../src/autopilot/cutover.rs), [wizard steps](../src/cutover_wizard/steps.rs), and [work-folder guards](../src/work_root_guard.rs). Reviewed ordering, recovery handoff, promote-space checks, retained-component refusal, and the incomplete-promote marker written before production is renamed. No new defect established in these sampled paths. |
| Component switch, rollback, and finalize | [PHP](../src/php_update/switch.rs), [MariaDB](../src/mariadb_update/switch.rs), [phpMyAdmin](../src/phpmyadmin_update/switch.rs), and [shared mechanics](../src/component_swap.rs). Reviewed journal transitions, retained copies, source identity, automatic rollback, and cleanup ordering. The reviewed finalize paths check the finished state before closing recovery records and deleting selected copies. |
| Database shutdown and cold copy | [Shutdown evidence](../src/mariadb_update/shutdown.rs), MariaDB switch, and [file inventories](../src/file_inventory.rs). Reviewed slow-shutdown setup, new log evidence, stopped-data copying, and verification before replacing the live component. No new actionable finding established. |
| Backup, verification, and recovery export | [Backup](../src/backup.rs), [verification](../src/verify.rs), [recovery copy](../src/recovery_copy.rs), [shared dump runner](../src/jobs.rs), [bounded output](../src/recovery_output.rs), and [disk helpers](../src/disk.rs). Reviewed partial failure handling, replacement of existing exports, completeness checks, capacity enforcement, and preservation of earlier completed output. The shared runner now routes normal backups and recovery-copy exports through the bounded writer, closing the earlier pass-27 gap. |
| Health checks | [Health implementation](../src/health.rs), [virtual-host target construction](../src/health/vhosts.rs), and [regressions](../tests/health_target_regressions.rs). Reviewed configured-probe precedence, retained content requirements, endpoint/protocol selection, include expansion, redirects, bounded body reads, PHP error detection, and propagation of unreadable probe configuration. No additional defect established within the documented bounded-discovery behavior. |
| Preparation privacy | [phpMyAdmin preparation](../src/phpmyadmin_update/prepare.rs) and its existing permission regressions. Reviewed the current private configuration-output handling. The corrected permission behavior is present and the corresponding tests passed. |
| Local HTTPS and domains | [HTTPS](../src/local_https/mod.rs), [sites](../src/local_sites/mod.rs), [generated site configuration](../src/local_sites/conf.rs), [configuration transactions](../src/local_config.rs), and [production snapshots](../src/production_backup.rs). Reviewed install/state association, baseline requirements, rollback snapshots, restart recovery, private-key handling, and local-only route generation. No new actionable finding established in the sampled branches. |
| Paths, archives, and subprocesses | [Path and atomic-write helpers](../src/safety_io.rs), [htdocs links](../src/htdocs_links.rs), [archive extraction](../src/stage.rs), [client endpoint configuration](../src/production_endpoints.rs), [local HTTP policy](../src/local_http.rs), and [subprocess helpers](../src/platform.rs). Reviewed containment, link handling, archive-name validation, password defaults files, proxy bypass for local checks, timeouts, and dump-child cleanup. |
| Desktop and packaging | [Settings persistence](../src-tauri/src/settings_store.rs), [desktop state](../src-tauri/src/state.rs), Tauri security/capability configuration, [diagnostics](../src/diagnostics.rs), [release guards](../scripts/release-guards.ps1), and the [Inno wrapper](../installer/xampp-toolbox.iss). Reviewed persisted production opt-ins, settings recovery, bounded/redacted diagnostics, clean-tree provenance, MSI payload comparison, and installer failure handling. Packaging regression checks passed. |

These entries describe the code paths sampled, not exhaustive approval of each module.

## Verification performed

Checks were run against the existing working tree. Application source was not changed by this audit. Build outputs and audit logs were generated locally.

| Check | Result |
| --- | --- |
| `cargo test --workspace --offline` | **Failed:** library phase had 1,033 passed, 5 failed, 15 ignored. Cargo stopped before subsequent test binaries. The five failures are listed below. |
| Workspace tests with those five named tests excluded using `--skip` | **Passed:** 1,142 top-level test cases passed; 22 ignored; 5 excluded. A nested subprocess helper also prints a one-test result and is not counted again. |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | Passed. |
| `npm run build` | Passed: TypeScript check and Vite production build. |
| `node scripts/third-party-notices.mjs --check` | Passed: notices current for 334 components and 213 license texts. |
| Packaging regression | Passed with process-local PowerShell execution-policy bypass. Tests covered provenance, dirty-tree refusal, MSI payload comparison, and Inno failure/stale-output handling. |
| `npm run test:ui` | Passed: all UI smoke checks completed successfully. |

The five failures in the initial Rust run were:

1. `apache_smoke::tests::a_start_that_fails_after_the_spawn_leaves_no_process_behind`: process-identity assertion for the synthetic `ping.exe` child failed.
2. `discover::tests::the_service_manager_fallback_agrees_with_cim`: PowerShell `Get-CimInstance Win32_Service` failed.
3. `local_https::store::tests::adds_finds_and_removes_in_a_private_store`: access denied opening the private test certificate store.
4. `ports::tests::a_listener_on_any_address_holds_the_port_and_is_named`: listener/process lookup failed.
5. `recovery_copy::tests::tables_kept_outside_the_data_folder_are_never_copied_or_started`: PowerShell process listing failed.

These reproduce the environment-dependent failures documented in pass 27. They remain unverified here and are not represented as passes. Given the restricted execution environment and the intended unrestricted-owner deployment, they are not independently established application defects. The 22 ignored cases also remain unverified.

Logs are in the sibling `xampp-migrate-scratch` folder:

- `audit-pass28-rust.log`
- `audit-pass28-rust-filtered.log`
- `audit-pass28-clippy.log`
- `audit-pass28-packaging.log`
- `audit-pass28-ui.log`

## Assessment boundaries

This pass did not mutate the live XAMPP installation or deliberately exhaust disk capacity. Existing synthetic regressions exercised output limits and cleanup without a full-disk experiment. Existing source changes and previous reports were preserved.

Dependency advisory databases were not refreshed and no fresh `cargo audit` or `npm audit` result is claimed. License-notice verification is a separate check and does not establish advisory clearance. Source-level conclusions do not certify the contents of already-built release artifacts.
