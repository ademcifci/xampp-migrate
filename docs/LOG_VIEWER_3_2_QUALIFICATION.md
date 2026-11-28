# Logs 3.2 pre-build qualification

This records the service/runtime and file-trust qualification on 2026-11-28.
It qualifies the 3.2 configured-destination viewer. It does not claim that an
on-disk configuration is the exact configuration an already-running process loaded.
The UI, CLI and exported coverage make that distinction explicit.

## Runtime contract and evidence

| Case | Qualified behavior | Evidence |
| --- | --- | --- |
| Service inventory | Local native SCM only; bounded inventory, exact executable paths, no probes of unrelated/remote paths | [Runtime fixtures](../src/log_viewer/sources/tests/runtime.rs), workspace service tests |
| MariaDB registration | Supported absolute first defaults-file argument, optional matching service name; quoting/case and both executable names supported | Runtime fixtures |
| MariaDB custom service group | A custom matching group is explicitly unresolved, never silently ignored; stock MySQL's client group is not treated as server configuration | `custom_mariadb_service_groups_are_not_silently_ignored`; [MariaDB service group selection](https://github.com/MariaDB/server/blob/10.4/sql/mysqld.cc) |
| Apache registration | ConfigArgs precede ImagePath arguments; supported config/root/condition overrides feed bounded config traversal | [Apache fixtures](../src/log_viewer/sources/tests/apache_runtime.rs) |
| Apache definitions/defaults | Command definitions are conditions, not invented path values; missing proven config location/global defaults and inline directives are unresolved | Apache fixtures |
| Tomcat registration | Known Bootstrap/JVM/JULI properties select both streams and custom config/base for wrappers 9/10/11 | [Tomcat fixtures](../src/log_viewer/sources/tests/tomcat_runtime.rs) |
| Tomcat ambiguity | Explicit environment injection, agents, custom managers, extra commands and conflicting Java-9 paths are unresolved | Tomcat fixtures |
| Registry values | Real native reads of temporary per-user keys verify missing values, exact types, malformed UTF-16, expansion refusal, size bounds and cleanup; conflicting views are rejected | [Registry fixtures](../src/log_viewer/sources/runtime/registry.rs) |
| Missing/unreadable registrations | Configured-only fallback is explicit; no proof of a stopped/absent manual process is inferred | Runtime/Apache/Tomcat fixtures |
| Active process/startup state | No active-process attestation is claimed. Service-start arguments, inherited environment and pre-edit loaded settings can differ | Backend `configured_paths_only` coverage and full UI smoke assertion |

These unresolved/unsupported modes are qualified support boundaries, not pending
3.2 implementation tasks. A mode that needs an unproven base, external config,
unsupported directive or ambiguous override does not silently become a verified
active log source. Adding broader runtime inventory is a separate feature.

## Trust contract and evidence

| Boundary | Qualified behavior | Evidence |
| --- | --- | --- |
| File/path identity | Local regular files; rejected network/device/ADS/reparse paths; held ancestor guards; identity rechecked on open | [File fixtures](../src/log_viewer/files/tests.rs) |
| External approval | Exact canonical path/identity, current session only; replacement/sibling/session changes need fresh review | [Approval fixtures](../src/log_viewer/snapshot/tests/approvals.rs), desktop tests, full UI smoke |
| Decoding/redaction | Bounded UTF-8/BOM UTF-16/ANSI decoding, split secrets/continuations, incomplete/oversized omission, whitelisted Toolbox JSON | Reader/record fixtures in the full workspace run |
| Export source protection | Known source paths and identities, including hard links/unselected/missing files, cannot be destinations; rejected source paths stay behind the local safe-file boundary | [Export fixtures](../src/log_viewer/snapshot/tests/export.rs) |
| Export commit | Private permissions before contents, atomic publication, no replacement of an arriving file at an initially missing destination; changed parent/file identity is rejected | Export fixtures and desktop lifecycle tests |
| Resource limits | Shared file-handle, read/config scan, pending state, retention, page and serialized-output caps; explicit gaps and partial coverage | Full log-viewer fixture set |
| Session/IPC | One serialized session; stale roots/revisions, close/expiry/job cancellation; no browser read/write path; raw contents/options bypass diagnostics | Desktop tests, CLI integration, full UI smoke |

The export comparison no longer uses generic canonicalization on rejected
discovered paths. Alias resolution goes through the same local/reparse-safe file
boundary as reads. This closes the rejected-UNC/network lookup gap found during
qualification. Native registry fixtures use temporary HKCU keys and verify their
deletion; live service registrations and HKLM settings are not modified.

## Validation and build boundary

- `cargo test --workspace --offline` passed with normal Windows access: 1,656 core
  library tests, 51 desktop library tests and all CLI/integration/doc-test suites.
  Aggregate: 1,788 passed, zero failed, 25 ignored (18 in the core library).
  All 117 log-viewer tests passed within that run. Log:
  `.local-work/log-viewer-final-qualification-tests.log`.
- The sandbox denied the private HKCU fixture with error 5. The normal-access run
  passed it and the seven previously baseline-confirmed environment failures;
  those failures are not being waived for this qualification.
- UI typecheck/build, full UI smoke, workspace/all-targets Clippy, formatting,
  third-party notices/license checks and packaging/provenance regression passed.
  Full UI smoke passed 1,261 checks, including the configured-destination label.
  UI log: `.local-work/log-viewer-final-ui-qualification.log`.
- Prior stock-vendor text-config qualification remains applicable to the supported
  static readers; this pass uses synthetic service/registry/config fixtures and
  does not require production log or database contents.

The subsequent canonical 3.2.0 release gate/build passed on 2026-11-28 from clean
commit `c8f26c6055c249d0e58a6e9057c95cb3fe108dda`, repeating the full workspace
tests (1,788 passed, 25 ignored), 1,261 UI checks, Clippy, formatting, UI build,
notices/license checks, dependency audits and packaging regression. Log:
`.local-work/logs32-release.log`. All five artifact hashes and sizes match
[release-hashes.json](../release-hashes.json); GUI and CLI match `target/release`,
`msi_payload_matches_exe` is true and the Inno embedded MSI hash matches the
standalone MSI. Installer/manual-dialog/service qualification on a disposable
Windows VM remains open and separate from these local checks.

## 3.2.1 build with the revised v3 UI

The canonical 3.2.1 gate/build passed on 2026-11-28 from clean commit
`bad5a252aea6ea2e2b9e4449be9a6652db43ab91`, with 1,788 Rust tests passed
(25 ignored) and 1,274 UI checks passed. The complete retry followed a browser
dev-server connection failure in the initial attempt; no checks were skipped.
Log: `.local-work/release-3.2.1-retry1.log`. All five artifact hashes/sizes, GUI
and CLI identity, the MSI payload flag and Inno MSI hash were verified against
[release-hashes.json](../release-hashes.json). The revised navigation, component
panels and Logs layout are now built; installed Windows VM qualification remains
pending.

## Owner-requested 3.2.1 rebuild with individual component screens

On 2026-11-28 the owner explicitly requested rebuilding without a version bump.
The canonical script ran with `-RebuildSameVersion` from clean source
`e71f9b1310ea7d2d087e4a097fa240efd2533e3d`, retaining 3.2.1 and every gate.
It passed 1,788 Rust tests (25 ignored) and 1,280 browser checks, plus lint,
build, audit, license and packaging checks. Log:
`.local-work/release-3.2.1-component-screens.log`. All artifact hashes/sizes,
GUI/CLI identity, MSI payload flag and Inno MSI hash were independently verified
against the current build record. The earlier tabbed 3.2.1 artifacts and their
manifest were hash-verified in `release archive/replaced-3.2.1-bad5a25` before
replacement. Identify the current build by its hashes/source commit; installed
Windows VM qualification remains pending.
