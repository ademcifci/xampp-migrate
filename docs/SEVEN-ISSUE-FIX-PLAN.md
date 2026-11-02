**Branch: `fix/independent-review-seven-issues`**

1. Preserve active full-upgrade recovery state. Guard new preparation, resume, and wizard reset under operation locks; archive closed histories before replacement. Add state-matrix regressions.
2. Share disk-aware recovery detection between wizard, components, and the install registry. Refuse unreadable recovery evidence; distinguish completed rollback/stale intent from pending recovery.
3. Give hosts mappings stable installation owners and serialize the complete hosts transaction, including restoration. Migrate legacy mappings without removing another owner's names.
4. Guard spawned test children until identity persistence and readiness succeed. Exercise failure cleanup with disposable children.
5. Journal configuration transactions with durable snapshot references, including management state. Recover pending changes before further mutation, retain evidence on failed restoration, and surface pending recovery on status screens. Include HTTPS changes made by Local domains in the same transaction.
6. Retain discoverable certificate cleanup state across failed trust removal and restart; retry without replaying completed Apache restoration.
7. Bound health-response reads before allocation; test content-length and chunked responses.

Validation: targeted regressions after each group, followed by workspace tests, Clippy, frontend build, UI smoke, and packaging regression. Keep real production services untouched; vendor/VM acceptance remains separate. Record actual results and any environment restrictions here when complete.

**Completed implementation**

| Finding | Change | Regression evidence |
| --- | --- | --- |
| 1 | New preparation, resume/continue, and wizard reset refuse active live recovery under operation locks. Replacement preserves the previous history in reports. | Live cutover state matrix preserves the run/session bytes and executes no preparation tasks; unaccepted wizard promotion refuses reset. |
| 2 | Components and the install registry use checked session loading and disk-aware promotion/rollback detection. Unreadable or unsupported evidence blocks mutation; verified stale promotion intent can be cleared before reset. | Rename-before-checkpoint, pending rollback, corrupt/unsupported session, and stale-intent cases. |
| 3 | Hosts blocks have stable installation owners. Hosts transactions and recovery hold the global hosts-file operation lock. Legacy migration claims only names from saved site state. Recovery merges this owner's mappings into the current hosts file. | Multiple installations, conflicting names, remove-last, partial legacy migration, malformed markers, and recovery after another owner's edit. |
| 4 | Apache and MariaDB instance startup retain the actual child handle in a cleanup guard until ownership persistence and readiness succeed. | Disposable listening children are terminated after capture, persistence, and readiness failures. |
| 5 | Local HTTPS/domains use durable transaction intent and hash-verified snapshots, including app state. Nested HTTPS work belongs to its enclosing site transaction; trust changes wait until the configuration commits. Standalone HTTPS snapshots exclude hosts. Both screens expose typed-confirmation recovery, including when no setup state was saved. | Metadata-save obstruction, failed restoration/restart, crash/reload recovery, nested commits, snapshot corruption, wrong-install recovery, recovery UI confirmation, and HTTPS recovery with an unusable hosts path. |
| 6 | HTTPS state retains pending removal and retired-authority identities until store cleanup succeeds. A retry skips already completed Apache restoration. Renewals and scope changes retain cleanup identities. | Injected store denial, reload, retry and archive, plus UI checks that pending cleanup keeps Remove available and hides re-trust/new setup. |
| 7 | Health checks read at most 256 KiB before searching the response prefix. | Counting-reader cap and HTTP content-length/chunked responses. |

The UI runner now launches the repository's pinned Vite process directly on a fresh loopback port and closes its child/pipe handles during cleanup. This prevents a surviving server's cached frontend modules from invalidating subsequent smoke-test runs or keeping a completed runner alive. `XM_TEST_SCENARIO=local-recovery` selects the new recovery smoke cases for focused debugging; the default gate includes every scenario.

**Final validation**

- Workspace tests: **561 passed**, excluding the nested lock-test child invocation; **11 existing qualification tests ignored** and **two environment-sensitive Windows tests explicitly excluded**.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: passed.
- `npm run build`: passed, including TypeScript checking.
- `npm run test:ui`: the full suite passed against a fresh Vite process, including the new recovery and trust-cleanup scenarios.
- Packaging failure regression: passed.
- `git diff --check`: passed.

The two excluded tests are `local_https::store::tests::adds_finds_and_removes_in_a_private_store` and `recovery_copy::tests::the_source_must_be_a_stopped_xampp_tree_apart_from_production_and_work`. The original review established certificate-store access denial and unavailable Windows process enumeration in the restricted execution environment. Their tests were not weakened or changed to conceal those restrictions.

No production XAMPP services or databases were used. Real vendor-stack qualification, installer acceptance, and VM end-to-end/failure testing remain outstanding as planned.

**Operator behaviour after interruption**

Local HTTPS and Local domains show **Restore interrupted changes** when a configuration transaction is pending. Confirm the installation folder to restore the saved configuration/state, preserve other installations' hosts mappings, test Apache's configuration, and restart Apache. A failed restoration keeps its intent and snapshots so it can be retried after resolving the underlying I/O or service problem. CLI add/apply/remove actions also restore pending configuration before accepting a fresh mutation and ask the operator to retry after restoration.

If Apache's previous HTTPS settings are already restored but Windows certificate removal failed, Local HTTPS retains **Remove it** and reports **Certificate cleanup pending**. Repeat Remove to retry trust cleanup; the active state is archived only after cleanup succeeds. Certificate identities also remain discoverable if trust was added immediately before an interrupted state save.

CLI certificate removal returns a failure exit code while trust cleanup remains pending and does not report an archive path until the state was actually archived. A cleanup-only retry does not claim it restarted Apache.
