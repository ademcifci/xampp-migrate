# Production readiness recheck — MariaDB repair/exclusion addition

Date: 14 November 2026 (Australia/Sydney).

**Verdict: ready for candidate VM acceptance; production readiness is not yet confirmed.** No new Critical or High production-code finding was established in the reviewed change. The standard gate passes, and a new probe against a real disposable MariaDB confirms the export-failure/repair-result/exclusion/verified-backup path. The current release artifacts do not contain this addition, and the previously open service-managed VM acceptance gate remains open.

**Release follow-up:** 1.0.17 has now been built from clean source `c6ed5c39488b86d10b5072404aa9b435b0c22027` with `scripts/build-gui-release.ps1`, without skips. The complete gate passed again. All three artifacts match the updated manifest and their build outputs; the CLI reports 1.0.17. This closes the artifact-provenance gap described in the original review below: the new MSI contains the addition. The stale opt-in test and service-managed VM acceptance items remain open. Build log: `.local-work/release-1.0.17-build.log`.

## Candidate and scope

Later follow-up: [the local-domain/component-page readiness review](PRODUCTION-READINESS-LOCAL-DOMAINS-2026-11-14.md) updates the optional real-stack fixture and closes the stale-assertion qualification item below. Running its remaining assertions exposed a genuine preparation-resume credential defect, fixed and verified there. The exact-MSI/service-managed VM qualification gate remains open.

Reviewed HEAD: `51bb24b` (release manifest for source `41b87da`, version 1.0.16), plus the uncommitted MariaDB-only repair/exclusion change. This is a change-focused review against the previous 11–14 November audit/remediation baseline, not another independent line-by-line audit of every unchanged mode.

Reviewed the new `src/mariadb_update/failed_exports.rs`, SQL-backup creation/reuse/coverage in `switch.rs`, the three new Tauri commands and their authorization/job handling, the MariaDB screen and shared failed-export controls, and the existing repair/server-identity and backup/verification implementations they call. Rechecked the R14-01–04 remediation boundaries in carry-forward, display comparisons and automatic failed-export repair. Exercised the whole workspace and browser suite, including the unchanged flows.

This review adds this report and `tests/readiness_mariadb_exports.rs` only. It does not change application behavior, build an MSI, install/uninstall the app, or control production services. Real-engine work used copied vendor programs with disposable data on loopback; no production database was queried or changed. The repair probe deliberately creates an orphan table only in its own temporary database. No hosts file or trusted-root store was changed; the normal tests use their private certificate store.

## Results requiring action

| Item | Priority | Evidence and consequence |
| --- | --- | --- |
| Exact-candidate release qualification remains open | Release gate; carries forward R14-05 / PR-07 / A6-01 | The latest supplied VM session identifies 1.0.16 and reaches the SQL-backup refusal twice. It proves a safe refusal, not successful upgrade, rollback or crash recovery of the new flow. |
| Existing opt-in real-stack test has a stale backup assertion | Low code/test maintenance; blocks that qualification test | `tests/real_stack.rs:184` expects one database. With the real XAMPP 8.2.0 template, the current backup correctly exported four: the fixture and the non-ephemeral system databases. The test fails with `left: 4, right: 1`, before its import/restart assertions. The standard gate ignores this test. This is a test expectation failure, not evidence that backing up system databases is a defect. |
| Current MSI predates the reviewed addition | Release provenance gate | `release-hashes.json` still records clean source `41b87da`, version 1.0.16. All three artifacts match their recorded sizes/hashes, but the new feature exists only in the working tree. Passing source checks cannot qualify that old MSI as containing the addition. |

Update the real-stack test to assert the intended all-databases scope, successful exports and inclusion of `mysql` and the fixture database, rather than a user-only count. Then rerun the entire opt-in test and investigate any later failures. This review leaves the original test unchanged so the observed failure remains reproducible.

## Safety boundaries checked in the new path

- Every selected database must actually have a failed export in the recorded backup. Only the recorded corruption signature can authorize repair or exclusion; disk-space/authentication failures, healthy databases and duplicate choices are refused before repair or decision persistence.
- Production and work locks cover validation, repair and persistence. Component/full-upgrade/storage/tablespace recovery and installation-registry conflicts block the resolver. Repair requires an installation-bound authorization; the desktop constructs it from elevation and the typed folder. The real repairer rechecks server identity immediately before launching the tool. A positive different-server identity cannot be overridden.
- Decisions bind to installation, target version and preparation timestamp. A different preparation does not inherit them. The resolver checks the displayed backup path against current state before applying choices. Writes are atomic.
- The switch requires complete exports and exact database coverage after subtracting only the confirmed exclusions. A reused backup must have the same exclusions, acceptable age and verified SQL files. A fresh backup is verified before the service-stop step. SQL-only backups do not become the full-upgrade latest-backup pointer.
- Applying choices does not start the switch. The screen reports remaining damage, confirms exclusions and offers retry. Exclusion narrows the SQL backup only; the physical upgrade still includes those files, with the original MariaDB folder retained for whole-server rollback.
- Shared UI changes add optional labels. Automatic mode retains its defaults; its repair/exclusion browser checks and the other component/full-upgrade checks pass.

The source review and tests above did not establish a new bypass of the backup gate, wrong-target repair, or change to PHP/phpMyAdmin/full-upgrade mutation behavior. They are not a guarantee against every unsupported layout or external administrator action.

## Validation performed

| Check | Result |
| --- | --- |
| `scripts/check.ps1 -IncludeUiSmoke` with this repository's `target` | Passed, without skips |
| Core library | 879 passed, 13 opt-in tests ignored |
| Desktop library | 32 passed |
| Remaining workspace/CLI/integration suites | Passed; includes 13 automatic cutover and 17 automatic preparation tests |
| Workspace Clippy, all targets, warnings denied | Passed; rerun after adding the new real-engine probe |
| TypeScript/Vite production build | Passed |
| Browser smoke | All checks passed, including repair/exclusion/apply/retry and unchanged automatic/component flows |
| npm audit, moderate threshold, including dev tools | 0 vulnerabilities reported |
| cargo audit, Windows x86_64 | Passed with the six existing allowed warnings visible |
| Packaging failure regression | Passed |
| PHP storage-repair protocol fixture using vendor PHP | All protocol cases passed; fake database calls only |
| New `readiness_mariadb_exports` real-engine probe | Passed, explicitly enabled |
| Existing `real_stack` opt-in test | Failed at the stale database-count assertion described above |
| Release artifact hash/size checks | All three match the current release manifest; none contains this addition |

The new real-engine probe uses MariaDB from the supplied XAMPP 8.2.0 vendor archive. It creates healthy fixture rows and an account/grant, reproduces an orphan `.frm`/error-1932 export failure, calls the actual shared repairer and verifies that unresolved damage is reported, applies exclusion through the new resolver, reloads the decision and takes a fresh backup with confirmed-corrupt scope. It verifies the remaining SQL files, confirms that the `mysql` dump contains the fixture account, and checks the healthy source row remains intact.

Its preparation/failure evidence is seeded as a test fixture. It does **not** exercise release pinning, actual preparation, Tauri elevation, the SCM stop/start boundary, a cross-version engine swap, rollback/finalization, or restoration of the SQL into another server. It cannot close those acceptance items.

Additional exploratory configuration run: the three `real_install` tests were pointed at the raw extracted vendor tree. Carry-forward parsing and full-upgrade isolation passed; the PHP test-instance test refused the vendor's unconfigured `/xampp` and `\xampp` roots. This input is a vendor template, not a configured installed XAMPP. The refusal prevented starting an unsafe copy; it is not counted as proof that an installed supported profile fails, nor as a successful installed-profile qualification. Rerun these checks against the configured disposable VM installation.

The Rust warnings concern `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib` and `rustix`, matching the prior recorded warnings. No claim of zero advisory warnings or a new independent platform-disposition audit is made here.

Evidence logs (local, ignored by Git):

- `.local-work/readiness-mariadb-exclusions-check.log`
- `.local-work/readiness-real-exports.log`
- `.local-work/readiness-real-stack.log`
- `.local-work/readiness-vendor-configs.log`

## Bounded path to sign-off

1. Correct and pass the stale real-stack qualification test. Retain its actual import/restart results, and run the installed-profile config checks on the disposable VM.
2. Commit/version the candidate and build only with `scripts/build-gui-release.ps1`, without skips or dirty-source allowances. Check the new manifest and all artifact hashes. Qualify that exact MSI.
3. On the service-managed Windows VM, exercise the new MariaDB screen with healthy exports, failed repair followed by exclusion, successful repair of a repairable table, a non-corruption failure, app restart after saving choices, and a fresh preparation that resets exclusions. Confirm retained SQL scope and rows/accounts, then complete switch, new writes, rollback and finalization. Check cancellation before the stop and interruption/recovery at the existing service/swap boundaries.
4. Close the earlier all-mode supported-profile acceptance items in [PRODUCTION-LAUNCH-GATE.md](../PRODUCTION-LAUNCH-GATE.md), using actual VM results rather than unit/UI checks. The prior full-upgrade, component, restore, HTTPS/domain and recovery acceptance requirements were not invalidated or satisfied merely by this addition.

Until that evidence is recorded, the defensible status is **local regression and focused real-engine checks passing; exact-release production sign-off pending**.
