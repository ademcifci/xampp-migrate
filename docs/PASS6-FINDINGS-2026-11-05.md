# Sixth audit: reconciled finding ledger and next-session triage

Reconciled after the four additional reports and consolidated review arrived in `e3e4f36`. The implementation under review is still `63c24e1` (latest implementation batch `dac83d1`); `e3e4f36` adds documentation only. No application fixes or new test runs were performed during this reconciliation. See [fix progress](PASS6-FIX-PROGRESS-2026-11-05.md) for the ten implementation batches and their validation, and [the consolidated review](archive/REVIEW-2026-11-05-sixth-pass.md) for severity and audit evidence.

For production-launch decisions, use the [recommended launch gate](PRODUCTION-LAUNCH-GATE.md): eight must-address work packages cover 61 unresolved report IDs; 32 other IDs can use enforced/qualified launch limits and 18 residual improvements may wait. Those dispositions do not close audit findings or assume features have been disabled. This ledger preserves the complete backlog, rather than requiring every enhancement before launch.

All ten reviewer scopes are present. Report 07 is [the descriptively named cutover-wizard report](archive/results-2026-11-05/Audit%20pass%206%20full-upgrade%20cutover%20wizard%20%28Advanced%20mode%29.md); no separate `07-*.md` is needed. The original reviewer reports remain unchanged.

## Counting and status rules

- **Implemented:** the recorded code change addresses the finding, with local validation recorded in the progress document. This does not close vendor/service/crash/identity VM qualification.
- **Partial:** some behavior is addressed, but a reported cause, shared caller, or explicit qualification gap remains unresolved.
- **Open:** sufficient closure has not been established. Most newly received findings retain the original report's evidence and require source re-validation before implementation.

Count one top-level finding ID within its report. PMA F9a–d, AP #1A–C and AP #10a–d remain subparts of their parent IDs. Cross-report overlaps count separately, so the totals are findings, not unique defects or an effort estimate. Unnumbered observations are tracked separately below.

The earlier 82-finding count covered only the six initially available reports. Reports 04/06/08/09 add 59 findings, giving **141** in total. The earlier 31-implemented/15-partial split over-credited STO S3: it is now partial, consistent with the consolidated review. AP #4 is partial through the shared WIZ F4 work, rather than wholly untouched.

| Report | Area | Total | Implemented | Partial | Open |
| --- | --- | ---: | ---: | ---: | ---: |
| 01 / PHP | PHP update | 12 | 6 | 3 | 3 |
| 02 / MDB | MariaDB switch/rollback/tablespaces | 16 | 3 | 2 | 11 |
| 03 / PREP | MariaDB prepare/service plumbing | 15 | 6 | 2 | 7 |
| 04 / PMA | phpMyAdmin update | 9 | 0 | 0 | 9 |
| 05 / STO | Storage repair | 14 | 9 | 4 | 1 |
| 06 / HTTPS | HTTPS/domains/hosts/local transactions | 22 | 0 | 0 | 22 |
| 07 / WIZ | Full-upgrade wizard | 16 | 5 | 2 | 9 |
| 08 / AP | Automatic full upgrade | 12 | 0 | 1 | 11 |
| 09 / BAK | Backup/staging/recovery copy | 16 | 0 | 0 | 16 |
| 10 / ENT | Entry points | 9 | 1 | 3 | 5 |
| **Total (before 2026-11-06)** | | **141** | **30** | **17** | **94** |

**111 findings remain partial or open, plus release qualification.** Passing local tests is not a production-readiness clearance.

## 2026-11-06: must-address packages implemented

All 61 must-address report IDs from the [launch gate](PRODUCTION-LAUNCH-GATE.md) are now implemented for launch scope, with local regression tests recorded per commit in the [progress document](PASS6-FIX-PROGRESS-2026-11-05.md). The counts become **91 implemented, 8 partial, 42 open** (141 total). The 9 must-address IDs that were partial (MDB F10, PREP F10, PREP F15, WIZ F2, WIZ F10, AP #4, ENT F1–F3) moved to implemented; the remaining partial IDs are PHP F1, F11, F12, MDB F5, STO S2, S3, S10, S11. Open IDs are now the L and D dispositions only. The per-report table and inventory below record the earlier state and are kept for history.

Residual subparts deliberately left to the L/D contracts or VM work: HTTPS #4 refuses a stopped or pending Apache instead of preserving it through a change; AP #6 follows HTTP redirects to local HTTPS but doesn't probe HTTPS-only sites directly; PMA F9 a/b/d (GUI port picker, status reasons, forward resume) and AP #10 wording beyond (a)–(d) stay L/D; ENT F2's registry-wide launch discovery stays optional under the enforced fixed-folder flow; WIZ F2/F10, MDB F10 and PREP F10 needed no further code, only qualification. None of this is VM-qualified; the release qualification checklist still applies in full.

## 2026-11-06: limited-support (L) contracts enforced

All 32 L report IDs now have their launch contract enforced with a refusal before any change (or an existing refusal plus a documented manual procedure where the gate allows one); see the L table in the [progress document](PASS6-FIX-PROGRESS-2026-11-05.md). Counts become **123 implemented, 2 partial, 16 open**. The six L IDs that were partial (PHP F11, F12, STO S2, S3, S10, S11) moved to implemented. What remains are the 18 deferred (D) IDs: PHP F1 and MDB F5 (partial), and the 16 open D IDs. The broader compatibility work behind each L contract (ANSI configs, non-ASCII paths, custom ports, GUI port picker, HTTPS-only probing, alternate-account trust) is out of launch scope, not done.

## 2026-11-06: deferred (D) improvements implemented

All 18 D report IDs are now implemented with regression tests; see the D table in the [progress document](PASS6-FIX-PROGRESS-2026-11-05.md). PHP F1 and MDB F5 move from partial to implemented (the rename failure now names its holders; the pre-stop process checks were already in place). Counts become **141 implemented, 0 partial, 0 open**. Implemented means fixed and tested locally, not VM-qualified: the launch gate's qualification checklist still applies to every ID.

## 2026-11-06 and 2026-11-07: release-readiness audits

Two later code audits, outside this ledger's 141 IDs, found 2 High and 12 Medium issues plus Lows. All are fixed with regression tests; the findings and commits are in "Release-readiness audits" in the [progress document](PASS6-FIX-PROGRESS-2026-11-05.md). The 141 counts above are unchanged.

## Complete ID inventory

Ranges are inclusive. Each numbered finding appears once in this table.

| Prefix | Implemented IDs | Partial IDs | Open IDs |
| --- | --- | --- | --- |
| PHP | F2, F5–F9 | F1, F11–F12 | F3–F4, F10 |
| MDB | F1–F2, F6 | F5, F10 | F3–F4, F7–F9, F11–F16 |
| PREP | F1–F5, F11 | F10, F15 | F6–F9, F12–F14 |
| PMA | — | — | F1–F9 |
| STO | S1, S4–S9, S13–S14 | S2–S3, S10–S11 | S12 |
| HTTPS | — | — | #1–#22 |
| WIZ | F1, F3–F4, F13–F14 | F2, F10 | F5–F9, F11–F12, F15–F16 |
| AP | — | #4 | #1–#3, #5–#12 |
| BAK | — | — | F1–F16 |
| ENT | F4 | F1–F3 | F5–F9 |

## Review basis for the newly available reports

All four reports were read in full, including their coverage, untested branches and VM checks. Source spot checks confirmed the outstanding mechanisms for PMA F1, HTTPS #1/#2, AP #1/#3/#5 and BAK F2/F3. The shared wizard pre-stop path and automatic executor were also checked for AP #4. These are source checks, not runtime reproductions. Other rows below are report-based open work; their old line numbers must not be treated as current line references.

### 04: phpMyAdmin update

Source: [04-phpmyadmin.md](archive/results-2026-11-05/04-phpmyadmin.md). The storage-repair fixes do not close these component-update findings.

| ID | Status | Remaining work |
| --- | --- | --- |
| PMA F1 | Open; source checked | GUI finalization without deleting the retained copy still calls typed-path authorization with an empty path. Require delete authorization only for deletion, then test the actual command boundary. |
| PMA F2 | Open | Close recovery safely when the live folder drifts before any rename; retain evidence and report drift instead of permanently wedging the journal. |
| PMA F3 | Open | Preserve the actual restore failure and recovery/elevation guidance. |
| PMA F4 | Open | Align validation with real endpoint/Listen host, HTTPS/redirect, PmaAbsoluteUri and login behavior; report unsupported setups before mutation. |
| PMA F5 | Open | Check the supplied password before swapping from config auth to cookie auth. |
| PMA F6 | Open | Handle PHP closing tags inside line comments in the literal-only parser and span edits. |
| PMA F7 | Open | Preserve/review user SaveDir/UploadDir content under tmp before excluding it or deleting the retained copy. |
| PMA F8 | Open | Qualify opcache revalidation delays and avoid the short post-swap window treating old code as failed new code. |
| PMA F9 | Open | GUI rehearsal-port selection; visible validation invalidation reasons; CLI reason/exit status; recovery choices after NewInPlace. Keep all four subparts. |

### 06: HTTPS, domains, hosts and local transactions

Source: [06-local-https-domains-hosts.md](archive/results-2026-11-05/06-local-https-domains-hosts.md). Earlier transaction/trust fixes and the PHP config-reader fix do not close these separate paths.

| ID | Status | Remaining work |
| --- | --- | --- |
| HTTPS #1 | Open; source checked | Refuse or safely stage certificate removal while any unmarked config still references the files; test the next restart as well as the immediate config check. |
| HTTPS #2 | Open; source checked | Stop guessing that arbitrary even-length non-UTF-8 hosts bytes are UTF-16. Preserve original bytes across failed changes/recovery; qualify Windows decoding separately. |
| HTTPS #3 | Open | Restore independent Apache files even when hosts is read-only; collect failures, skip unchanged hosts writes, and check writability before mutation. |
| HTTPS #4 | Open | Check baseline config and service state before transactions; preserve intentionally stopped services and distinguish restored files from failed restart. |
| HTTPS #5 | Open | Bind CurrentUser trust/removal to the intended account SID across alternate-credential elevation. |
| HTTPS #6 | Open | Renewal without --name must include existing HTTPS local-domain certificate names or refuse. |
| HTTPS #7 | Open | Make user-owned hosts conflicts a pre-mutation blocker using the same predicate as the actual edit. |
| HTTPS #8 | Open | Refuse protected XAMPP/config/data folders as public project roots; restrict outside-htdocs access appropriately. |
| HTTPS #9 | Open | Verify Windows DNS resolution/cache behavior; pinned HTTP probes alone cannot prove hostname resolution. |
| HTTPS #10 | Open | Define supported junction project folders under htdocs without losing confinement checks. |
| HTTPS #11 | Open | Allow pending trust cleanup when the original install was moved or removed. |
| HTTPS #12 | Open | Report declined authority cleanup accurately instead of claiming it is no longer trusted. |
| HTTPS #13 | Open | Invalid authority DER must block cleanup rather than silently count as removed. |
| HTTPS #14 | Open | Give transaction snapshots containing private keys a verified cleanup/retention lifecycle. |
| HTTPS #15 | Open | Reconcile custom hosts-file paths between CLI, GUI and recovery for real installs. |
| HTTPS #16 | Open | Qualify/rework certificate-name rules for HTTPS local domains alongside existing HTTPS hosts. |
| HTTPS #17 | Open | Expiry warnings and authority reissuance on every HTTPS add. |
| HTTPS #18 | Open | Distinguish explicitly typed names from names proven local. |
| HTTPS #19 | Open | Local HTTPS/sites readers must propagate unreadable/undecodable Apache configs; PHP's reader fix does not cover them. |
| HTTPS #20 | Open | Name the recorded installation in cross-installation recovery errors. |
| HTTPS #21 | Open; plausible | Qualify read-only LocalMachine certificate-store inspection flags under a non-admin account. |
| HTTPS #22 | Open | Explain HSTS-preloaded TLD behavior for HTTP-only local sites. |

### 08: automatic full upgrade

Source: [08-autopilot.md](archive/results-2026-11-05/08-autopilot.md).

| ID | Status | Remaining work |
| --- | --- | --- |
| AP #1 | Open; source checked | Reconcile Completed/SiteRegressions/NeedsRollback with a wizard rollback before status, keep, recover, finalize and component-exclusion decisions. Never require hand deletion of run state. |
| AP #2 | Open | Detect weak/unusable health baselines before Stop and expose the acknowledgement flow. |
| AP #3 | Open; source checked | Automatic restart still starts both services. Use original service states and handle disabled services/foreign port owners; the wizard recovery record alone does not fix this caller. |
| AP #4 | Partial; shared source checked | WIZ F4 adds enforced resource/backup/volume checks to the shared Stop step. Reconcile remaining links/datadir/snapshot-capacity checks, automatic preflight enforcement and failure behavior. |
| AP #5 | Open; source checked | Detect/block production config/component/domain drift between Assembly preview and Upgrade; PHP-only source-extras checks do not protect this preview. |
| AP #6 | Open | Probe redirects/Location and HTTPS correctly; overlaps PREP F7. |
| AP #7 | Open | Refuse corrupt health-probe evidence before the automatic flow rewrites it. |
| AP #8 | Open | Check other work-folder ownership before changing settings or starting preparation; overlaps ENT F2/F7. |
| AP #9 | Open | Put finalize authorization/elevation and end-of-rollback-window confirmation at the proper library/UI boundaries; assess CLI access. |
| AP #10 | Open | Fix completed-run launch wording, failed status reloads, recovery wording and work-folder binding. Keep subparts a–d. |
| AP #11 | Open | Put WordPress scanning/catalog writes inside job reservation with validated work-folder ownership and corruption handling. |
| AP #12 | Open | Fail closed on missing backup counts during resume and validate staged-version path components before destructive path construction. |

### 09: backup, staging and recovery copy

Source: [09-backup-staging-recovery-copy.md](archive/results-2026-11-05/09-backup-staging-recovery-copy.md).

| ID | Status | Remaining work |
| --- | --- | --- |
| BAK F1 | Open | Capacity/readability checks for standalone backup and cleanup/retention policy for failed dumps, including when work and production share a drive. |
| BAK F2 | Open; source checked | Discovery's user-database filter still excludes mysql/phpmyadmin/test from standalone backup. Correct backup scope and completeness claims, then qualify a restore drill. |
| BAK F3 | Open; source checked | Bind every recovery-copy client to the recorded copy endpoint. Current status/list/export/shutdown clients re-read my.ini through the shared production client and can fall back to 3306. |
| BAK F4 | Open | Isolate drive-relative vendor paths and verify the staged Apache/PHP paths before launch. |
| BAK F5 | Open | Review/confine WordPress content/upload/temp/cache paths and refuse unsupported wp-config encoding. |
| BAK F6 | Open | Detect junctions at every depth robocopy can skip, or report verified exclusions as incomplete coverage. |
| BAK F7 | Open | Separate database-only/component backups from full-install latest-backup selection and production readiness. |
| BAK F8 | Open | Reject failed-export fallback backups and imports; integrity alone must not imply a complete usable backup. |
| BAK F9 | Open | Preserve manifest read failures instead of dropping file_copy evidence and skipping file verification. |
| BAK F10 | Open | Refuse corrupt WordPress catalogs/release pins rather than replacing them with empty/single-entry state. |
| BAK F11 | Open | Preserve legal database names, character lengths, whitespace and encoding through discovery/export. |
| BAK F12 | Open | Define live temp/session exclusions and detect non-default in-install datadirs before file backup. |
| BAK F13 | Open | Align COMPLETE/VERIFIED and service/readiness messages with actual evidence and failures. |
| BAK F14 | Open | Separate isolated preview paths/bind settings from reviewable production config packages. |
| BAK F15 | Open | Unknown executable paths cannot prove the source is stopped; verify non-default recovery-copy datadirs. |
| BAK F16 | Open | Make path rewriting non-cascading when work paths contain a common source root. |

## Status reconciliations and overlaps

- **STO S3 stays partial.** Lost-reply handling and bounded pending-state waits exist. The secondary wait returns immediately on a RUNNING sample; a later shutdown or an unconfirmed/long transition still needs explicit recovery and vendor/service qualification. Do not count the whole shutdown-lifecycle finding as closed from fake-runtime tests alone.
- **AP #4 shares WIZ F4's code**, but that does not close the whole automatic preflight/layout finding. **AP #3 remains open** because its own restart caller ignores the saved original service states.
- **HTTPS #5 overlaps ENT F2**; passing --work-root during elevation does not establish certificate-store account identity.
- **HTTPS #19 is a different reader from PHP F12.** **AP #5 is a different preview from PHP F6.** Do not transfer component fixes to those paths without checking their callers.
- **BAK F2 is a backup scope problem**, not the rehearsal schema/table-name inventory fixed in PREP F1. **BAK F3 remains unsafe** despite earlier endpoint/IPv6 parsing improvements because client endpoint selection still comes from mutable configuration.
- **AP #6 / PREP F7**, **BAK F4/F16 / WIZ F8/F15**, and **AP #8/#11 / ENT F2/F7** should be fixed/tested as linked work while preserving their separate report IDs.

## Next implementation order

1. **BAK F3 first:** bind recovery-copy status/list/export/shutdown to validated source.json endpoint and private credentials; refuse missing/corrupt evidence. Test generated arguments and disposable dummy endpoints after deleting/editing my.ini. Never use production 3306 or send SHUTDOWN to a real install.
2. **Certificate/hosts and exposure safety:** HTTPS #1, #2 and #8. Add byte-preserving encoding/refusal fixtures, unmarked-certificate-reference/removal tests and protected-project-root checks. Use scratch hosts and the private certificate test store only.
3. **Recovery and preservation:** AP #1, WIZ F7/AP #5, BAK F2/F7/F8/F9/F13. Reconcile disk/run state and backup scope/completeness before allowing finalization to remove retained data. Include a documented disposable restore drill.
4. **Avoid downtime and unblock ordinary workflows:** HTTPS #3/#4/#7, AP #2/#3/#4, PMA F1/F2, MDB F3/F4/F7/F8, PREP F8/F9. Test persistence and restart failures at orchestration boundaries rather than only clean helpers.
5. **Remaining correctness/entry/UI work:** the complete ID inventory above and the progress document's existing queue. PHP F3/F4 remain open but no longer precede the newly surfaced production-targeting and preservation risks.
6. **Qualification:** alternate-user elevation/trust, real service states/ports, crashes at checkpoints, unreadable/disk-full/locked files, vendor message/config variants, DNS/browser behavior and non-ASCII paths. Local green gates do not replace these.

## Additional observations outside the 141-ID count

- BAK's key answers require documentation/qualification for live MyISAM dump consistency and a standalone-backup production restore procedure; there is currently no qualified restore flow to infer from the successful backup message.
- PMA's Step 3 retains a test-instance-marker authorization concern for Control Panel/portable installs with no services. Audit that shortcut independently of the CLI genuine-instance check already fixed under PHP F8.
- Coverage tables and ENT's extra observations include UI-only authorization, job-reservation/check-then-act gaps, skipped steps presented as done, partial test-instance cleanup and untested orchestration boundaries. Preserve those notes when closing a parent finding; they are not implicitly fixed by the numbered counts.

## Validation baseline for the next session

The existing batch-10 log records **682 passed workspace tests in total**, of which **613 are library tests in xampp-toolbox**; 20 are desktop-library tests and the remainder are CLI/integration suites. Eleven opt-in tests were ignored. The same complete gate passed Clippy, build, packaging, 23 fake-database protocol scenarios and **684 UI smoke assertions**. These totals agree with the consolidated review; 613 and 682 describe different scopes.

This reconciliation checked source excerpts, report IDs, stored validation logs, local document links and git diffs. It did not rerun executable tests or operate on real XAMPP, databases, services, hosts or trusted-root stores. No additional implementation batch has been completed by this documentation update.
