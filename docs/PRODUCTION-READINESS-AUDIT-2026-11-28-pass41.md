# Production readiness audit, pass 41

> **STATUS: SOURCE REVIEWED AND REMEDIATED; LOCAL GATE AND RELEASE BUILD PASSED.** The audit found one high and three medium defects; the fixes are committed. Windows VM qualification remains pending.

- **Date:** 2026-11-28
- **Application:** XAMPP Toolbox 3.0.0 candidate on `feature/v3-components`. Initial source reviewed through `9267507`, starting after the 2.0.41 build commit `b9a3cef` (source `3d71d62`).
- **Method:** Read the repository instructions, [accepted risks](ACCEPTED-RISKS.md), [pass 40](PRODUCTION-READINESS-AUDIT-2026-11-27-pass40.md) and the B8 handoff. Traced Tomcat prepare, live switch and recovery, component power operations, FileZilla settings copy and verification, and Mailpit setup, update, task lifecycle, rollback, message backup and full-upgrade carry. Compared task parsing with actual Windows output and tested Tomcat deployment with cached binaries on a scratch install.

All local reproduction writes were inside the repository's scratch area. No writes were made to `D:\xampp`.

## Summary

| Severity | Count |
| --- | ---: |
| Critical | 0 |
| High | 1 |
| Medium | 3 |
| Low | 0 |

The high finding could leave Mailpit's live database incomplete after an update failure. The medium findings affected custom Tomcat deployments and Mailpit's scheduled task. The four fixes passed the local release gate. The 3.0.0 artifacts were built from clean source commit `ed6a00c809b911e06d1c26a4a6ed0f712de3e385`; `release-hashes.json` records their hashes and verified MSI payload. The canonical retry log is `.local-work/b8-release-3.0.0-retry1.log`. The library suite passed 1,486 tests with 17 ignored, and the workspace gate, audits, packaging regression and full UI smoke passed.

## H1. Mailpit update rollback can put a partial database in service

Before copying database files, the update persisted `data_backed_up=true`. If disk space ran out halfway through the copy, the old tree still held its intact `data` folder. Rollback moved that tree back into place, set aside the intact database and copied the incomplete snapshot over it. It could then restart the old executable and close the journal with missing messages. The original files survived in a failed-update folder, so recovery required manual intervention. [Update and rollback in the audited source](../src/mailpit_update/update.rs)

A separate interruption after the old tree had been renamed back into place caused recovery to skip database restoration. The old folder name was gone, so the retry skipped the function that also restored the snapshot. The live database could still have the new version's layout or could contain a partial restore.

**Remediation.** Commit `8033f1b` marks the snapshot complete after all copies succeed and before moving live data. Database restoration can resume after the old tree is back in place. It sets the current database files aside on each attempt and keeps the snapshot until the rollback journal closes. Regression tests inject failure during the snapshot copy, immediately after renaming the old tree back, and during database restoration. The 19 targeted Mailpit update tests and workspace Clippy passed during remediation. [Update regression tests](../src/mailpit_update/update_tests.rs)

## M1. Tomcat Prepare can deploy applications from an external Host directory

Prepare defaults to a test run without the operator's own web applications. The test copied the prepared server configuration, rewrote the listener ports and removed inline `<Context>` elements. It left each `<Host>` deployment path in place. A Host with an absolute `appBase` can therefore load and unpack a WAR outside the test tree, even with the own-apps option off. The affected install needs a custom deployment path, which is why this is rated medium. [Test configuration rewrite](../src/tomcat_update/server_xml.rs) and [test instance launch](../src/tomcat_update/test_instance.rs)

Reproduced the deployment with Tomcat 9.0.124 and Java 8. A scratch `server.xml` used the test ports and pointed its Host's `appBase` to a second scratch directory containing only `ROOT.war`. Running Tomcat's Bootstrap start command logged deployment from that directory and created `ROOT\index.jsp` alongside the archive. The full Toolbox CLI attempt reached test port selection and was stopped before it started Tomcat. No effects on an application database were tested.

**Remediation.** Commit `0c37667` confines Host deployment paths to the test base, uses the default Host for the stock ROOT and optional copied apps, and excludes inline and separate context descriptors from the test deployment. It binds both test listeners to loopback. A second native Bootstrap run using those rewritten paths deployed the test tree's ROOT, answered HTTP 200, and left the external directory with only its original WAR.

## M2. Mailpit's scheduled task lookup reads the wrong CSV field

The task lookup takes the second CSV field from `schtasks /Query /FO CSV /NH`. Windows puts the task path in the first field for that command. A successful listing therefore missed the existing Mailpit task. That broke operations that needed to find it and allowed registration with `/F` to replace an unrelated task of the same name. The separate verbose command did return a hostname first, as expected by the Last Result parser. [Task lookup and registration](../src/mailpit_update/task.rs)

A read-only lookup of the built-in SynchronizeTime task on Windows returned `"\Microsoft\Windows\Time Synchronization\SynchronizeTime","N/A","Ready"`. Adding `/V` returned the hostname before the task path. The unfiltered list returned an error in the sandbox, so the reproduction established the output shape for the same nonverbose format through a named task.

**Remediation.** Commit `da590eb` parses the first field, surfaces malformed output, and omits `/F` when the task is absent. An existing task that points at a different executable is refused. The regression fixture follows the observed Windows output.

## M3. Mailpit recovery can close its journal when Windows refuses to delete its task

The deletion helper returned the same error variant for a foreign task and for an owned task that Task Scheduler refused to delete. Setup rollback, Switch back to Mercury and Remove Mailpit treated that variant as a foreign task they could safely leave in place. When the task belonged to this install, the operation could close its journal while the startup task remained registered. Switch back could also clear the task name from its settings while the Mailpit executable and enabled task remained available at the next boot. [Task deletion](../src/mailpit_update/task.rs), [setup rollback](../src/mailpit_update/setup.rs) and [switch back and removal](../src/mailpit_update/back.rs)

The failure can be injected with the existing fake scheduler by setting `fail_delete` for an owned task and invoking Switch back to Mercury. The scheduler returns the same error variant used for a real `schtasks /Delete` failure.

**Remediation.** Commit `a40441a` distinguishes a foreign task from a scheduler error. Setup rollback, Switch back to Mercury and Remove Mailpit keep their journals open on a scheduler error. Regression tests cover failure and retry through all three operations. The 65 targeted Mailpit setup tests passed during remediation.

## Windows VM qualification

- Test real Service Control Manager start and stop, delayed automatic start restoration, and Control Panel process refusal for Tomcat, FileZilla and Mercury.
- Test the Tomcat service line change with real procrun settings and the selected JDK, including service restart, page verification and rollback. Also test the Control Panel path.
- Install FileZilla Server 1.x alongside the disabled XAMPP copy and verify the FTP port owner and greeting with the guided workflow.
- Register Mailpit's task on a clean machine and verify query, startup as Local Service, stop, disable, re-enable and deletion. Check the NTFS permissions on Mailpit's data and logs and confirm they are reapplied after full-upgrade promotion.
- Exercise full-upgrade carry with messages selected and with the default cleared, then verify Mailpit, the new install and the retained rollback copy.

## Verification

The final B8 source review covered failure-log excerpts, port-owner messages and the eight 3.0.0 version fields. Toolbox remains a standalone application.

- Failure reports include available, redacted excerpts from the relevant local server logs. The shared reader limits each excerpt to 40 lines and 8 KiB. Component switches capture candidate logs before automatic rollback. Rollback, recovery and post-cutover checks report logs from the restored server where available. Existing error classifications and cancellation behavior remain intact. [Failure-log reader](../src/failure_logs.rs)
- Port checks surface the owning program and PID when Windows provides them. The review traced full-upgrade preflight and quiescence, PHP and MariaDB test instances and rehearsals, phpMyAdmin checks, and Tomcat verification and Control Panel detection. Existing exemptions for the Toolbox test stack and messages about Windows-reserved ports are preserved. [Port helper](../src/ports.rs)
- The audit used targeted checks and scratch reproductions. The clean 3.0.0 release build and full local gate subsequently passed; see [the handoff](../NEXT_SESSION.md). Windows VM qualification is still required for the scheduler and service behaviors listed above.
