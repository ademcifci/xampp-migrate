# PHP settings and Xdebug 3.3 audit — 2026-11-30

Scope: the shared INI editor and its existing carry/extension callers, PHP
settings read/validation, Xdebug discovery and caching, the Apply/recovery
transaction, PHP preparation opt-in, CLI, Tauri commands and UI. Reviewed with
ponytail against `ACCEPTED-RISKS.md`; AR-7 remains accepted. One local operator
and one active PHP configuration are the intended load. Kept PHP versions
remain separate 3.4 work.

## Fixes made during implementation review

- Preserved the legacy carry-forward editor's behavior while moving it to a
  shared module. New settings edits use the last active assignment, preserve
  unrelated bytes and reject interpolation/conditional syntax they cannot
  safely edit. Stock vendor files and ANSI comments are covered.
- Refused stale INI hashes both at preparation and after the HTTP baseline,
  before saving or writing. An external edit during that baseline is retained.
- Registered the settings journal under PHP for startup recovery, every
  component/full-upgrade guard and cross-work-folder install registry checks.
  Closed settings records do not block later work; damaged records do.
- Validated saved roots, allowed snapshot targets and complete snapshot
  membership before recovery. A failed rollback keeps the journal open.
- Checked new Xdebug binaries via the verified cached path before Apache stops.
  The real runtime test exposed Windows locking an already loaded DLL; DLL
  replacement/removal now runs only after Apache stops. Unchanged snapshot
  files are left alone during rollback, so a pre-restart check failure does
  not try to rewrite an unchanged, loaded DLL.
- Normalized active/versioned/absolute Xdebug entries to one canonical Zend
  entry and debug/9003/trigger defaults, while preserving unrelated Zend
  extensions. Versioned Xdebug DLLs are not offered as ordinary PHP extensions.
- Required the current stable Xdebug heading, exact PHP build attributes,
  valid SHA-256 links, HTTPS without redirects and an 8 MiB limit. Cached
  bytes are rehashed; failed downloads cannot create pins. Malformed page,
  changed-pin and cache-tampering tests pass.
- Kept the matching-Xdebug PHP-update download explicitly opt-in in all three
  entry points: GUI, IPC and CLI. Existing callers keep the old default.
- Made CLI settings recovery use the saved journal even when the current
  configured install cannot be discovered. Apply still checks its current root.
- The first canonical gate exposed the new download client's missing proxy
  annotation/allow-list entry, and a test that incorrectly rejected a zero
  size. Registered the official-only Xdebug downloader with the existing proxy
  policy and corrected the test; no checks were waived.

No unresolved code findings remain from this change review. Health comparison
covers only baseline URLs that worked. A setting can still affect application
behavior outside those URLs; the report lists every attempted change.

## Local validation

- Focused INI, settings, Xdebug, extension and existing carry tests passed.
  The raw 8.2.12 vendor INI passed exact byte-preservation and no-op checks.
- Transaction tests cover success, pre-restart failure without restarting,
  health rollback, panic during restart, recovery at each open journal step,
  a failed rollback remaining recoverable, stale external edits, unsafe
  recovery paths and component/full-upgrade interlocks.
- Workspace compilation and Clippy passed. CLI parser tests cover the new
  routes, approval and typed-folder arguments.
- The full UI suite passed 1,355 smoke checks plus focused carry assertions;
  focused PHP checks also cover non-admin refusal. Light, dark and forced-color
  screenshots and keyboard checks are under
  `.local-work/php-settings-screenshots/`.
- A real Apache/PHP process on a fresh minimal loopback-only copy passed
  settings Apply, verified Xdebug install, reinstall while active and removal.
  Source was the extracted vendor archive, read only. Log:
  `.local-work/php-settings-real-test-fixed.log`; fixture and saved removal:
  `.local-work/php-settings-real-1cdfa0ebb7de373354015cd7c104909e/`.
  The public Apply entry point was separately confirmed to refuse the marked
  test instance; the runtime test drives the same transaction using its isolated
  process controller. No production service or database was used.
- Earlier runtime attempts safely refused stale scratch configuration paths,
  then reproduced the loaded-DLL issue described above. No real XAMPP files,
  services or ports were changed.
- The canonical retry passed without skips: **1,825 Rust tests** across 24
  suites (29 ignored), Clippy, UI build, notices, dependency audits, packaging
  regressions, **1,356 browser checks** and the focused carry assertions.
  Log: `.local-work/release-3.3.0-retry.log`.
- The raw-vendor INI test was rerun with warning-boundary checks and passed.
  All ten transaction unit checks passed. A direct built-CLI probe confirmed
  that recovery reaches the journal without discovering the configured root.

## Verified 3.3.0 release

The canonical script regenerated `release-hashes.json` from clean source
`6fd0272e3ceb7dc2e23613042754f5de3f542cae`. It records `dirty: false`
and `msi_payload_matches_exe: true`. All five artifact hashes and sizes were
independently recomputed and match. The release GUI and CLI match
`target/release`, the CLI reports 3.3.0, notices match the repository, and the
Inno embedded-MSI hash matches the standalone MSI. Release status is **CURRENT**.

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| `xampp-toolbox-gui-3.3.0.exe` | 23765504 | `B319836D4BEE00623166BCE70A942E04B5F71113A5636BC04CE4C8F8902C90A8` |
| `XAMPP Toolbox_3.3.0_x64_en-US.msi` | 9031680 | `36766BFC36002E81215BD4A60F89A9EBDA21C7DB1BDD9EDB60838EBD660861A7` |
| `xampp-toolbox-3.3.0.exe` | 12678144 | `923ADEDC13A308C2BEFAFA2D072570A16D50C6A90CDDE99160C7E1DD27EEC946` |
| `XAMPP-Toolbox-3.3.0-x64-setup.exe` | 10851104 | `C8F196772CD13EC8A2635E71E3C1DE28F589E69806817561D1E0A5F4082CAAB2` |
| `THIRD-PARTY-NOTICES.txt` | 772904 | `4562C9D13DF0D680BC180CC825C6629981555E50F2108B591D15603543D7ED45` |

The 3.2.6 test installers are preserved under
`release archive/superseded-3.3.0-20261130-203832/`; their hashes remain in
`CARRY_REVIEW_REDESIGN_AUDIT.md`. The 3.3.0 build has not been installed or
published. Commits are local; no branch was pushed or merged.

The real-runtime Xdebug build was
`php_xdebug-3.5.3-8.2-ts-vs16-x86_64.dll`, 372,736 bytes, with SHA-256
`56a62ebd342a143ced245f30de375f5b907ba50efaacf42801a5dd280006e127`.

## VM qualification still required

Install the MSI first and compare its installed executable hash with the
manifest. Exercise typed confirmation, elevation, the real Apache Windows
service, each editable setting, extension toggles, health rollback and recovery
after killing the app. Test Xdebug trigger debugging with a debugger on port
9003, and a PHP line update with the matching download selected. Check native
keyboard/NVDA behavior and the Inno setup. The plan's 3.3 VM checklist remains
the qualification record; the existing 3.2.6 VM run is separate.
