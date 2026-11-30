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
- Canonical 3.3.0 gate/build and final artifact verification: pending.

## VM qualification still required

Install the MSI first and compare its installed executable hash with the
manifest. Exercise typed confirmation, elevation, the real Apache Windows
service, each editable setting, extension toggles, health rollback and recovery
after killing the app. Test Xdebug trigger debugging with a debugger on port
9003, and a PHP line update with the matching download selected. Check native
keyboard/NVDA behavior and the Inno setup. The plan's 3.3 VM checklist remains
the qualification record; the existing 3.2.6 VM run is separate.
