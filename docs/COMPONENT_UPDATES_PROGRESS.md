# Component updates — first increment

Branch: `feature/component-updates`, based on safety commit `49c4ae8`.
Started 2026-10-31. The user asked to start implementation and leave testing
for later. No production switch, service operation, database query, local
HTTP probe, hosts edit or certificate-store operation was run in this session.

## Available in this increment

- The first chooser keeps five cards. **Update part of XAMPP** opens PHP,
  MariaDB and phpMyAdmin cards, with installed versions read in the background.
  PHP's existing flow and journal recovery remain available; its Change mode
  now goes back to this component chooser. MariaDB updating is visibly
  unavailable until its mode is implemented.
- **Check phpMyAdmin** inspects the installed package version, Apache alias,
  authentication settings, cookie-secret byte length, password presence,
  configured endpoint and temporary-folder existence. Compatibility uses the
  website PHP version from the existing read-only PHP check, with no CLI
  fallback. Writability is not claimed: the check creates no files in XAMPP.
- A restricted `config.inc.php` reader supports plain string, decimal integer,
  boolean and null assignments, XAMPP's `$i = 0; $i++;` server counter, and the
  deterministic `sodium_hex2bin('literal hex')` form planned for generated cookie
  secrets. It never invokes PHP. Includes, expressions, conditions, duplicate
  assignments, multiple servers, emitted text and interpolated strings are
  refused. Errors identify a line and reason without source values. Secret
  containers have no Debug/Serialize implementation; reports explicitly select
  non-secret fields and presence/length only.
- Recorded and online phpMyAdmin release lists show the upstream PHP and
  MySQL/MariaDB ranges and recording date. Online metadata is bounded before
  parsing; version identities and PHP ranges are validated. Listing does not
  pin or download an archive. Online refresh does not overwrite the offline
  snapshot or imply that the earlier configuration check used newer metadata.

CLI commands:

```text
xampp-migrate phpmyadmin check
xampp-migrate phpmyadmin release list
xampp-migrate phpmyadmin release list --online
```

`check` prints a redacted JSON report and exits 2 for blockers. Its
`configuration_supported` flag describes the implemented inspection, not
permission to switch. `storage_checked`, `login_checked` and
`release_files_checked` are explicitly false. No prepare or switch commands
are exposed yet.

## Shared groundwork implemented

- `component_version::ComponentVersion`, preserving `php_update::PhpVersion`
  as a public alias; numeric ordering and the existing PHP API stay intact.
  Strict release identities are separate from tolerant inventory-banner parsing.
- One comma-separated range evaluator shared by PHP warnings and the
  phpMyAdmin metadata/check code. Unknown syntax is inconclusive, not compatible.
- `component_swap` helpers for durable journals, previous folders, typed-root
  confirmation, full-manifest copy verification and bounded rename retry.
  PHP adopts only direct extractions; its switch orchestration is retained.
- PHP switching checks for another component's open/corrupt journal while
  holding both operation locks. Future component switches must use the same
  gate. PHP also refuses a corrupt journal of its own.
- Robocopy supports multiple concrete exclusions. XAMPP file copies omit
  `mysql/data` and top-level previous/failed/incoming folders for all three
  components, without excluding similarly named folders inside sites.

## N0 research and remaining work

Rechecked the official [version feed](https://www.phpmyadmin.net/home_page/version.json)
and [downloads page](https://www.phpmyadmin.net/downloads/) on 2026-10-31.
The feed still lists 5.2.3 with PHP `>=7.2,<8.4`, and 4.9.11 with
`>=5.5,<8.0`. The snapshot now also records release dates and database ranges.
No archive/hash comparison or runtime compatibility claim was made here.

N0 is **incomplete**: compare installed 5.2.1 with its verified official
archive; compare storage SQL; investigate PHP 8.4/8.5 notices, opcache after a
folder rename, and the cookie-login protocol on disposable instances. All
runtime research is deferred, including the deliberate MariaDB M0 backup read.

Next implementation is N2's dual-hash release pin/download pipeline, alongside
completing the N1/N0 prerequisites. Then N3 preparation and database/storage
checks, N4 journaled switching, rollback and finalize, and the remaining GUI
pages. Check results do not yet prove vendor-file integrity or database login.
The original plans remain authoritative for scope and explicit opt-ins.

Shared work still outstanding: MariaDB `DbControl`/test instances, staged
component downgrade guards, and adopting the shared helpers in future modes.
The full MariaDB update flow has not been implemented.

## Validation status

Passed: `cargo check --workspace --all-targets`,
`cargo clippy --workspace --all-targets -- -D warnings`, `npm.cmd run build`,
`node --check ui-tests/smoke.mjs`, and `git diff --check`.

Added parser, secret-redaction, release-identity, journal-gate, alias and backup
exclusion regression coverage. Updated existing PHP smoke navigation and added
the component chooser/phpMyAdmin smoke scenario, including offline refresh and
failed-check handling. **Tests were compiled but not executed in this feature
session, per the user's request to test later.** Run the full workspace and
UI suites before treating this increment as qualified; previous safety-branch
test results do not validate this new code. No release installer was produced.
