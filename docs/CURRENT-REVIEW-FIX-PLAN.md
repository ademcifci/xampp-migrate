# Current review fix plan

Scope: the six findings in [the current review](CURRENT-CODE-REVIEW-2026-11-02.md), plus its dependency and CI follow-up. No production services or databases are used for implementation tests. VM qualification remains separate.

1. Share MariaDB slow-shutdown/log verification between component and full upgrades. Persist full-upgrade shutdown evidence bound to the session and stop, and require it before snapshot/promotion on series changes. Test failure ordering and stale evidence.
2. Persist rollback service-restart responsibility separately from file restoration. Retry starts after reload without repeating the swap, block independent changes until recovery completes, and surface pending recovery on launch/status. Test both start failures and interruption.
3. Make cross-work-folder journal and local-configuration reads fail closed. Test unreadable and corrupt records while preserving missing/closed-state behavior.
4. Keep ownership of MariaDB rehearsal children throughout their lifetime, persist identities for recovery, and confirm termination before removing scratch data. Test startup and graceful-shutdown failures with disposable children.
5. Lock before loading the MariaDB rollback journal. Add a concurrency regression proving finalization is observed before any service action.
6. Block new phpMyAdmin storage mutations during a pending full upgrade, while preserving recovery of an existing repair. Test public mutation guards across recovery states.
7. Update the vulnerable Vite development dependency and review Rust audit warnings by target. Enable CI on pull requests and main/master pushes, with dependency auditing that distinguishes informational warnings from vulnerabilities.
8. Run targeted regressions, then the workspace tests/lint, UI build/smoke, packaging regression and dependency audits. Record exact results and any environment restrictions here.

Status: all six findings implemented and local validation passed on 2 November 2026. VM qualification remains outstanding.

## Implemented behavior

| Finding | Change |
| --- | --- |
| 1. Upgrade shutdown | Component and full upgrades share the slow-shutdown/log verifier. Full series upgrades set/read back mode 0 before stopping services, require newly appended clean-shutdown evidence, and save a unique proof referenced by that stop's session history. Snapshot and promotion refuse missing, stale, changed-log or other-session evidence. Log reads are bounded and hashes stream from disk. |
| 2. Rollback restart | The restore journal separately records file restoration and successful service restart. Reloaded retries verify the original directory identity and retry starts without another stop/swap. Independent changes and wizard reset stay blocked until recovery completes. CLI/desktop session status includes pending recovery; the desktop offers to reopen Advanced recovery at launch. Automatic recovery also recognizes this state. |
| 3. State read failures | Only NotFound means absent state. Existing component journals that cannot be read block claims from other work folders. Checked HTTPS/domains loaders preserve read/parse errors, including during local mutations; registry LocalConfig claims block corrupt/unreadable management records. |
| 4. Rehearsal lifetime | Rehearsal servers retain the original child handle through startup and their whole lifetime. Every early exit terminates/waits for the child. Ownership is saved beside old/new rehearsal ini files. A later preparation reconciles those identities before deleting/replacing binaries/data or reusing the port. Unconfirmed cleanup retains recovery records and scratch files. |
| 5. Rollback locking | MariaDB rollback now takes install/work locks before loading its journal and resolving service control, then retains them through the action. Concurrent finalization cannot invalidate a previously read journal. |
| 6. Storage guards | New phpMyAdmin table creation and storage repair refuse pending full upgrades in the same work folder. An existing repair can recover for its recorded version; a completed repair cannot bypass the new-operation guard. |

Legacy rollback records without the new restart field are interpreted using completed rollback history. A record with restored files and no completed restart remains recoverable. Original retained/displaced directories remain available; these changes do not authorize deleting a production installation.

For a rehearsal interrupted by an application crash, retry preparing its recorded MariaDB version using the same installation/work folders. Preparation verifies and stops that recorded child before rebuilding the scratch copy. Corrupt or mismatched ownership evidence blocks cleanup for manual inspection.

## Dependency and CI changes

- Vite updated from 6.4.4 to 6.4.5, including the declared minimum and lockfile. npm audit reports zero vulnerabilities, including development dependencies.
- Tokio updated from 1.53.2 to 1.53.3. The Cargo.lock change is limited to that package's version/checksum; unrelated dependencies were retained.
- A refreshed Rust audit reports zero vulnerability-list entries and no remaining Tokio unsoundness warning.
- Remaining informational warnings concern `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive` and `glib`. `cargo tree --workspace --target x86_64-pc-windows-msvc` confirms those packages are absent from the supported Windows dependency graph. They remain in the cross-platform Tauri lockfile; no advisory is suppressed. Removing or replacing unsupported-platform framework dependencies is outside the Windows product's fix scope.
- CI now runs the established Windows gate on pull requests, main/master pushes and manual requests. A separate job runs npm/Rust audits; vulnerabilities fail the job, while informational Rust warnings remain visible. Workflow permissions are read-only. The workflow has been updated locally; a hosted Actions run has not been triggered from this workspace.

## Regression coverage

Nine new behavioral regression tests plus a disposable child helper cover:

- mode verification errors, old/truncated/changed logs, shutdown ordering and session-bound proof;
- MariaDB/Apache restart failures, interruption after restore, legacy saved state and retry without another swap;
- read errors in every component journal and corrupt/unreadable HTTPS/domains state across work folders;
- early rehearsal returns, failures in each shutdown SQL/client command and mode verification, with actual disposable child/port cleanup;
- process-identity query failures preserving recovery responsibility instead of being treated as a stopped server;
- finalization attempting to race controller resolution, and rollback refusing a finalized update before service control;
- both public storage-mutation entry points across wizard/automatic recovery states, plus recovery of an existing legacy repair.

The UI smoke suite also verifies the pending-rollback launch prompt and Advanced recovery navigation. Existing process-startup failure tests continue to cover identity capture/save/readiness cleanup through the shared child guard.

## Validation

| Check | Result |
| --- | --- |
| Full `scripts/check.ps1 -IncludeUiSmoke` | Passed with normal Windows access |
| Final Rust workspace tests | 573 top-level passed, 0 failed, 11 existing opt-in tests ignored, no exclusions; the subprocess lock test also runs one nested successful invocation |
| Final workspace/all-target Clippy with warnings denied | Passed |
| TypeScript and Vite production build | Passed with Vite 6.4.5 |
| UI smoke | All assertions passed, including the new rollback-restart launch checks; runner exited successfully |
| Packaging failure regression | Passed |
| npm audit | 0 vulnerabilities |
| Fresh Rust advisory audit | 0 vulnerability-list entries; unsupported-platform informational warnings remain as described above |
| `git diff --check` | Passed |

The final process-identity hardening was followed by a fresh Rust workspace run and Clippy pass. UI/build/packaging changes had already passed the complete gate. Both previously sandbox-restricted tests (private certificate store and PowerShell process enumeration) passed with normal Windows access. No antivirus settings were changed.

Validation logs are retained in `.local-work/current-fix-full-gate.log`, `.local-work/current-fix-final-rust.log`, `.local-work/current-fix-final-clippy.log`, `.local-work/current-fix-npm-audit.json` and `.local-work/current-fix-cargo-audit.json`. The initial new locking-test fixture omitted the fake Apache/PHP/htdocs directories; that fixture was corrected before the successful full-gate run.

VM/vendor qualification remains required: install/elevation; all update modes; real engine series changes; mode 2/crashed shutdown; restart after interruption at each rename/checkpoint; failed service starts; low disk; locked files/antivirus; multiple work folders/installations; rollback/finalization races. The existing eleven ignored vendor/network qualification tests have not been enabled here. No production service or database was changed during implementation or validation.
