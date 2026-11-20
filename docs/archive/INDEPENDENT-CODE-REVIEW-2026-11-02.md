**Independent code review — 2 November 2026**

**Follow-up:** the seven findings below are addressed on `fix/independent-review-seven-issues`. See [implementation and validation](SEVEN-ISSUE-FIX-PLAN.md). The observations and verdict below preserve the original review of the input code.

**Verdict: not code-complete for production yet.** The normal workflows have substantial verification and recovery safeguards, and the runnable test suite is healthy. However, two high-priority recovery-state defects allow an unfinished production upgrade to lose its protection. Five further issues affect configuration recovery, multiple installations, process cleanup, or resource bounds. Fix these before treating the application as ready for VM acceptance.

This review used application source, tests, manifests, packaging configuration, and executable disposable probes. No previous audit, review, fix-plan, readiness-fixes document, or handoff was read. No subagents were used. Application source was not changed. The review did not stop or start the real XAMPP services, connect to production databases, or run vendor-dependent qualification against the live installation.

**1. P1 — New runs can replace recovery state for an unfinished live upgrade. Reproduced.**

Locations: [wizard session creation](../../src/cutover_wizard/session.rs#L217), [automatic preparation](../../src/autopilot/prepare.rs#L216), [automatic resume](../../src/autopilot/prepare.rs#L233).

`start_session` refuses an incomplete-promotion marker, but does not refuse an existing, successfully promoted session that has not been accepted or rolled back. It writes a fresh session with `promote_live_completed = false` and a newly selected rollback path. This is reachable through the desktop `cutover_wizard_start` command as well as the CLI.

The disposable probe saved an unaccepted promoted session with its original rollback directory present, then started another session with a different rollback path. Creation succeeded. The component-update guard subsequently allowed changes that it had blocked before the reset. The original session can survive temporarily as the previous-file backup, but normal loading selects the replacement; that backup is not an adequate lifecycle guard.

Separately, `start_prepare_with` saves a new automatic run without checking the existing cutover state. Changing the new run's rollback destination avoids the existing-directory input check. A probe replaced a `NeedsRollback` run this way: the new file had `cutover = None`, even though the fake executor stopped before performing real preparation. Automatic recovery requires a cutover record and can no longer offer recovery from that replacement run. `resume_prepare_with` also enters preparation without rejecting a live cutover; a normal completed preparation can reach `StartWizardSession` again.

**Required code:** enforce lifecycle checks in the library while holding both operation locks, before overwriting either file. Block new preparation, preparation resume, and wizard reset while production is promoted but unaccepted, interrupted, awaiting rollback, or awaiting a site-regression decision. Require explicit acceptance or successful recovery first. Preserve completed history in distinct archives rather than overwriting active recovery evidence. A reset of preparation-only state can remain available.

**Regression coverage:** exercise every live cutover state through start, resume, and wizard reset, including a different rollback destination. Assert that blocked calls preserve both recovery files byte-for-byte and never execute the first preparation task.

**2. P1 — Component mutations miss an incomplete promotion that the wizard detects. Reproduced.**

Locations: [shared full-upgrade guard](../../src/component_swap.rs#L108), [wizard's disk-aware detection](../../src/cutover_wizard/steps.rs#L1063), [promotion checkpoint](../../src/cutover_wizard/steps.rs#L978).

For a standalone wizard session, `open_full_upgrade` tests only `session.promote_live_completed && session.accepted_at.is_none()`. Promotion writes its intent marker, renames production, then saves the promoted flag. A crash or failed save between the rename and checkpoint leaves the older session with the flag false. The wizard already treats the surviving marker and rollback directory as evidence that production changed; the shared component guard does not use that evidence.

The probe created that persisted state. `promote_changed_production` returned true, while `ensure_no_full_upgrade_open` returned success. Therefore callers such as component switches and Local HTTPS/domains do not receive the intended recovery blocker. Their other checks may prevent some operations on a missing tree, but the central guard fails precisely when recovery evidence must take precedence; an independently restored or partially repopulated tree must not make the unfinished upgrade disappear.

There is a related fail-open case: `load_session` returns `None` for missing, unreadable, or unsupported sessions after its fallbacks are exhausted, and this guard treats that as no wizard upgrade. Existing recovery evidence must distinguish that condition from a workspace that never had a session.

**Required code:** share the wizard's disk-aware promotion/recovery predicate with `open_full_upgrade` and the install registry. Check incomplete-promotion and rollback-recovery evidence, not just the saved boolean. Treat unreadable or unsupported recovery state as a blocker. Preserve the existing stale-marker distinction so a marker written before a rename that never happened does not permanently block the workspace.

**Regression coverage:** simulate a crash after the production rename and before the session save, an in-progress rollback, corrupt primary/previous session files, and unsupported session schemas. Verify all independent production mutations refuse those states.

**3. P2 — Local domains for one installation erase another installation's hosts mappings. Reproduced.**

Locations: [global hosts markers](../../src/local_sites/hosts.rs#L8), [block replacement](../../src/local_sites/hosts.rs#L127), [per-install domain list passed to it](../../src/local_sites/mod.rs#L537).

All installations use the same begin/end marker in the system hosts file. Each add/remove operation replaces the entire block with only the sites from its current work folder. The install registry is keyed by installation, so two different installations do not conflict there.

The probe generated a block for `site-a.test`, then applied the second installation's list containing `site-b.test`. The first mapping disappeared. Removing the last domain from either installation can similarly remove the entire shared block. The existing entries outside the block remain intact; the interference is between this application's own installations/workspaces. Separate install locks also do not serialize writes to this single global file.

**Required code:** use stable owner-specific blocks, or one shared registry that renders the union of all owners' mappings. Protect hosts read/modify/write and restoration with a machine-wide hosts-file lock. Domain removal must remove only the requesting owner's entries. Preserve/migrate the existing block safely.

**Regression coverage:** two installation roots and work folders sharing one disposable hosts file, including add, remove-last, conflicting names, and a failure during one owner's update. Assert the other owner's mappings survive.

**4. P2 — Failed test-server startup can leave a running, untracked child. Reproduced for Apache; same pattern traced in MariaDB.**

Locations: [Apache child identity persistence](../../src/php_update/test_instance.rs#L351), [Apache readiness failure](../../src/php_update/test_instance.rs#L353), [MariaDB child identity persistence](../../src/mariadb_update/control.rs#L186). Compare the cleanup already implemented in [recovery-copy launch](../../src/recovery_copy.rs#L429).

After spawning Apache, `OwnedProcess::capture(...)?` and `process.save(...)?` can return before the child is cleaned up. Dropping `Child` does not terminate the process. The Apache readiness-timeout path also returns without stopping its child. MariaDB's instance startup has the same capture/save gap, although some later failures do stop the process.

The probe launched a purpose-built disposable HTTP-server executable and forced the identity-save destination to be unwritable by occupying it with a directory. `start()` returned an error, but the child remained alive and listening. The probe then terminated that exact child using verified process identity. No vendor executable or production service was used.

**Required code:** retain a mutable child handle and use a cleanup guard until identity persistence and readiness succeed. Every failure after spawn must terminate/wait for that child, removing tracking only after shutdown is confirmed. Keep identity checks when cleaning up through persisted ownership. Reuse the recovery-copy launch structure rather than maintaining divergent startup patterns.

**Regression coverage:** capture failure, identity-save failure, readiness timeout, and unexpected child exit for Apache and MariaDB. Verify no listening process survives an unsuccessful start.

**5. P2 — Configuration changes can succeed before their management state fails to save. Source-traced.**

Locations: [Local domains add](../../src/local_sites/mod.rs#L495), [Local domains remove](../../src/local_sites/mod.rs#L668), [HTTPS state checkpoint](../../src/local_https/mod.rs#L614), [production snapshots](../../src/production_backup.rs#L33).

The Local domains write/restart transaction finishes before `local-sites.json` is saved. If that save fails, the command reports failure while Apache and hosts already contain the new domain. On retry, the old state supplies the domain list, so a subsequent operation can discard the live domain. Removal has the reverse inconsistency; deleting the last state file also discards errors.

Local HTTPS similarly writes certificate files, edits configuration, restarts/verifies Apache, then saves `local-https.json` outside the guarded rollback block. A state-save error leaves the live HTTPS change in place without a reliably matching management record. An existing record can still name the old authority while the server uses the new certificate.

The persistent production snapshots are useful for manual recovery, but there is no durable operation record that tells startup to reconcile these particular changes. This finding concerns ordinary I/O failures as well as crashes, and does not depend on inventing a malicious actor.

**Required code:** include management-state writes/deletes in the transaction. Persist an intent record and snapshot references before the first live change; commit the matching state only after verification; retain recoverable pending state when commit or restoration fails. On startup, offer recovery/reconciliation before another configuration mutation. Never claim a failed commit left everything unchanged unless restoration was confirmed.

**Regression coverage:** inject state-file write/delete failures after successful Apache/hosts/certificate changes and simulate process interruption between those writes. Verify either the old state and files are restored together or a recoverable pending operation remains.

**6. P2 — Failed certificate trust removal archives the only active retry state. Source-traced.**

Location: [Local HTTPS removal](../../src/local_https/mod.rs#L835).

When `store::remove` fails, removal records a `trust_error` but still moves `local-https.json` into reports. `load_state` subsequently finds no active setup, so the normal remove action cannot retry removal of the still-trusted authority. The archived record preserves the public authority bytes for manual intervention, but the app has discarded its active cleanup responsibility.

**Required code:** keep a durable pending-trust-removal record until the authority is confirmed absent from its recorded store. Let the UI retry that cleanup independently of restoring Apache defaults. Archive only after cleanup completes, or retain an explicit pending tombstone that remains discoverable after restart. Report the partial result clearly.

**Regression coverage:** force certificate-store removal to fail, restart/reload state, then retry successfully. Assert the authority's identity/scope survive and are removed only after confirmation.

**7. P2 — Health checks apply their body-size limit after downloading the entire body. Source-traced.**

Location: [HTTP body matching](../../src/health.rs#L402).

For a probe with a required body string, `resp.bytes()` buffers the full response, then `bytes.len().min(MAX_HTTP_BODY_BYTES)` limits only the slice searched. The declared 256 KiB limit therefore does not bound the download or memory allocation. A large local response can exhaust memory during the post-promotion health check, interrupting the process at a particularly sensitive point. The HTTP timeout limits duration, not the number of bytes received within it.

**Required code:** read at most the configured byte cap, optionally one extra byte to detect overflow, using a bounded streaming reader. Define whether oversized responses fail explicitly or search only the bounded prefix; do not first collect an arbitrary-size response.

**Regression coverage:** disposable servers returning a large content-length response and a large chunked response. Verify bounded bytes consumed/memory use and the expected health result.

**Validation and limits**

- `npm run build`: passed, including TypeScript checking and production Vite output.
- `npm run test:ui`: all smoke checks passed. These exercise the compiled UI with mocked IPC; they do not prove actual Tauri/service behaviour.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed.
- Initial `cargo test --workspace --offline`: the library reported 487 passed, two failed, nine ignored. The failures were private Windows certificate-store access denied and PowerShell process enumeration failure in the sandbox. Neither is evidence, on its own, of an application defect.
- Re-running the workspace while excluding those two environment-sensitive tests: 546 passed across the reported suites, 11 ignored, two intentionally excluded. The subprocess lock test also runs its own nested test invocation. No remaining suite failed.
- Packaging failure regression: passed using a process-local PowerShell execution-policy override; it verified build failure propagation, refusal to copy a stale executable, and working-directory restoration.
- Disposable probes confirmed findings 1–4. [Probe source](../../.local-work/independent-review/probe.rs), [helper source](../../.local-work/independent-review/child.rs), and [recorded results](../../.local-work/independent-review/results.txt) are retained under the ignored local-work directory. Findings 5–7 are traced from the error paths; their live failure injection remains to be added.
- No real-stack/vendor-dependent ignored qualification, VM end-to-end run, installer acceptance, or current vulnerability-database audit was completed. The new report is the only tracked-file change; probes/logs/build output remain ignored.

**What is already solid in the inspected code**

Pinned/hash-checked releases, archive checks, source/prepared-file inventories, separation of work and production paths, OS-backed operation locks, scoped production authorization, identity-aware process management, promotion intent markers, and component rollback journals are substantive safeguards. The report does not treat their mere presence as proof of every failure path; the findings identify gaps between them. There is no reason from this review to rewrite the application or start its design over.

**Code completion and acceptance**

First fix recovery lifecycle preservation and disk-aware cross-workflow blocking (1–2). Then fix global hosts ownership, child cleanup, and durable configuration/trust cleanup (3–6); bound health response reads (7). Add the targeted failure-injection regressions above and rerun the existing gate. Enable the existing CI gate for pull requests/pushes when preparing release so these checks cannot silently drift; its current trigger is manual only.

After that, perform your planned VM qualification on a clean, explicitly identified build: install/elevate, all update modes, production cutover, rollback/recovery, restart after forced interruption, locked files, low disk space, and multiple installations. Run the vendor-dependent database/rehearsal tests in that disposable environment as well. The two Windows tests excluded here should pass there. Passing those checks would provide the remaining runtime evidence; this source review cannot certify it in advance.
