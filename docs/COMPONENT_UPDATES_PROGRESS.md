# Component updates — progress

Branch: `feature/component-updates`, based on safety commit `49c4ae8`.
Started 2026-10-31. The user subsequently authorized automated testing along
the way. The full automated suites now pass, including the first increment's
previously deferred tests. Manual VM qualification remains deferred. No
production XAMPP switch, service operation, database query or production HTTP probe
was performed. The workspace suite uses its private certificate test store,
not Trusted Root.

## Available now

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
  parsing; version identities, dates and PHP/database ranges are validated.
  Listings include local pin status and retain older trusted pins even when
  the feed changes. Online refresh does not overwrite the offline
  snapshot or imply that the earlier configuration check used newer metadata.
- **Verify and pin** checks the exact all-languages archive's SHA-256 from
  its `.sha256` file on `files.phpmyadmin.net` and the `data-sha256` attribute
  of the exact ZIP link on `www.phpmyadmin.net/downloads/`. Both must agree
  with the downloaded bytes. CLI pinning records trust only with `--approve`;
  without it, the verified archive is cached and the report says unpinned.
- **Download and extract** requires a saved, validated pin, re-verifies the
  archive, rejects unsafe ZIP layouts, unwraps the official top folder and
  checks required files and package version. It records a complete SHA-256
  file inventory beside the raw extracted tree. Both operations use only the
  work folder, support cancellation in the GUI, and never install into XAMPP.

CLI commands:

```text
xampp-migrate phpmyadmin check
xampp-migrate phpmyadmin release list
xampp-migrate phpmyadmin release list --online
xampp-migrate phpmyadmin release pin 5.2.3
xampp-migrate phpmyadmin release pin 5.2.3 --approve
xampp-migrate phpmyadmin download 5.2.3
xampp-migrate phpmyadmin baseline 5.2.1 [--offline]
xampp-migrate phpmyadmin prepare 5.2.3 [--offline] [--fix cookie-secret]
```

`check` prints a redacted JSON report and exits 2 for blockers. Its
`configuration_supported` flag describes the implemented inspection, not
permission to switch. `storage_checked`, `login_checked` and
`release_files_checked` are explicitly false in the initial check. File
preparation performs baseline/vendor comparisons separately. No live switch
command is exposed yet.

Artifact paths under the work folder: `known-phpmyadmin-releases.json`,
`phpmyadmin-downloads/phpMyAdmin-<v>-all-languages.zip`,
`phpmyadmin-staged/phpMyAdmin-<v>/` and its adjacent `.files.json` inventory.
Work folders inside XAMPP and child paths escaping through junctions are
refused. An unreadable/invalid registry blocks rather than resetting trust;
an existing version's trusted hash cannot be silently replaced. A corrupt
cached ZIP is removed and the user is asked to retry for a fresh download.
Temporary downloads are published only after verification. Raw extraction
is staged separately before replacing an earlier raw tree; it is not a
prepared/live installation.

ZIP checks reject traversal, absolute paths, Windows streams/device names,
links, case-insensitive duplicates, unexpected top folders and size/count
limit violations. Pinning is restricted to exact stable versions currently
listed in the official feed. Archived old releases are retrieved separately
for comparison, as described below. OpenPGP verification remains outside
this iteration, as chosen in plan Q4.

## Archived baselines and file preparation (third increment)

`baseline` verifies the old release against its `.sha256` file and the exact
ZIP link's hash on the official [archive page](https://www.phpmyadmin.net/files/).
It saves a separate trust record and raw tree under `phpmyadmin-baselines/`.
This never creates an update pin or invents old-release compatibility metadata.
Cached verified baselines can be used offline. Corrupt trust records, hash
disagreement and unsafe layouts stop the operation; they do not trigger fallback.

`prepare` is available in CLI and GUI as **file preparation for review**:

- Requires a newer pinned target and the website's verified PHP version.
  Downgrades are refused. `--allow-unsupported-php` is accepted only when no
  compatible release is recorded; the GUI requires an explicit checkbox for
  that case. The website version and this confirmation are recorded.
- Reconstructs the target from its verified ZIP, compares installed files
  with the verified old release, and keeps new vendor files. Local patches,
  locally removed release files and new-file collisions are listed for review.
  Changed/extra/missing installed `vendor` files block automatic updating.
- Copies `config.inc.php` unchanged by default and carries over custom files.
  It skips the old `tmp` cache. Custom themes are carried only when `theme.json`
  declares the target version/line in `supports`, as the
  [official theme metadata](https://raw.githubusercontent.com/phpmyadmin/phpmyadmin/RELEASE_5_2_3/themes/pmahomme/theme.json)
  does. Unsupported/colliding theme files are left behind with a warning.
- `--fix cookie-secret` generates 32 random bytes only in the prepared config,
  replaces the parsed literal (or inserts it inside PHP), and reparses it.
  Other assignments are preserved. The original-text backup is a sidecar
  outside the prepared web folder. Reports never include secret values.
- Creates and tests only the prepared copy's `tmp` folder. Custom `TempDir`
  settings are retained with a warning that their paths were not written to.
- Compares storage SQL and lists new table definitions without executing SQL.
  Records complete prepared-file hashes and a source inventory excluding
  volatile `tmp` files, and rejects source drift during preparation.

Outputs are under `phpmyadmin-prepared/`, with a sidecar `.prepared.json`
marker and `reports/phpmyadmin-prepare.json`. If the old archive is unavailable
(offline/network failure), file preparation uses the only-in-old fallback
with a blocker because vendor integrity/local patches cannot be proved.

**N3 remains partial.** Markers and reports always have `ready_to_switch=false`;
`web_checked`, `storage_checked` and `login_checked` are false. The CLI exits 2
after emitting the review report. There is no switch button/command. Preserved-config,
storage/control-user and authenticated cookie-login validation, and the remaining opt-in fixes
must be implemented before anything can become switch-ready. No database SQL,
service operation or application code from the prepared copy is run by this phase.

## Isolated release page check (fourth increment)

`phpmyadmin web-check <version> [--port 8189]` and **Check release page** in
the preparation review now check release rendering separately from storage
and login. The command requires a preparation for this exact install/version,
verifies its source/prepared inventories and pin, and re-verifies/extracts the
cached archive offline. It runs only verified upstream code in a disposable
work-folder copy. Original configuration, carried-over PHP headers, custom
themes and production PHP ini hooks are not executed.

The generated Apache configuration listens on loopback; configured production
ports, privileged ports and busy ports are refused. The generated ini enables
selected standard extensions already enabled in the installation, with all
sessions/logs/temp files inside the test folder. No database credentials or
control connection are configured; this checks cookie login form rendering,
not authentication. The HTTP client bypasses proxies and refuses redirects.
An owned-listener check and nonce/PHP-version/Apache-SAPI probe precede page
requests. Login form, local CSS and JavaScript must return successful bounded
responses with the expected content types and no PHP error output. PHP logs
are checked without copying their contents into reports.

The temporary Apache is stopped/reaped on success, errors and cancellation.
Disposable files are cleaned up; if stopping fails the folder is retained.
The report is `reports/phpmyadmin-web-check.json`; a retry clears previous
success. It explicitly leaves storage, authenticated login, preserved-config
validation and switch readiness false. Preparation markers remain unchanged.
CLI success means this page check passed, regardless of switch readiness.

Automated coverage uses loopback HTTP fixtures and disposable child processes
for rendering/assets, HTTP/MIME errors, redirects, external asset rejection,
PHP errors and secret redaction, oversized bodies, changed PHP/SAPI/nonce,
configuration isolation, port/marker/drift gates, cancellation and cleanup.
The GUI smoke suite covers success, failure, cancellation and stale results.
Real Apache/phpMyAdmin qualification remains pending; these fixtures do not
prove browser JavaScript behavior or preserved configuration compatibility.

The expected form/assets were checked against upstream's
[login template](https://raw.githubusercontent.com/phpmyadmin/phpmyadmin/RELEASE_5_2_3/templates/login/form.twig)
and [header template](https://raw.githubusercontent.com/phpmyadmin/phpmyadmin/RELEASE_5_2_3/templates/header.twig).

## Read-only configuration-storage check (fifth increment)

`phpmyadmin storage-check <version>` and **Check configuration storage** in
the preparation review now qualify table availability and SELECT access. They
use the shared prepared-marker/pin/source-integrity gate and obtain required
table identities from the reverified cached release SQL. Standard table names
are mapped to the preserved config's overrides. Unknown release table mappings,
unsupported connection settings, remote/custom sockets, mismatched main/control
ports and TLS settings require manual review before any connection.

Only a fixed helper runs under the installed PHP with `-n` and mysqli; neither
the preserved config nor application code is executed. Credentials are JSON on
stdin, never command-line arguments, environment passwords, temporary credential
files, settings or reports. The helper contains only SELECT queries: server
version/name-resolution metadata and `SELECT 1 FROM ... LIMIT 0` for each table.
It quotes identifiers and returns only fixed result states; no stored table
contents, raw SQL/server errors or credentials are returned. Startup/stderr,
input/output size limits, PHP-version drift, cancellation and timeout all fail
closed. The static helper file is removed after each attempt.

The configured control account takes precedence. Without one, config-auth
credentials can be used; cookie auth requires an explicit root-password fallback
(`XAMPP_MIGRATE_DB_PASSWORD` in CLI, transient password field in GUI). Blank GUI
input supplies no fallback; the check does not guess a passwordless root login.
The field clears as the check starts. Unconfigured `pmadb` is explicitly not
applicable, with no database connection. Missing credentials produce an unchecked
report. Results identify missing versus unreadable release tables, inactive
storage settings, selected-account qualification and the recorded database range.
They do not prove column/schema compatibility or browser login. CREATE, ALTER and
grant changes are not exposed; missing-table opt-in fixes remain outstanding.

The report is `reports/phpmyadmin-storage-check.json`; retries remove previous
success, source/prepared inventories are rechecked before publication, and
`ready_to_switch` remains false. CLI exits 2 for an incomplete/failed storage
check. Storage and web-check reports are separate; no combined switch-ready
validation record exists yet.

Automated tests cover mapping, account precedence, redaction, unsafe endpoints,
TLS refusal, missing/denied tables, malformed evidence, compatibility, bounded
processes, cancellation and offline public-check no-connection paths. GUI smoke
tests cover ephemeral password handling, success, missing tables, failure and
cancellation. An explicit real PHP/MariaDB qualification passed using copied
vendor programs and stock backup templates in a disposable folder, never vendor
`mysql/data` or services. It tested a password with spaces, quotes, `#` and
backslashes; custom tables; missing tables; SELECT denial; and bad credentials.
Stored fixture rows and PHP files were unchanged; vendor source hashes matched
before/after; the copied database and temporary files were cleaned up.

The connection/table mappings were checked against upstream's
[defaults](https://raw.githubusercontent.com/phpmyadmin/phpmyadmin/RELEASE_5_2_3/libraries/config.default.php)
and [storage SQL](https://raw.githubusercontent.com/phpmyadmin/phpmyadmin/RELEASE_5_2_3/sql/create_tables.sql).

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
An isolated live qualification test successfully pinned, downloaded and
extracted the current official release and verified the extracted inventory.
This validates the real feed/link/checksum/ZIP formats, not application runtime
compatibility. The disposable folder was cleaned up afterward.

The isolated old/current-archive preparation test passed on 2026-10-31. It
copied official 5.2.1 into a synthetic install, prepared the compatible current
release (5.2.3), verified the source tree was unchanged and checked the prepared
manifest. The two `sql/create_tables.sql` files were byte-identical and there
were no added table definitions. This has not compared the user's real install.

N0 is **incomplete**: compare the user's installed 5.2.1 with its verified official
archive; investigate PHP 8.4/8.5 notices, opcache after a
folder rename, and the cookie-login protocol on disposable instances. All
runtime research is deferred, including the deliberate MariaDB M0 backup read.

The N2 current-target pin/download pipeline is implemented in CLI and GUI.
Verified archived-baseline retrieval and N3 file preparation are implemented.
Next: qualify N3's isolated page checker on disposable Apache, then validate
the preserved configuration and authenticated login, integrate storage evidence
and remaining schema/fix handling, alongside
the remaining N1/N0 prerequisites. Then
N4 journaled switching, rollback and finalize, and the remaining GUI pages.
Check results do not yet prove installed vendor-file integrity or database login.
The original plans remain authoritative for scope and explicit opt-ins.

Shared work still outstanding: MariaDB `DbControl`/test instances, staged
component downgrade guards, and adopting the shared helpers in future modes.
The full MariaDB update flow has not been implemented.

## Validation status

Passed: `cargo test --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings`, `npm.cmd run build`,
`npm.cmd run test:ui`, packaging regression, and `git diff --check`.

Added parser, secret-redaction, release-identity, journal-gate, alias and backup
exclusion regression coverage. Updated existing PHP smoke navigation and added
the component chooser/phpMyAdmin smoke scenario, including offline refresh and
failed-check handling. These tests, deferred during the first increment, have
now been executed successfully. Added artifact coverage for dual-hash
disagreement, exact file binding, explicit trust approval, corrupt/unsafe pins,
same-size cached corruption, offline fixture extraction, unsafe ZIP names,
wrong package versions, cancellation, work-folder overlap and CLI parsing.
The GUI suite also covers successful pin/extract, verification failures and
cancellation, file preparation choices/review, failures, and cancellation.
Backend preparation tests cover carry-over, old-patch/cache exclusion, themes,
cookie-secret fixes, source drift, prepared corruption, missing baselines,
vendor changes, unsupported PHP, downgrades and cancellation. Parser tests
cover secret edits with/without an existing value, BOMs and closing tags.
Its IPC is mocked; the GUI suite does not drive production operations.

Additionally ran the normally ignored
`official_release_can_be_pinned_downloaded_and_extracted` test against the
official endpoints, in a disposable temp folder. This needs network access:

```text
cargo test -p xampp-migrate --lib official_release_can_be_pinned_downloaded_and_extracted -- --ignored
cargo test -p xampp-migrate --lib official_archived_baseline_is_verified_without_creating_an_update_pin -- --ignored
cargo test -p xampp-migrate --lib official_archives_prepare_against_a_disposable_install_without_changing_source_files -- --ignored
cargo test -p xampp-migrate --lib real_php_storage_probe_qualifies_select_missing_denied_and_bad_credentials_on_a_disposable_database -- --ignored
```

The storage qualification requires `XAMPP_MIGRATE_TEST_VENDOR_ROOT` pointing to
read-only vendor program/template inputs; its datadir and listener are disposable.

The other optional database-stack qualification and synthetic PHP-runtime test remain
ignored by the default suite. No release installer was produced.
