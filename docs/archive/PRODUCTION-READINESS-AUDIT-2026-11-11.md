# Production readiness audit — 11 November 2026

## Verdict

**Not ready for unrestricted production use across all advertised modes.** This review found **8 issues: 0 CRITICAL, 4 HIGH, 3 MEDIUM and 1 LOW**. Five defects were reproduced through the current library using disposable files; one additional defect was traced through its mutation path. The remaining two are release assurance gaps.

The existing automated gate passes. That is useful evidence, but it does not catch the reproduced failures in backup verification, promotion configuration, test-instance isolation, corruption classification and content drift.

Reviewed application: **XAMPP Toolbox 1.0.3**, repository HEAD **b327b6e**, with the application changes in **2e45e31**. The worktree was clean at the start. Application source, settings, production databases, services, system hosts and system trust stores were not changed by this audit. The test suite used its private test certificate store. No subagents were used.

## Remediation status (updated 2026-11-11, later the same day)

The findings below are the audit as written and are not edited. This table records what has been done since. Everything was verified with the local library tests, clippy and, for UI changes, the UI build and Playwright smoke; no vendor or VM run has been done (see PR-07).

| ID | Status | What changed | Still open |
| --- | --- | --- | --- |
| PR-01 | Fixed for routine and explicit checks | `verify-cache.json` (version 2) records each backed-up file's path, size and mtime at a full verification. Routine checks (`verify_backup`, `backup_still_verified`) quick-check against it and re-hash files whose metadata changed. `verify_backup_full` and the CLI/GUI Verify hash everything. Reports carry `check_kind` and `last_full_verification`; the UI states which check ran. | Use-time verification is done for the two paths that consume backup content: the test-database import hashes each SQL dump as the client reads it and drops the partial import on a mismatch (`test_db.rs`, `HashingReader`); a WordPress test site copied from `files/htdocs` is checked against `file-inventory.json` (`FileInventory::verify_copy_of`) and removed and skipped on a mismatch. The tablespace re-import already uses `copy_verified` plus `CHECK TABLE`. There is no general "restore a backup" command to cover. A site copy is not checked when the inventory is tiered (schema 2) or absent. The CLI `verify` default is now slow on a large install (`--quick` opts out). |
| PR-02 | Fixed | `to_production_config` rewrites quoted stock `/xampp/...` filesystem paths to the production root, URL uses such as `Alias /xampp` are kept, and the promotion guard rejects unresolved ones. | Real Apache startup on a promoted tree (VM). |
| PR-03 | Fixed (core, CLI, GUI) | Repair verifies the listener's executable and the server's own `@@datadir`/`@@port` before launching, re-reading the listener. Mismatch always refuses; an inconclusive result refuses unless overridden (`--allow-unverified-server`, GUI "Repair anyway"). | Short window between the last check and `mysqlcheck`'s own connection. Not exercised against two live servers (VM). |
| PR-04 | Fixed (reject) | Test-instance creation refuses external `DocumentRoot`, `Alias`/`ScriptAlias`/`AliasMatch`, logs, `LoadModule`/`LoadFile`, `PHPIniDir` and PHP path `php_value`s, no-drive-letter paths and piped logs, in `httpd.conf` and includes. The copy's `php.ini` gets the PHP-prepare test overrides. | No server started; a request through a real copy is a VM check. |
| PR-05 | Fixed | Candidates come only from failed export records with a real error-1932 code, never from verification text. | None known. |
| PR-06 | **Fixed** | Decision recorded: fingerprint folder contents (recursive inventory) so review is invalidated by changes under summarized folders. | `config_diff.rs`: `ConfigDifferences.folder_fingerprints` holds a recursive SHA-256 inventory of each folder listed whole; `content_added_since` re-fingerprints, so add/change/delete under one invalidates review. Reports from older builds lack fingerprints and need a fresh Assembly preview. Regression: `changes_under_a_summarized_folder_invalidate_review`. |
| PR-07 | **Open** | Manual: disposable-VM matrix with reports. | Not started. |
| PR-08 | **Fixed** | Add npm and cargo audit steps to `scripts\check.ps1` (or require a recorded audit for the release commit). | `scripts\check.ps1` now runs `npm audit --audit-level=moderate` and `cargo audit --target-os windows --target-arch x86_64` (same as the CI job); `-SkipAudit` is for offline iteration only. Both pass today (cargo-audit reports 6 allowed warnings, no vulnerabilities). |

`audit-2026-11-11/reproduce.rs` asserts the defects and now fails at the first fixed one; only the PR-06 probe still reproduces. Keep it as historical evidence, or turn the probes into regressions when PR-06 lands.

## Context and severity

The operator owns the machine and has unrestricted access. Running tools, selecting paths, stopping services, elevating, installing certificates and deliberately replacing software are legitimate capabilities. This audit does not require a multiuser/SaaS permission model, resistance to a malicious administrator, code signing against the project's stated decision, or support for every portable/custom installation.

The relevant safety boundary is whether an authorized action operates on the intended install, preserves recoverable data, keeps tests away from live resources, and reports what it actually verified.

- **CRITICAL:** demonstrated, plausible ordinary-use loss of the only recoverable production data, or equivalent broad compromise, without a meaningful operator safeguard.
- **HIGH:** wrong-target mutation, unsafe rehearsal, broken backup assurance, or a substantial outage risk in an advertised workflow. A retained copy or conditional trigger can prevent a Critical ranking.
- **MEDIUM:** bounded correctness/preservation gaps or missing qualification whose impact needs additional conditions or operator action.
- **LOW:** release/process improvements without an established immediate production failure.

No Critical finding is asserted. The absence of a finding at that level is not proof that all crash/vendor combinations are safe.

## Ranked findings

| ID | Severity | Issue | Evidence |
| --- | --- | --- | --- |
| PR-01 | HIGH | Cached backup verification accepts truncated site files | Reproduced |
| PR-02 | HIGH | Promotion retains stock `/xampp/...` filesystem paths and its guard accepts them | Reproduced |
| PR-03 | HIGH | Corrupt-database repair does not establish the identity of the server receiving repair commands | Source-confirmed path; vendor effect not exercised |
| PR-04 | HIGH | PHP test instances retain external live aliases, log paths and PHP bootstrap files | Reproduced configuration/marker acceptance; no server started |
| PR-05 | MEDIUM | Any `1932` substring can turn an export-integrity failure into a corrupt-database candidate | Reproduced |
| PR-06 | MEDIUM | New content inside an already reported missing folder escapes the preview drift guard | Reproduced |
| PR-07 | MEDIUM | Current release lacks completed vendor/VM qualification evidence | Repository qualification gap |
| PR-08 | LOW | Dependency and CI checks are manual and are outside the required local release gate | Source-confirmed process gap |

### PR-01 — HIGH: cached verification stops checking the backed-up file contents

**Code:** [src/verify.rs](../../src/verify.rs), `cache_matches` at line 43, `backup_still_verified` at line 79, cache acceptance in `verify_backup` at lines 323–330, and `recheck_copied_files` at line 422. Consumers include [src/cutover.rs](../../src/cutover.rs):284, [src/stage.rs](../../src/stage.rs):93 and [src/autopilot/executor.rs](../../src/autopilot/executor.rs):658.

After a successful verification, `verify-cache.json` fingerprints the manifest and inventory JSON. Subsequent checks recount files/directories, but do not compare the backed-up files' sizes or hashes with that inventory when the cache matches. A truncated or changed file leaves both JSON fingerprints and the counts unchanged. Even an explicit Verify can therefore report success on the damaged backup.

**Reproduction:** create and verify an inventory-backed full-install fixture with a valid SQL export; truncate `files/sample.txt` to zero bytes; verify again. The inventory's own `verify` rejects the changed file, while the public backup APIs return:

```text
VERIFY AFTER TRUNCATING BACKED-UP SITE FILE: COMPLETE BACKUP VERIFIED
TRUNCATED BACKUP ACCEPTED FOR UPGRADE: true
TRUNCATED BACKUP STILL VERIFIED: true
```

This needs no hostile user: an interrupted edit, accidental overwrite or storage corruption suffices. A tool that relies on the backup can proceed with broken file recovery evidence. SQL export hashes are still checked; this finding concerns `files/`, including site/configuration content. Live htdocs resynchronization and retained production copies reduce immediate data-loss likelihood, so this is High rather than a claim of inevitable irreversible loss.

**Correction (clarified after performance review):** distinguish a quick check from a fresh full verification. This finding does **not** require rehashing every file on every resume, screen change or routine eligibility check. Reading a large install in full can take hours, especially with many small files. For the trusted machine-owner use case, an incremental check is an acceptable routine policy, provided its evidence and limits are described honestly:

- **Quick check:** compare the actual file paths, sizes and modification times against metadata recorded at the last successful full verification. Rehash files whose metadata changed, and refuse missing, unreadable or mismatched content. Report "unchanged since verification" with the verification date, rather than claiming a fresh full hash verification. File counts alone remain insufficient.
- **Full verification:** provide an explicit action that reads and hashes every file against the inventory. Use it when fresh cryptographic integrity evidence is required; routine resumes can reuse the qualified quick-check result instead.
- **Restore/use:** where practical, verify the actual backup content as it is read for restoration or consumption, avoiding a separate full reading pass. Ensure a mismatch cannot leave an unverified partial restore accepted as successful.

A quick check cannot reliably detect same-size corruption when modification timestamps are unchanged. That residual limit is acceptable for routine checks under this use case if clearly disclosed; fresh full verification must still detect it. Before destructive operations, define which backup content the operation relies on and what verification evidence it requires. Do not present cached metadata checks as fresh cryptographic proof of the entire backup.

**Required regressions:** after initial verification, truncate a file, remove/replace a path while keeping counts constant, and change same-sized bytes with a changed timestamp. Quick checks and routine eligibility checks must detect those changes and refuse missing/unreadable/mismatched content. Separately change same-sized bytes while preserving the timestamp: full verification and verification during consumption must reject the mismatch; a quick check may retain its explicitly qualified historical result. Verify that routine resume does not hash unchanged files, and that the UI distinguishes the check type and last full-verification date. A failed restore/use verification must not report successful recovery.

### PR-02 — HIGH: production-config rewriting misses the forward-slash drive-relative form

**Code:** [src/production_config.rs](../../src/production_config.rs):78–89 and :125–163; [src/path_rewrite.rs](../../src/path_rewrite.rs):25–43 and :279; [src/cutover_wizard/steps.rs](../../src/cutover_wizard/steps.rs):579–598 and :1224.

The recent isolation fix added `rewrite_stock_drive_relative_root`, but `to_production_config` calls only `rewrite_known_roots`. Assembly prefers pristine vendor configs, which can contain quoted filesystem paths such as `DocumentRoot "/xampp/htdocs"`. The production guard checks drive-relative references using a helper that enumerates backslash forms only.

**Reproduction:** use a disposable stock-like staged config and select the fictional production path `E:\audit-selected-xampp-not-created`. `write_production_configs` produces:

```text
ServerRoot "E:/audit-selected-xampp-not-created/apache"
DocumentRoot "/xampp/htdocs"
<Directory "/xampp/htdocs">
PROMOTION PROBLEMS: []
```

`ensure_production_configs` succeeds. The filesystem paths still depend on the process's current drive and the fixed `xampp` folder name. A custom location can fail startup or serve another install's content; relevant `LoadFile`/Alias values can have the same unqualified form. A standard install may happen to resolve correctly, so the reproduction does not claim every promotion fails.

**Correction:** apply the contextual forward-slash rewrite when generating production configs and teach the production guard to reject unresolved filesystem forms. Preserve URL uses such as `Alias /xampp` separately. A successful test-stage rewrite does not repair pristine configs read again during assembly.

**Required regression:** exercise `write_production_configs` and its blocking guard together with stock quoted paths, a custom install folder and a different drive. Check filesystem directives and preserved URL arguments. Qualify actual Apache startup on the promoted tree.

### PR-03 — HIGH: new database repair trusts a configured endpoint as server identity

**Code:** [src/cutover_wizard/repair.rs](../../src/cutover_wizard/repair.rs):140–175 and :270–283; [src/cutover_wizard/steps.rs](../../src/cutover_wizard/steps.rs):161–167; [src/production_endpoints.rs](../../src/production_endpoints.rs), `configure_client` / `configure_client_for`.

`repair_database` selects the client binary under the chosen install and supplies the configured host/port, then executes `--auto-repair --databases <name>`. It does not verify the responding server's datadir or process ownership. `HandleCorruptDatabases` deliberately runs before `RunGates`, so later cutover service/target checks cannot protect this mutation.

**Trigger:** install A's database stops after the failed backup was recorded. Another local MariaDB/MySQL instance B occupies the same port and accepts the same root credentials. Running Repair for A can repair a matching database on B. Choosing A's client executable does not bind its network connection to A's server.

The missing identity check and call order are confirmed in source. No real second server was started and no repair was issued during this review. The outcome depends on B's available databases, credentials and table engines. This is still a wrong-target mutation risk for a legitimate owner with several local stacks.

The phpMyAdmin create-tables path already checks `CURRENT_USER()`, `@@datadir` and `@@port` on the connection before CREATE in [storage_create.php](../../src/phpmyadmin_update/storage_create.php):21–25; that earlier fix does not cover this new repair route.

**Correction:** bind repair to the selected server using validated running-process/service and server metadata evidence, with protection against reconnection to another instance. Refuse unavailable/ambiguous identity before sending mutating commands. Do not rely solely on a separate metadata probe whose connection can be replaced before mysqlcheck connects.

**Required regression:** A stopped/B listening with identical credentials and a same-named database must refuse before repair. Also test A running with expected identity, inaccessible metadata and endpoint changes between validation and launch.

### PR-04 — HIGH: the PHP test-instance isolation fix checks includes/listeners but leaves live data references

**Code:** [src/php_update/test_instance.rs](../../src/php_update/test_instance.rs):119–180, `isolation_problems` at :226–348, and the instance start/controller path. CLI entry: [src/main.rs](../../src/main.rs):2362–2395.

Creation rewrites references to the source install, checks the include graph/ServerRoot/listeners, and writes a usable marker. External resources intentionally outside that install are not relocated or rejected. The validator ignores `Alias`, `DocumentRoot`, `CustomLog` and PHP bootstrap settings. `php.ini` is copied with root substitution rather than the separate PHP preparation path's test overrides.

**Reproduction:** create a synthetic standard-layout source containing an external `Alias /live`, external `CustomLog`, and `auto_prepend_file` referencing a sibling shared application. `test_instance::create` succeeds and writes its marker while retaining all three external references:

```text
TEST INSTANCE MARKER CREATED WITH EXTERNAL ALIAS/LOG/BOOTSTRAP: true
EXTERNAL ALIAS AND LOG RETAINED: true
EXTERNAL PHP BOOTSTRAP RETAINED: true
```

No Apache/PHP server was started by this probe. On a real start, Apache would use those retained resources; a request can execute the live application's bootstrap under the test PHP, and the log remains a live output. Application-side damage depends on the bootstrap. Loopback binding prevents LAN access but does not stop local test requests from writing live files/databases.

**Correction:** establish confinement for active read/execute/write paths before creating a usable test marker, or reject external-resource configurations as unsupported. Apply suitable PHP test overrides and explicitly describe any omitted bootstrap validation. The ordinary PHP-only Prepare fix for prepend/append files should not be mistaken for coverage of test-instance creation.

**Required regression:** a sibling live directory with sentinel data must remain inaccessible to the test instance. Cover direct and included aliases/document roots, log outputs, prepend/append, session paths, and a request whose bootstrap would write outside the copy. Vendor execution belongs in a disposable environment.

### PR-05 — MEDIUM: a byte count or hash containing `1932` is treated as database corruption

**Code:** [src/cutover_wizard/repair.rs](../../src/cutover_wizard/repair.rs):37–63; [src/verify.rs](../../src/verify.rs):230–269.

`is_corruption_signature` accepts any verification-detail string containing `1932`. The candidate list also includes ordinary verification failures: wrong export sizes, wrong hashes and file errors. These are not server diagnoses.

**Reproduction:** the export record expects 1932 bytes and the SQL file contains 4. No server reports corruption. `repair_candidates` returns:

```text
RepairCandidate { name: "mysql", detail: "size mismatch: expected 1932 got 4" }
```

This falsely offers production repair or the confirmed-corrupt exclusion mechanism for an export-integrity problem. Exclusion can then receive full-install eligibility through `FullExceptConfirmedCorrupt`. The operator must still explicitly choose/authorize an action, which limits severity; the misleading classification is not an automatic corruption or exclusion claim.

**Correction:** classify corruption from structured failed-export evidence, with a parsed server/tool error code. Never infer live corruption from verification text, numeric sizes, paths or hash substrings. A fresh successful export should resolve export-file damage without invoking table repair.

**Required regression:** size values and hashes containing `1932` produce no repair candidates. Failed-export records carrying a genuine error-1932 diagnostic remain eligible. Cover database names/paths containing those digits too.

### PR-06 — MEDIUM: directory-level review entries hide later additions

**Code:** [src/config_diff.rs](../../src/config_diff.rs):261–278 and :517–531; [src/cutover_wizard/steps.rs](../../src/cutover_wizard/steps.rs):749–779.

When a folder exists only in production, the comparison records one folder entry and skips its descendants. `content_added_since` compares those display entries, without an inventory of the files they summarize.

**Reproduction:** review `MercuryMail/MAIL/user/` containing an old message, then add `new.msg` after the backup/review. The drift API returns an empty list. The folder label existed before, so the new message cannot invalidate review.

The new install can leave the newer content only in the retained old tree without renewed review. Automatic mode ordinarily blocks the initial missing folder, and Advanced mode deliberately allows reviewed omissions. Those safeguards make this Medium: no automatic deletion of the only message copy was reproduced. It becomes data loss if the operator later disposes of that retained tree assuming the review covered its final state.

**Correction:** bind review to a recursive content inventory/fingerprint, including descendants of summarized folders; invalidate review when that content changes. Display compression must not determine the safety comparison. Keeping omitted content indefinitely is an alternative safety contract if explicitly enforced and explained.

**Required regression:** add/change/delete files under a pre-existing summarized folder after review. The pre-stop/pre-promote checks must detect the change or preserve it through a qualified workflow.

### PR-07 — MEDIUM: passing release checks are not current vendor/VM qualification

**Evidence:** [NEXT_SESSION.md](../../NEXT_SESSION.md), latest pickup and its open VM tasks; [PRODUCTION-LAUNCH-GATE.md](../PRODUCTION-LAUNCH-GATE.md); [tests/real_stack.rs](../../tests/real_stack.rs):74; [scripts/check.ps1](../../scripts/check.ps1):48–55.

The repository records partial VM investigation and recent fixes, but not a completed qualification of 1.0.3 across full upgrade, component switches and interrupted recovery. The latest pickup explicitly leaves new-release VM checks open. The ordinary gate omits the vendor test unless `-RealStackVendorRoot` is supplied, and neither it nor this audit executes the complete real-service/power-loss matrix.

This is an evidence gap, not an assertion that every untested path is broken. For a data-moving administrator tool, source fixtures alone cannot establish real DLL loading, SCM transitions, engine upgrades, file locks, restart behavior or restore compatibility.

**Closure:** record a disposable-VM matrix tied to source/artifact hashes: successful full/component upgrades; reboot/termination at journal boundaries; rollback after new writes with explicit loss/preservation behavior; backup restore including accounts/grants; custom drive/folder; low space, locked files, unavailable credentials and competing local servers. Qualify each supported mode or disable/refuse its unqualified mutations. Preserve test reports and actual outcomes, rather than marking code implementation as qualification.

### PR-08 — LOW: security/CI checks can go stale between manual runs

**Code:** [.github/workflows/ci.yml](../../.github/workflows/ci.yml), trigger configuration and `dependencies` job; [scripts/check.ps1](../../scripts/check.ps1):35–55; [scripts/build-gui-release.ps1](../../scripts/build-gui-release.ps1):25–30.

CI runs on `workflow_dispatch` only. The required local release gate runs tests/lint/build/packaging/smoke, but not npm/Rust dependency audits. A release can therefore satisfy the documented gate while its dependency audit evidence is stale. This audit's dependency scans passed, so no current vulnerability is claimed here.

**Correction:** include dependency scans in the required release process or require a recorded successful dependency job for the exact release commit. Automatic PR checks and scheduled advisory scans can provide earlier notice; a disciplined, enforced manual release check is also acceptable for this project.

## Validation and artifacts

The existing `scripts/check.ps1 -IncludeUiSmoke` passed with normal Windows access:

- 784 core-library tests passed, 10 ignored; 31 desktop-library tests passed; CLI/integration/doc suites passed. Additional real-stack/service-oriented tests remained opt-in.
- Workspace/all-target Clippy with warnings denied passed.
- TypeScript/Vite production build passed.
- Packaging failure regression passed.
- All Playwright UI smoke checks passed.

The initial restricted run hit four Windows-access failures (process identity, CIM/service enumeration and the private test certificate store). A normal-access rerun passed them. Those initial environmental failures are not counted as application defects.

`npm audit --json` reported **0 vulnerabilities**. `cargo audit --target-os windows --target-arch x86_64 --json` reported **0 vulnerabilities**, with informational unmaintained/unsound dependency warnings. These warnings were not promoted to Windows runtime findings without a relevant dependency/use path; spot checks for `glib` and `proc-macro-error` found no Windows dependency path. These are scan results, not guarantees that the program has no vulnerabilities.

All four current `release/` artifacts match the SHA-256 values in `release-hashes.json`. Matching hashes establishes artifact consistency, not correctness or signed publisher identity. No installer was installed in this audit.

The optional PHP protocol fixture and real-vendor test were not run in this audit. No live XAMPP install was used to reproduce a defect.

Retained evidence:

- [Disposable reproduction source](audit-2026-11-11/reproduce.rs) and [successful output](audit-2026-11-11/reproduction.log).
- [Reproduction instructions and validation record](audit-2026-11-11/README.md).
- Detailed gate and dependency logs remain under `.local-work/audit-2026-11-11-*`; that directory is ignored by Git. The compact validation record is retained with this report.

## Coverage and reconciliation

This was a single-agent, risk-led source audit with public-API reproductions and the automated gate. It inspected the desktop/CLI entry points, shared safety/target/journal helpers, full-upgrade assembly/promote/finalize, component update/recovery checkpoints, backup/verification, staging, recovery-copy confinement, PHP testing, phpMyAdmin schema/repair targeting, local HTTPS/domain transaction recovery, packaging and CI. Not every production source line or vendor failure interleaving was independently re-proved. Historical PowerShell/Lightsail archives are excluded from the app verdict; `START-HERE.md` already identifies them as historical material.

Earlier reports were used as leads, not imported as current findings. Current source contains the following material corrections:

- MariaDB persists may-have-run intent before first start (`switch.rs:823`); tablespace recovery probes usable/unknown state before replay (`tablespaces.rs:878`). The earlier Critical sequences are not repeated here.
- Recovery-copy construction/start checks external tablespaces (`recovery_copy.rs:483`), and staging checks declared extraction capacity.
- phpMyAdmin CREATE checks server metadata on the actual connection (`storage_create.php:21`), and offline Aria tools are tied to app lifetime (`storage_repair.rs:1057`).
- Ordinary PHP preparation disables prepend/append files; WordPress staging validates ABSPATH/includes; copied automatic-run folders are refused rather than resumed under mismatched locks.
- Local-config rollback records restart-pending state before restarting; private certificate snapshots use the private writer; HTTPS removal sets certificate files aside to test the resulting configuration.
- Significant password spaces and diagnostic environment-secret registration have fixes in current source. They are not current findings in this report.

PR-04 is a residual in the separate PHP **test-instance** path, not a claim that ordinary PHP Prepare still has its previous prepend/append defect. PR-06 is narrower and lower-severity than the old broad recursive-content omission, which has been substantially addressed.

## Release decision

Resolve PR-01 through PR-04, or enforce safe refusals/disable the affected paths before broad production release. Fix PR-05 before offering corruption repair/exclusion as a reliable recovery workflow. Close PR-06 with meaningful content binding or an explicit preservation contract. Complete PR-07 for the modes that remain supported. PR-08 can follow the safety fixes if release dependency evidence is kept current manually.

The audit changed only documentation and its disposable reproduction artifact. No implementation fixes were made or implied.
