# Production launch gate

Recommended release gate for the current Windows desktop app and its shipped CLI, based on the [141-finding sixth audit](PASS6-FINDINGS-2026-11-05.md). Assumption: all current modes remain available. This document changes release priority, not application behavior or audit status. No feature has been disabled and no open finding has been closed by writing this triage.

Release triage dated 2026-11-06, using the existing implementation/validation baseline in the progress document. This is a proposed product release policy, not a new runtime qualification result.

## What the local/admin use case changes

The operator is trusted to administer their own machine. We do not need a SaaS permission model, hostile-local-administrator resistance, every possible XAMPP layout, automatic handling of every Windows restriction, or a seamless recovery UI for every unsupported setup before launch.

We still need the tool to act on the chosen install, preserve data and recovery evidence, keep rehearsal writes isolated, and describe success honestly. Elevation increases the impact of an accidental wrong-target operation. A local app can also expose keys/configuration over Apache's LAN listener. Administrator privileges do not make those outcomes acceptable.

The release rule is: **supported operations work; unsupported operations refuse before mutation; interrupted operations retain a tested route back.** Manual administrator steps are acceptable when they are explicit, bounded and qualified. Deleting journals by hand, guessing which database will receive SHUTDOWN, or losing the only retained data copy are not acceptable recovery procedures.

## Dispositions

| Class | Release decision | Open/partial report IDs |
| --- | --- | ---: |
| M — must address | Fix the unsafe/incorrect outcome, or disable the affected mutation path in every shipped GUI/CLI entry point. A visible warning alone does not close it. | 61 |
| L — limited launch support | The broad feature fix can wait if an enforced, tested restriction or a qualified manual recovery procedure makes the supported flow safe. Some cases already refuse safely and need only explicit scope/qualification. An unenforced warning is insufficient for destructive operations. | 32 |
| D — defer | Residual convenience, compatibility or diagnostic improvement can follow launch, provided the associated safe-failure/recovery qualification passes. | 18 |

These are **111 report IDs**, including overlapping causes and compound findings, not 111 independent implementation tasks. The 30 implemented findings still require the release qualification below. Audit status stays 30 implemented / 17 partial / 94 open; release disposition is a separate dimension. Parent IDs with mixed subparts are classified by their most consequential unresolved subpart; the notes below narrow the required work.

## Must-address work packages

Each package is a release checklist item. A package can be closed by a tested refusal/disabled feature where full support is not needed; it does not require implementing every suggested reviewer remedy.

- [ ] **M1. Correct targets and isolated rehearsals.** Bind recovery-copy clients to the validated recorded endpoint; refuse missing/corrupt evidence instead of falling back to production. Prove staging/config rewrites and WordPress content/temp paths cannot write into production. Unknown source process/layout evidence must refuse. Require an explicit production root for live CLI wizard actions. Refuse serving XAMPP roots, configuration, keys or datadirs as project folders. Covers BAK F3/F4/F5/F15/F16, WIZ F8/F15, ENT F5 and HTTPS #8. Test mutated/missing my.ini with disposable dummy endpoints, production sentinel files, path-boundary cases and protected project roots.
- [ ] **M2. Complete, truthful, restorable backups.** Correct schema coverage, file-copy evidence, latest-backup selection, failed-export handling, junction/exclusion accounting and COMPLETE/VERIFIED claims. Refuse insufficient/unreadable capacity before backup can fill the live install drive. Preserve corrupt manifests/catalogs/pins instead of replacing them silently. Supply and qualify a manual restore procedure; a new production-restore feature is optional. Covers BAK F1/F2/F6/F7/F8/F9/F10/F13 and the unnumbered restore/MyISAM-consistency observations. Test a restore into a disposable matching-version server including accounts/grants and user data; document live non-transactional-table consistency limits.
- [ ] **M3. Preserve user content and newer writes through finalize.** Detect or refuse stale previews and uncarried production content. Preserve phpMyAdmin SaveDir/UploadDir data before excluding tmp or deleting its retained copy. After a new MariaDB has run, identify retained newer writes and require informed review before finalization can delete that copy. Covers WIZ F7, AP #5, PMA F7 and MDB F14; re-qualify the implemented STO S1/WIZ F1/PHP F6 preservation guards. Full automatic merging is optional; a pre-stop blocker is sufficient.
- [ ] **M4. Recoverable state across modes and interrupted file operations.** Reconcile automatic runs with wizard rollback. Allow phpMyAdmin finalize-without-delete and recovery after pre-rename drift. Do not close failed/half-done tablespace repair or lose its backup/re-import responsibility. Keep recovery discoverable when settings are cleared or unreadable. Covers AP #1, PMA F1/F2, MDB F3/F8/F10/F11/F13 and ENT F1/F3. Kill/reload and persistence-failure tests must lead to a verified retry/rollback/manual recovery, never forced deletion of the only rollback copy or hand deletion of state files.
- [ ] **M5. Bounded service/child-process behavior and pre-stop gates.** Verify quiescence before offline writes; fail closed on unknown/pending states. Preserve original service intentions, or reject unsupported initial states before any change. Prevent crashed rehearsal children from creating unsafe later stops/swaps; use durable identity and cleanup/refusal, not name-based process killing. Bound live-production backup lock waits. Enforce remaining shared resource/layout gates before downtime. Covers WIZ F2/F10, MDB F10, PREP F8/F9/F10 and AP #3/#4. A disabled service may be unsupported; automatically starting a deliberately stopped service or calling an unknown process stopped is unacceptable.
- [ ] **M6. Safe certificate/hosts transactions.** Retain certificates still referenced by unmarked configs. Preserve hosts bytes and refuse ambiguous encodings. Restore independent files even if hosts is read-only, and distinguish file restoration from a failed restart. Do not renew away existing domain names or claim an authority was removed when cleanup was declined, malformed or failed. Propagate unreadable local-config files. Covers HTTPS #1/#2/#3/#4/#6/#12/#13/#19. Test scratch hosts, unmarked vhosts, locked/read-only targets and the next Apache restart; use the private certificate test store and disposable VM.
- [ ] **M7. Bind mutations to the displayed install/work/run and serialize them.** Block or safely reject root/work-folder changes while recovery is open; carry the intended context through elevation. Reserve jobs and acquire the required locks before checking/mutating shared state. A second window/CLI must not mutate a different run from the one confirmed. Covers ENT F1/F2/F3/F7, MDB F15, AP #10d/#11 and their linked state/catalog paths. Automatic discovery of every old work folder is optional if the supported fixed-folder flow is enforced and visible.
- [ ] **M8. Honest verification, parsing and completion.** A supported site's 2xx baseline cannot pass as an arbitrary redirect; redirects/HTTPS/body checks need meaningful comparisons. Preserve unreadable health-probe evidence. Reject PHP config syntax that the literal parser cannot safely edit. Report installed versus verified versus restored-but-unverified accurately, including CLI outcomes and whether services remain down. Complete/Keep must not describe the old install after rollback as a successful new install. Covers PREP F7/F15, AP #6/#7/#10b-c, PMA F6/F9c, PHP F3/F4, MDB F7, WIZ F16 and BAK F13. Detailed cosmetic errors and extra confirmation dialogs are not blanket requirements; correct destructive decisions and outcome labels are.

**Implementation order:** start M1 with BAK F3, then M6's certificate/hosts hazards, M2/M3 preservation, M4/M5 recovery, M7 context binding and M8 remaining verification. Group shared causes; do not treat a passing component helper as proof that every automatic/wizard caller is fixed.

## Supported-profile options instead of broad feature work

These are proposed restrictions for the first release, not claims that the present code already enforces them. Adopt only a profile that is actually checked in the library/command path before dangerous changes. If a restriction cannot be enforced/qualified cheaply, disable that new mutation path for launch while retaining recovery for existing journals.

| Area | Acceptable limited launch contract | What can wait / relevant L findings |
| --- | --- | --- |
| Install/services/layout | Standard service-managed XAMPP with a verified mysql/data layout. Reject unmanaged Control Panel processes, unsupported datadirs/links and ambiguous process evidence. Require a supported initial service state rather than repairing disabled-service setups automatically. | Portable installs and unusual layouts. BAK F12; L restrictions complement M1/M5. |
| Install/work paths and formats | Require qualified absolute paths, UTF-8 configs and a known-safe hosts encoding. It is acceptable to restrict install/work paths to ASCII until non-ASCII paths are qualified. Refuse unsupported inputs before stopping or rewriting anything. | ANSI/Unicode compatibility expansion, prepared-INI CRLF polish. PHP F12, MDB F16, STO S12, WIZ F6. A safe UTF-8-only hosts contract can close the encoding risk without a general encoding detector. |
| Work folders/accounts | One fixed work folder per install; same Windows identity for ordinary UAC elevation. Refuse changes while recovery is pending. Use the supported machine registry or refuse if it is unavailable; test-only override plumbing must not silently bypass production exclusion. | Work-folder relocation, registry-wide automatic discovery, alternate-credential CurrentUser trust. STO S10, HTTPS #5/#15, AP #8, ENT F8. Mandatory root/work/run binding remains M7. |
| Ports | Require free fixed rehearsal ports and reject unsupported full-upgrade production ports before downtime. Component modes may retain their already verified ports. | GUI port pickers and broad custom-port carry-over. PREP F6, PMA F9a, WIZ F9. Explicitly bound recovery-copy clients remain M1 regardless of profile. |
| Health/login/opcache | Require a usable baseline for Automatic mode; refuse before Stop or hand off to a qualified explicit manual-verification flow. Refuse unsupported phpMyAdmin endpoint/auth/opcache setups before swap. Untested/no-test-server preparation must not silently count as production-qualified. | Autopilot acknowledgement UI, 2FA/redirect variants and cache automation. AP #2, PMA F4/F8, PHP F10. A falsely verified outcome remains M8. |
| DB names / connection syntax | If an identifier/DB_HOST form is not supported, detect and reject it without omitting a database or claiming a complete check. | Full Unicode/name/host-syntax support. BAK F11, PREP F13. Narrow support does not excuse garbled discovery or skipped data under M2. |
| Restricted Windows environments | Capability checks must refuse unreadable/ambiguous process or service information. Report protected certificate-store state as unknown when it cannot be inspected; do not infer absent trust. | ConstrainedLanguage/PowerShell compatibility and read-only store conveniences. PREP F12, HTTPS #21. Unknown-to-stopped conversions remain M5 failures. |
| Slow shutdown / offline repair | A bounded wait may end with a durable, explicit pending recovery state and a qualified manual restart/recovery procedure. Unknown extra files must refuse restoration; a manual preserve/move-aside procedure can cover known temporary leftovers after qualification. Operator must not deliberately start external servers during offline maintenance. | Perfect unattended slow-stop completion, automatic temp-file guessing/cleanup and protection against a hostile administrator racing every write. STO S2/S3/S11. Existing per-file checks and retained backups remain required. |
| Retained/partial folders / disk exhaustion | Identify leftover incoming/displaced folders and their state, preserve their contents, and provide safe manual cleanup/recovery instructions. On a full drive, require space to be freed before claiming successful service recovery. Re-prepare/re-backup is an acceptable response to detected drift. | Automatic garbage collection and case-only-rename reconciliation. PHP F11, WIZ F5/F12. Do not auto-delete an unreviewed failed copy that might contain newer writes. |
| HTTPS names/removal | Use a qualified local-name/TLD policy, e.g. .test; block unsupported HTTP-only HSTS names. Check hosts conflicts before mutation. Keep recorded store/authority identity available for a qualified manual untrust procedure if the install disappeared. | Arbitrary hosts-file paths, all hostname combinations and install-independent cleanup automation. HTTPS #7/#11/#15/#16/#22. False cleanup success remains M6. |
| Expert/GUI-only paths | A feature may remain GUI-only. Finalize/delete still needs the selected run/root, explicit delete intent and the qualified command-path checks; apply the same contract to any additional shipped entry point. Validate path components before they can reach destructive path construction, or prove an existing guard dominates every caller. | Adding CLI features, redundant in-process authorization against a hostile admin, and resume convenience for missing optional counts. AP #9/#12. No UI-only hiding of an unsafe shipped CLI path. |

L items are not automatic waivers: record the restriction, enforcement location, refusal test and supported-path qualification before accepting it for launch. A documentation-only warning cannot make wrong-target or destructive behavior safe.

## Improvements that can follow launch

The D column below covers residual file-lock diagnostics and automatic retry polish, restoring a slow-shutdown tuning setting, hidden non-critical progress text, helper-tool cancellation during isolated preparation, richer phpMyAdmin restore causes and pre-swap typo detection, DNS/cache automation, junction project support, snapshot garbage collection, expiry/name/HSTS explanation polish, forward completion instead of a tested rollback after interrupted promotion, isolated review-package quality, and clearer safe-refusal messages.

Deferral is conditional: current failure must leave data/evidence intact and a qualified recovery route. If a VM test shows an alleged diagnostic issue hides a stopped service, unsafe partial copy, bad completion or unrecoverable state, promote that part to M. PMA F9 is M because of CLI outcome truthfulness; its port-picker and forward-resume subparts are L/D. WIZ F11's forward-resume improvement can wait if rollback is reliably available and the UI names that actual recovery route. PHP F10's inherited-warning comparison can wait; unsupported untested production readiness is handled by its L contract.

## Full disposition of the 111 unresolved report IDs

M/L/D refer to the unresolved part, including the mixed-part qualifications above. The source ledger remains the authority for implemented/partial/open status and report evidence.

| Prefix | M — address before launch | L — enforce/qualify a limited contract | D — residual work may wait |
| --- | --- | --- | --- |
| PHP | F3, F4 | F10, F11, F12 | F1 |
| MDB | F3, F7, F8, F10, F11, F13, F14, F15 | F16 | F4, F5, F9, F12 |
| PREP | F7, F8, F9, F10, F15 | F6, F12, F13 | F14 |
| PMA | F1, F2, F6, F7, F9 | F4, F8 | F3, F5 |
| STO | — | S2, S3, S10, S11, S12 | — |
| HTTPS | #1, #2, #3, #4, #6, #8, #12, #13, #19 | #5, #7, #11, #15, #16, #21, #22 | #9, #10, #14, #17, #18, #20 |
| WIZ | F2, F7, F8, F10, F15, F16 | F5, F6, F9, F12 | F11 |
| AP | #1, #3, #4, #5, #6, #7, #10, #11 | #2, #8, #9, #12 | — |
| BAK | F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F13, F15, F16 | F11, F12 | F14 |
| ENT | F1, F2, F3, F5, F7 | F8 | F6, F9 |
| **Count** | **61** | **32** | **18** |

## Release qualification checklist

- [ ] **Supported-path VM runs:** complete each enabled mode on a disposable service-managed Windows XAMPP, through its shipped GUI and applicable CLI boundary. Cover full Automatic and Advanced upgrade, PHP, MariaDB, phpMyAdmin, HTTPS/domains, backup and recovery copy. Verify the actual served sites and DB data, not just process start.
- [ ] **Restore proof:** restore the advertised backup scope into a disposable matching-version server, including user data and accounts/grants. Show what changes across engine versions; do not infer that raw mysql system-table import across versions is a supported restore. Record MyISAM/live-dump limits and the consistency method for the supported backup claim.
- [ ] **Interruption/failure proof:** kill/reload at stop, rename, repair/import and restart checkpoints. Inject journal-write failures, full/unknown-capacity drives, locked files/hosts, bad initial configs, pending/disabled services, foreign port owners and orphan rehearsal children. Every enabled destructive mode must end in verified success, untouched refusal, or explicit recoverable state with retained evidence.
- [ ] **Preservation/finalize proof:** edit/add data after preparation and after the new server has run. The tool must preserve/refuse/review that data; finalize must not erase unreviewed newer writes. Exercise automatic ↔ wizard rollback and no-delete finalization.
- [ ] **Scope-boundary proof:** test the enforced L restrictions, same-account UAC, exact-root confirmation, changed settings, a second window/CLI, unsupported identities/paths/layouts and corrupted state. Unsupported cases refuse; external intentional administrator interference is outside the supported maintenance contract.
- [ ] **Artifacts and local gate:** run the complete local gate, dependency checks for the supported Windows target, and install/uninstall the release artifact with correct versions. Record distribution integrity/signing decisions. Code signing is strongly recommended for a public administrator app; it is not a substitute for the functional gate, and a documented unsigned private pilot is a separate release choice.

Publish the supported profile, remaining D items, accepted L contracts and VM evidence together. Do not advertise universal compatibility or a fully verified migration when only a constrained/manual path was qualified.

## Optional smaller first release

If the all-mode gate is too large, an explicitly smaller release is reasonable: disable unqualified new mutations for Local HTTPS/domains, automatic full upgrade, offline storage/tablespace repair or standalone recovery-copy operations until their relevant packages pass. Keep recovery available for existing records. Hiding a button while leaving an unsafe CLI command enabled is not a scope reduction. PHP/MariaDB-only release scope still needs backup/preservation, service/rollback, binding and truthful-result checks; it does not inherit a waiver for shared defects.

No such scope cut is assumed or implemented here. The recommended next coding task remains BAK F3 under M1. This gate can shrink through enforced product scope, rather than requiring every compatibility enhancement in the audit to be implemented.
