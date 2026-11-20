# Production readiness recheck: component pages and editable local domains

Date: 14 November 2026 (Australia/Sydney).

**Verdict: source candidate for release-build and VM acceptance, after the preparation-resume fix below. Production sign-off remains conditional on the exact candidate's service-managed VM acceptance.** No new Critical or High finding was established in this review. One Medium preparation/rehearsal correctness defect was reproduced against real disposable Apache/PHP/MariaDB, corrected and regression-tested. The existing 1.0.19 MSI predates local-domain editing and this fix; it cannot qualify these changes.

## Candidate and scope

**Release follow-up:** 2.0.0 was subsequently built from clean source `539e22ee64938d2c4f62a88a62dd775dd83cd9df` using `scripts/build-gui-release.ps1` without skips (exit 0). The full gate passed again. The updated manifest records that exact source, and all three release artifacts independently match the manifest and their build outputs by hash/size. The CLI reports 2.0.0. This closes the older-installer gap described in the review; exact-candidate service-managed VM acceptance remains open. Build log: `.local-work/release-2.0.0-build.log`.

Feature source `e5a31ecd1e7dee0a28097680ac4e3b99f1d4f9d2`, committed and pushed before this review, plus preparation-resume correction `03807a20de05bf54cb0195e04ead0b90218a5e02`. Version fields remain 1.0.19; no installer was built or installed for this review. The existing release files still match their manifest hashes/sizes, but that manifest identifies the older source above.

This is a change-focused recheck using the 11–14 November audits/remediation as the baseline, not a new independent line-by-line audit of every unchanged module. Reviewed the changes since the MariaDB repair/exclusion recheck: component page/navigation changes, local path hints, editable local domains, prefix detection/validation/rendering, their Tauri command boundaries, and interaction with Local HTTPS, configuration snapshots/recovery, hosts ownership and full-upgrade isolation. Rechecked the prior R14-01–04 fixes at their source boundaries and exercised the complete standard gate.

All native qualification used copied vendor programs, temporary fixture data, scratch hosts or explicit loopback endpoints. No production install, live application database, system hosts file, Windows trusted-root store or real Apache/MariaDB service was changed. Standard certificate tests use their private fixture store. The operator remains a trusted local administrator; the prior unsigned-build and manual-CI decisions are unchanged.

## Findings and disposition

| ID | Severity | Finding | Disposition |
| --- | --- | --- | --- |
| LD14-01 | Medium | Resumed preparation can report a previously published WordPress test site as rehearsed after the isolated database has been rebuilt, without revalidating its credentials | Fixed; default regression and real-stack probe pass |
| LD14-02 | Low, qualification maintenance | The optional real-stack fixture predates all-database coverage and the release/stage evidence required for resume | Fixture updated; complete opt-in probe now passes |
| Release candidate provenance | Release prerequisite | Current MSI is built from `630124872ee93e563b6500432085e8a1d944b47d`; local-domain changes and LD14-01 are newer | Build a new clean candidate before its VM acceptance |
| Exact-candidate VM matrix | Existing release prerequisite | SCM transitions, elevation/trust prompts, MSI lifecycle and crash/recovery qualification require the disposable VM | Remains open, as acknowledged by the owner |

### LD14-01: presence of a test config was mistaken for credential validity

Before the fix, `RealExecutor`'s `WordPressRehearsal` task in `src/autopilot/executor.rs` added a site to `rehearsed` and continued whenever `staged/…/htdocs/<site>/wp-config.php` existed. The resume orchestrator correctly noticed that the isolated database's data folder was missing and rebuilt/imported it, but the already-published config retained the previous generated account/password. Merely finding that config skipped the account/authentication and publish steps.

Reproduction: the opt-in real-stack probe exported and verified the fixture database, imported it to the isolated database, published and served its PHP site, stopped the test stack, removed only the isolated datadir, and resumed preparation. Before the fix, resume returned the manual-testing pause, but an actual HTTP request returned PHP `mysqli_sql_exception: Access denied for user 'fixture_site'@'127.0.0.1'` instead of the fixture row. The production-like source database remained running and retained its row. This is a false rehearsal result and broken test site, not demonstrated production data loss or a wrong-target write.

Correction: remove the config-presence shortcut. Each executed WordPress rehearsal now goes through the existing isolated-account readiness/authentication checks, HTTP preparation and publication of the checked pending copy. A fresh database reimport therefore gets fresh working credentials. Repeating rehearsal against an unchanged database retains the existing credential authentication/idempotence path.

Evidence: `tests/autopilot_prepare_integration.rs` refuses to claim a previously published site as rehearsed when no database/catalog verification is available. The updated `tests/real_stack.rs` passes the complete real backup/import/site/restart/lost-datadir-resume journey, including the previously failing served-row assertion. No migration, backup, credential-isolation or production authorization gate was relaxed to make the test pass.

### LD14-02: qualification fixture maintenance

The old probe expected exactly one database although a full backup legitimately includes the vendor template's non-ephemeral system databases. It now checks all-database scope, completeness, successful exports and inclusion of both `mysql` and `review_fixture`.

Its already-copied staged programs also lacked the fixture-only known-release/completion records now required by resume. Those records are explicitly seeded for this extraction-independent fixture. This probe does not qualify release download/pinning/archive extraction; their default tests remain separate. After these fixture corrections exposed LD14-01, the test was left expecting a successfully served site and the application was corrected. The assertion was not weakened to accept authentication failure.

## Safety boundaries rechecked

- Local-domain save/edit checks the explicit installation and typed root in IPC, uses `run_job`, and in the library checks elevation/control authorization, install/work separation, installation ownership, installation/work/hosts locks and fresh configuration findings. An edit must name an existing owned site and cannot collide with another site. The old record is replaced in memory, not removed through a separate public operation first.
- A single durable configuration transaction covers Apache, certificate files/state, managed sites state and this installation's hosts entries. Config-test or restart failures restore the old files/state. Pending recovery and unreadable records remain visible; another installation's hosts mappings are preserved. Existing wrong-install and recovery tests continue to pass.
- Compatibility prefixes contain only simple URL segments. Traversal, config injection, overlapping prefixes and hiding existing filesystem content are refused. Each Alias targets only the already-checked selected site folder; HTTP and HTTPS receive the same mapping. The domain homepage remains `/`. Mapping/navigation limits are explicit; no application files or database URL values are rewritten.
- Detection reads bounded static source and never executes PHP/JavaScript. It caps depth, entries, files, bytes and reference probes, excludes links/hidden/dependency/cache/log directories, checks canonical target containment, gives source-file/URL evidence, and never preselects a mapping. It does not claim complete application compatibility.
- Component page navigation does not execute/finalize operations. Confirmation still requires backend-ready state, explicit review/typed-root gates and current credentials. Repair/exclusion uses its recorded backup/preparation identity; applying choices does not silently retry a live switch. Result navigation does not discard rollback journals. Attention and unverified checks remain visible.
- R14-01/04 lock/root/recovery guards remain in carry-forward and Automatic failed-export resolution. R14-02 display output remains separate from the assembly drift baseline. R14-03 fresh candidate changes still demand a rebuilt review. Full-upgrade/PHP test configurations still enforce alias/include/PHP resource isolation before starting copies.

## Validation

The standard `scripts/check.ps1 -IncludeUiSmoke` gate passed on the pushed feature candidate and again after LD14-01, without skips (final exit 0). It includes workspace tests, all-target Clippy with warnings denied, frontend typecheck/build, both dependency audits, packaging regressions and the complete mocked browser suite. Final counts include 886 core-library tests, 32 desktop-library tests and 18 automatic-preparation integration tests; all remaining default suites passed. Optional vendor tests are not silently counted as part of this default gate. npm reported zero vulnerabilities; cargo audit passed with the same six allowed advisory warnings as the prior baseline, not a claim of zero warnings. `git diff --check` also passed.

Additional explicit native probes:

| Probe | Result and scope |
| --- | --- |
| `readiness_local_domains` | Passed: actual HTTP and certificate-validated HTTPS root/aliased asset requests, domain/folder edits, reissued certificate for the new name, disabling HTTPS, removing mappings and removing the site. Original HTML and vendor program inventories remain unchanged. Uses copied XAMPP 8.2.0 Apache, a synthetic static site and scratch hosts; no system certificate trust changes. |
| Updated `real_stack` | Passed after LD14-01: actual MariaDB exports/verification/import, fixture credentials and PHP row serving, database/Apache restart, then data-folder loss and automatic prepare resume with renewed credentials. Programs/templates are copied; stage/pin evidence is seeded, and production-service cutover is not exercised. |
| Default preparation regression | Passed: a published config alone cannot satisfy rehearsal. |

Local, ignored evidence: `.local-work/readiness-local-domains-gate.log`, `.local-work/readiness-local-domains-final-gate.log`, `.local-work/readiness-local-domains-native.log` and `.local-work/readiness-real-stack-recheck.log`. The native test fixtures stop their own processes and remove their temporary copies.

## What remains before production sign-off

Build a fresh versioned MSI from the final clean source via `scripts/build-gui-release.ps1`, without skips, and verify the generated provenance/hashes. Then run the existing service-managed disposable-VM acceptance matrix against that exact installer. Include the new local-domain add/edit/rename/HTTPS/mapping/remove operations and their failure restoration, plus the resumed-preparation case above. Passing native loopback probes does not establish SCM behavior, Windows trust/elevation prompts, MSI upgrade/uninstall, cross-version data migration or power-loss recovery.

The relative rollback-path hint remains the deliberately requested UI-only change: it displays the actual resolved location without rewriting or rejecting the entered value. Use qualified absolute installation/work/rollback paths for the release acceptance profile; this review does not expand the supported-path contract.
