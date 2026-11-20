# Component updates — progress

Current pickup (2026-11-05): the full ten-report sixth audit remains open.
Use the [reconciled finding ledger](../PASS6-FINDINGS-2026-11-05.md) and
[fix progress](../PASS6-FIX-PROGRESS-2026-11-05.md) for current status, validation
and implementation order. The branch, milestone and release-build notes
below are historical; passing those gates is not production qualification.

Branch: `feature/component-updates`, based on safety commit `49c4ae8`.
Started 2026-10-31. The user subsequently authorized automated testing along
the way. The full automated suites now pass, including the first increment's
previously deferred tests. Manual VM qualification remains deferred. No
production XAMPP switch, service operation, database query or production HTTP probe
was performed. The workspace suite uses its private certificate test store,
not Trusted Root.

## MariaDB-only update release (0.11.0, 2026-11-01)

This release adds the MariaDB-only update: check, verified release download,
prepare with a rehearsal on a backup copy, switch, rollback with dump-first,
recovery and finalize, in the CLI and the app. Details and qualification are in
[MARIADB_ONLY_MODE_PLAN.md](../MARIADB_ONLY_MODE_PLAN.md) §0.1–§0.6.

- **Before the build:** workspace tests (470), Clippy with warnings denied,
  the frontend build, the full UI smoke suite (583 checks) and the packaging
  regression passed.
- **Version 0.11.0** is synchronized across the Cargo, npm and Tauri
  manifests and lockfiles. `sha2`'s own 0.10.9 in `Cargo.lock` is unchanged.

Both unsigned x64 installers were built. Their embedded versions were checked:
the MSI `ProductVersion` and the executable's file and product versions are
0.11.0. They were not installed.

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.11.0_x64_en-US.msi` | 6193152 | `9521F34DFB4D9DD6E03884E175EE976D21BA53500C3DAC02D007D8C1899ADF78` |
| `nsis/XAMPP Toolbox_0.11.0_x64-setup.exe` | 4360414 | `5FECC4E77739C02BDF6C139761A2735E845C3616EADEE38491D7866A20211A2F` |

Still pending:

- clicking through the real app against a test instance with
  `--db-port`
- M6 on the Windows VM with the real MariaDB service

## Status before 0.11.0: phpMyAdmin implemented end to end

### Schema-review handoff after repair (0.10.9, 2026-10-31)

The user's automated repair succeeded; the next validation attempt reached the
separate changed-storage-SQL gate. The GUI previously presented that as a generic
operation failure. Repair still does not assert human schema review or tick its
acknowledgement. The new verified-release SQL comparison is shown inside the app,
and successful repair focuses outstanding review with its successful access
outcome intact. Fresh preflight prevents runtime validation until any required
acknowledgement is present and retains an unused password in that case.
An explicit review is retained unless the comparison/preparation changes.

The backend uses the same bounded full-byte comparison for preview and validation.
No SQL is executed and no existing schema compatibility is inferred from SELECT
access. Existing readiness/ALTER/schema gates are preserved. Session diagnostics
select only the requirement flag, excluding SQL bodies. Unit and browser tests
cover changed/unchanged definitions, limits, repair handoff, manual review,
credential retention/redaction and comparison errors following successful repair.
Workspace tests, Clippy with warnings denied, frontend build, full browser smoke
suite, targeted formatting, synchronized version checks and packaging regression
passed. No source XAMPP service, endpoint or database was accessed.

Both unsigned x64 installers were built and metadata/hash-verified without
installation:

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.9_x64_en-US.msi` | 5931008 | `C8697FE5DF2A898D636F86B55A4BBB51ED7F32970E1ECFD4FD43A48378DF68DD` |
| `nsis/XAMPP Toolbox_0.10.9_x64-setup.exe` | 4182121 | `D4074A8FBED9087853B956B4658AB5807F5B5F63B8B9F1CC5587BC85387B3EFB` |

### Automated storage permission/recovery flow (0.10.8, 2026-10-31)

The user requested in-app execution after a real failed grant exposed corrupt
Aria `mysql.db` and prevented MariaDB startup. Their manual recovery and scoped
grant succeeded, with all 19 storage tables passing on MariaDB 10.4.11.
The new approved GUI repair action handles that sequence without manual SQL:
server/root identity and actual matched-control-account verification, grant-table
health, wildcard-safe scoped permissions and storage recheck. A separate approval
permits clean shutdown, full stopped-data backup with all-file verification,
targeted offline Aria repair/check and owned service/portable restart. Transient
credentials stay on stdin. A durable, bound journal supports resumed backup,
repair or startup, retaining original backups and tool/startup evidence.
Pending recovery blocks competing component work and new cutover execution.

Read-only checks remain read-only. Permission repair is an explicitly authorized
write action. Other engines, external datadirs, links, ambiguous ownership and
other corrupt tables fail closed; no automatic restore, password/user changes,
ALTER or application data repair is performed. The actual disposable backend
qualification detects deliberate Aria damage before recovering, verifies the
retained corrupt pre-repair backup and confirms user-table data survives.
It also exercises custom account/database names and escaped database wildcards.
UI tests cover approvals, password redaction/clearing, protected cancellation,
rechecking and reopened recovery. Unit fault injection covers stop/copy/repair/
startup failures, changed backup/runtime evidence and competing-operation guards.
Final workspace tests, Clippy with warnings denied, frontend build, full browser
smoke suite, targeted formatting, packaging regression and synchronized release
version checks passed. Repair-target preview exposes account/database/endpoint
only in the UI; session summaries do not persist those values.

Both unsigned x64 installers were built and metadata/hash-verified without
installation. Production database/service qualification remains deferred; the
real backend test uses owned disposable processes and copied programs/templates.

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.8_x64_en-US.msi` | 5918720 | `6BB1D264EF93394270B7396346F479FED058F1B8CC0FAAB2DC3ACB4FCBE4C389` |
| `nsis/XAMPP Toolbox_0.10.8_x64-setup.exe` | 4177393 | `B48AE937321D695436789DDAB8D1F9EEABED0F1FB0DE781BAA2B782FC6F3BC27` |

### Shared progress and storage diagnostics (0.10.7, 2026-10-31)

The latest user log confirms the 0.10.6 preparation fix worked: preparation is
eligible, while storage SELECT checks still fail. Storage probes now retain only
numeric per-table error codes. Reports and the GUI expose them by canonical
release table, and unreadable-table blockers include the unique codes in session
logs. Raw server messages and credentials are excluded. Readiness checks, query
semantics and account selection remain unchanged; no grants or schema changes
were introduced. The next storage check is needed to identify the user's cause.

The phpMyAdmin progress presentation now also covers Automatic upgrade, PHP
update, Local HTTPS, Local domains and Advanced. Progress stays in view while
scrolling. Existing Cancel and confirmation/protected-phase behavior is retained.
Advanced displays activity immediately and focuses its result when still on
the same step. Browser coverage checks every shared panel at different scroll
positions, the pre-worker Cancel boundary, result focus and per-table diagnostics.

The isolated copied-stack storage qualification passed, asserting numeric 1146
for missing tables and 1142 for denied SELECT without changing the source stack.
Unit cases also cover other error numbers and reject inconsistent probe evidence.
Repository-wide formatting has existing unrelated differences; the changed Rust
files pass their targeted formatting check.
Workspace tests, Clippy with warnings denied, the frontend build, full browser
smoke suite, packaging regression and synchronized release-version checks passed.

Both unsigned x64 installers were built and metadata/hash-verified without
installing them:

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.7_x64_en-US.msi` | 5861376 | `5856330A5CC504A6BA4F4D2FA17070C0B049CFF41960BA8AB3A2BAEC02E2FF36` |
| `nsis/XAMPP Toolbox_0.10.7_x64-setup.exe` | 4138258 | `7889DF5160DF58941D1F340A70DBE0D28D22B66351C541CCA269E5993D40FDA5` |

The CLI and GUI now cover the full supported-layout flow. Read the
[user guide](../PHPMYADMIN_UPDATE_GUIDE.md) for exact commands, permissions and
manual-review cases. The implementation adds:

- Preserved-configuration runtime validation in a disposable copy, cookie-store
  and CSRF/session-token login, same-origin redirects/actions, bounded responses,
  CSS/JS checks and PHP error-log checks. Control storage and ZeroConf writes are
  disabled in that copy; credentials/cookies/tokens are not persisted in reports.
- A per-version preparation review and combined validation record bound to
  source/prepared files, the release pin, review and Apache/PHP/config hashes.
  Old preparation markers without eligibility must be recreated. Standalone
  web/storage checks do not authorize installation.
- Opt-in cookie-auth/secret fixes and commenting unknown/retired settings.
  Missing-table checks show the pinned CREATE statements. Explicitly approved,
  typed-root/root-authenticated creation runs only missing `CREATE TABLE IF NOT
  EXISTS` statements. It never creates databases/users or changes grants/columns.
- Verified incoming copies and a journal saved before copying/renaming, HTTP/login
  health before/after, automatic rollback, recovery that reconciles crash windows,
  explicit finalization and optional retained-copy deletion. No service restart.
  Reparse/ambiguous recovery paths fail closed. Retained copies are private to the
  installation rather than its web tree; active Apache include/path mappings are
  checked without treating unused original templates as active configuration.
- Ready/install/finished/rollback/finalize/recovery GUI states with typed-root and
  review confirmations, transient passwords and cancellation disabled after the
  first rename. Startup reopens an unfinished or unfinalized phpMyAdmin update.
- A credential-free test-instance creator with copied programs and a verified
  original release. It copies no source sites/phpMyAdmin credentials/database
  data. Test Apache ignores inherited PHP ini-scan and password environment vars.
- Warnings in audit/full-upgrade pre-flight/gates when an already staged XAMPP
  would replace the current phpMyAdmin with an older version.

| Milestone | Current result |
|---|---|
| N0 supported-runtime research | Official 5.2.1/5.2.3 SQL comparison, cookie protocol and warm-opcache swap qualified locally; PHP 8.4/8.5 research remains separate |
| N1–N2 checks/shared helpers/trusted releases | Implemented and regression-tested; MariaDB-specific shared work remains for that mode |
| N3 preparation/config/storage/login validation | Implemented, including explicit missing-table fixes and combined readiness |
| N4 switching/recovery/rollback/finalize | Implemented; rename crash windows and forced failures covered |
| N5 GUI | Implemented; real frontend with mocked IPC plus separate real backend-stack qualification |
| N6 Windows VM/installer acceptance | Pending, as previously deferred; 0.10.0 MSI/NSIS built, installation not yet qualified |

Local qualification uses official releases plus copied Apache/PHP/MariaDB
programs, fresh stock database templates, synthetic rows/credentials/grants and
random loopback ports. It exercises cookie/config auth, file-tamper refusal,
installation, warm opcache, an interrupted journal after completed renames,
rollback/finalization and explicit creation of 19 missing fixture storage tables.
Source program/template hashes are checked before/after, and all fixture servers
and folders are cleaned up. The separate storage qualification covers custom
table names, missing tables, SELECT denial and wrong/special-character passwords.
No production database data/services/HTTP endpoint, hosts file or Trusted Root
was changed by these qualifications.

**Requested stop point:** phpMyAdmin is implemented; update docs and stop.
MariaDB updating remains planned and was not started. Windows VM/release
qualification and unsupported-runtime research are future work when requested.

## Historical implementation increments

The following sections record the earlier increments and their limitations at
the time. The completion status above and the user guide supersede their old
"not yet available"/"next" statements.

### Initial available scope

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
xampp-toolbox phpmyadmin check
xampp-toolbox phpmyadmin release list
xampp-toolbox phpmyadmin release list --online
xampp-toolbox phpmyadmin release pin 5.2.3
xampp-toolbox phpmyadmin release pin 5.2.3 --approve
xampp-toolbox phpmyadmin download 5.2.3
xampp-toolbox phpmyadmin baseline 5.2.1 [--offline]
xampp-toolbox phpmyadmin prepare 5.2.3 [--offline] [--fix cookie-secret]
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
(`XAMPP_TOOLBOX_DB_PASSWORD` in CLI, transient password field in GUI). Blank GUI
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

Remaining N0 research: PHP 8.4/8.5 notices and direct acceptance of the user's
installation. The cookie exchange and warm opcache with timestamp revalidation
have now been qualified on disposable instances. The deliberate MariaDB M0
backup read remains deferred. Normal preparation performs the verified old-file
comparison when the operator uses the feature; no production prepare/switch was
performed as a development test.

The N2 current-target pin/download pipeline is implemented in CLI and GUI.
Verified archived-baseline retrieval and N3 file preparation are implemented.
N3–N5 are now implemented as described in the completion section. Read-only
inspection alone still does not prove vendor integrity or login: preparation
and combined validation provide those later gates. Explicit opt-ins remain
required for configuration fixes, schema additions and installation.

Shared work still outstanding: MariaDB `DbControl`/test instances, MariaDB
data/program downgrade blockers, and adopting shared helpers in that future mode.
The full MariaDB update flow has not been implemented.

## Validation status

Passed: `cargo test --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings`, `npm.cmd run build`,
`npm.cmd run test:ui`, packaging regression, and `git diff --check`.

The complete real-stack qualification passed for cookie/config authentication,
warm-opcache installation, file-tamper refusal, interrupted-journal recovery,
rollback/finalization and creation of all 19 missing fixture storage tables.
The initial complete flow took about 10 minutes here; the extended storage-fix
run took about 13 minutes. Vendor program/template hashes matched afterward;
the disposable Apache/database processes and directories were cleaned up.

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
cargo test -p xampp-toolbox --lib official_release_can_be_pinned_downloaded_and_extracted -- --ignored
cargo test -p xampp-toolbox --lib official_archived_baseline_is_verified_without_creating_an_update_pin -- --ignored
cargo test -p xampp-toolbox --lib official_archives_prepare_against_a_disposable_install_without_changing_source_files -- --ignored
cargo test -p xampp-toolbox --lib real_php_storage_probe_qualifies_select_missing_denied_and_bad_credentials_on_a_disposable_database -- --ignored
cargo test -p xampp-toolbox --lib complete_phpmyadmin_update_qualifies_real_apache_login_swap_crash_recovery_and_config_auth -- --ignored --nocapture
```

The storage qualification requires `XAMPP_TOOLBOX_TEST_VENDOR_ROOT` pointing to
read-only vendor program/template inputs; its datadir and listener are disposable.

The other optional database-stack qualification and synthetic PHP-runtime test remain
ignored by the default suite.

## Release packaging (0.10.0, 2026-10-31)

After completing phpMyAdmin, bumped the Cargo/npm/Tauri versions together and
ran `npm run tauri:build -- --bundles msi,nsis`. The frontend and optimized
desktop build succeeded, producing both unsigned x64 installers. The manifest
consistency and packaging regression checks passed. MSI ProductVersion and
NSIS/application ProductVersion were verified as `0.10.0`; neither installer
was executed. VM/installer acceptance remains pending.

Artifacts under `target/release/bundle/`:

| Artifact | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.0_x64_en-US.msi` | 5812224 | `28D8A52BA9C666597E1D32B38BEB1496CDA6776B0E4FFC67D621A7931DFEEADD` |
| `nsis/XAMPP Toolbox_0.10.0_x64-setup.exe` | 4105648 | `A07329621D8CB156A525FF0D736970D8FF10B3C990668A0CF9C5C11A9C47F113` |

## Persistent diagnostic release (0.10.1, 2026-10-31)

The user reported a refused PHP switch because an earlier previous-PHP folder
still exists and requested logs before further testing. That safety gate and
retained folder were left intact. Added session JSONL diagnostics shared by the
desktop and CLI: command names, progress, cancellations, errors, selected
structured outcomes and panic-hook messages, with secret redaction, 2 MiB file
rotation and 30-day retention. The footer shows the current path and opens its
folder; write failures are visible. See [diagnostics](../DIAGNOSTICS.md).

Both unsigned x64 installers were rebuilt. MSI and executable version metadata
were verified as `0.10.1` without running either installer. No production XAMPP
folder, database or service was changed. Windows VM/installer acceptance remains
pending.

Validation passed: workspace tests, Clippy with warnings denied, frontend build,
packaging regression, and the full UI smoke suite. New coverage checks real CLI
failure/success sessions, JSON line integrity, credential redaction, rotation,
retention, unwritable destinations, command refusal and structured rollback
outcomes. One UI run timed out during optimized compilation; the full rerun
after compilation passed.

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.1_x64_en-US.msi` | 5844992 | `BEBD8F1437EB2126C27CC1DA799094E32AB7E34AC61ED45DFD60667049F73940` |
| `nsis/XAMPP Toolbox_0.10.1_x64-setup.exe` | 4122747 | `EE241CAFDD53E412FA10349F19EC0769251BF6A829C671D4D75F35173F7641EF` |

## Retained PHP fix (0.10.2, 2026-10-31)

The user's 0.10.1 log confirmed that a retained `php-previous-8.2.12` directory
blocked a new switch even without an active recovery journal. Removed that
folder-presence gate. PHP switches now select an unused
`php-previous-<version>[-N]` sibling, preserve existing directories/files and
save the exact chosen path in the current journal. The GUI previews the name
and the persistent log records the actual selection. Active/unreadable journals
still block a new switch. Legacy journal paths remain supported.

Recovery restores this update's copy, and finalization keeps it unless deletion
is explicitly chosen; other retained versions are untouched. Archive filenames
are unique so rapid finalizations retain distinct records. See the updated
[PHP plan](../PHP_ONLY_MODE_PLAN.md) and [diagnostics guide](../DIAGNOSTICS.md).

Both unsigned x64 installers were rebuilt and their version metadata/hashes
verified without installing them. No real XAMPP folders, databases or services
were changed; live-service VM acceptance remains pending.

Validation passed: workspace tests, Clippy with warnings denied, frontend and
release builds, packaging regression, synchronized manifest/lockfile versions
and the full UI smoke suite. New backend cases cover occupied folders/files,
preserved journal gates, suffixed crash recovery, keep/delete finalization and
distinct archived journals; the UI flow uses the suffixed name through switch
and finalization.

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.2_x64_en-US.msi` | 5844992 | `79F11203212628C684A0C65E375ACF70F6D3525486FAF4347B1BA2F4480C32C9` |
| `nsis/XAMPP Toolbox_0.10.2_x64-setup.exe` | 4128104 | `E93FAE1D26C8BC0AC4E76CA35AE3EE1ADC0FD5141A28F21D881F8038E213C9CD` |

## PHP DLL preload reconciliation (0.10.3, 2026-10-31)

The next VM screenshot reported a switch from 8.2.35 to 8.3.36-1 being rolled
back because Apache could not load `php/icudt71.dll`. Found append-only preload
edits that could retain an older release's ICU references. Added target-specific
reconciliation of updater-managed blocks (legacy headers and explicit new
begin/end markers), preserving unrelated custom configuration. Literal PHP DLL
references are checked against the prepared target. A missing custom/unmarked
DLL or malformed managed block blocks preparation before live mutation.

Preparation tests the reconciled PHP preload list and records the planned
Apache configuration hash. Switching requires that proof and writes the exact
plan. **Prepare PHP again with 0.10.3; older preparations are refused.**
Configuration changes are backed up even when the target preload list is empty;
rollback restores the original config. Existing recovery journals remain
supported. The rolled-back VM run should be finalized before preparing again.

Workspace tests, Clippy with warnings denied, frontend/release builds, the full
GUI smoke suite, packaging regression and version consistency checks passed. Regression cases cover old
ICU replacement, dependency order, CRLF/custom preservation, idempotence, empty
lists, missing custom DLLs, malformed blocks, older preparations and restoring
configuration with/without new preloads. Absolute and drive-relative Apache
paths are supported and regression-tested. No real XAMPP services, folders or
database were changed here. Live-service VM acceptance remains pending.

Both unsigned x64 installers were built and metadata/hash-verified without
installing them:

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.3_x64_en-US.msi` | 5853184 | `6E90D3BF17B2E26DC9C4F620FD4C981D8C88B2AFB07F8C85531B7FC8EE27EF78` |
| `nsis/XAMPP Toolbox_0.10.3_x64-setup.exe` | 4130311 | `66220BEF58B7CF2A520C30CAAE00A5D7BDB7D4E2AB5CF5F46CD4D06C73CA04ED` |

## Historical phpMyAdmin baseline fix (0.10.4, 2026-10-31)

The user's log confirmed the PHP 8.3.36 switch and finalization succeeded.
phpMyAdmin 5.2.3 downloaded/extracted, but preparation then failed on the
installed 4.9.2 comparison baseline. Reproduced using the official 4.9.2 ZIP
(SHA-256 `82c2bb365804168f61d32d4bf7a00afeaf2509aaedd7e79433c705e67fa0a4ca`):
its `vendor/bin/highlight-query`, `lint-query` and `tokenize-query` entries are
Composer symlinks rejected by the blanket ZIP rule.

Comparison baselines now accept bounded Composer CLI entries only when their
relative targets resolve to regular files inside the same verified archive.
Extraction stores the original target-path text as ordinary files. No OS link
is created or followed, no baseline code runs, and baseline trust cannot create
an upgrade pin. Upgrade archives still reject all symlinks. Unsafe paths,
case-colliding entries, escaped/missing/linked targets, unexpected roots and
extraction limits remain guarded. ZIP errors now identify the version, entry
and rejection reason. Existing cached archives can be reused when retrying.

Validation passed: workspace tests, Clippy with warnings denied, frontend and
release builds, packaging regression and manifest/lockfile version checks.
The normally ignored official 4.9.2 qualification passed online and with the
offline cache, verified all three stubs are regular files, verified the file
inventory and cleaned its disposable folder. It used no XAMPP programs,
services, database or production HTTP endpoint. Run it with:

```text
cargo test -p xampp-toolbox --lib official_492_baseline_qualifies_composer_stubs_without_creating_filesystem_links -- --ignored --nocapture
```

Both unsigned x64 installers were built and metadata/hash-verified without
installing them. End-to-end VM acceptance for this phpMyAdmin update remains
pending.

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.4_x64_en-US.msi` | 5849088 | `8D3B02E4A02B8ADCB6281922F6D4E485578CDEFCA0049AE6AE1CB65749BAFB76` |
| `nsis/XAMPP Toolbox_0.10.4_x64-setup.exe` | 4129376 | `4DC32C58B1D12C8E88DF8AD8329DBF77F5918163E1443D191F768FDF4EE17715` |

### Cross-version qualification of the 0.10.4 runtime

The user requested generic fixes across releases. Confirmed the baseline policy
uses structure and validated internal targets, without a version-number,
command-name or vendor-package allowlist. Expanded synthetic coverage across
4.8.5, 4.9.2, 5.2.1 and 5.2.3 labels, three CLI names and a different package
path. The same versions exercise rejection of escaped/absolute/missing/linked
targets and symlinks outside the permitted baseline CLI directory. Upgrade
archives reject the links in all cases.

Also ran a separate real official-archive matrix: **4.8.5, 4.9.11, 5.1.4 and
5.2.3 all passed** dual-hash baseline verification, extraction and file-inventory
verification; all inventoried files were regular files and no upgrade pins were
created. The fixture cleaned up its downloaded archives and extracted files.
Combined with the earlier real 4.9.2 online/offline qualification, this covers
multiple archive generations. It runs without XAMPP programs/services/databases:

```text
cargo test -p xampp-toolbox --lib official_baseline_release_matrix_qualifies_multiple_archive_generations -- --ignored --nocapture
```

Only regression tests and documentation changed. The existing 0.10.4 installers
already contain this generic behavior; their recorded hashes remain valid.

## phpMyAdmin progress and review UI (0.10.5, 2026-10-31)

The user reported that actions were far below status/progress and supplied a
log showing completed preparation with blockers, unreadable storage tables and
a rejected validation attempt. Added a viewport-fixed progress/Cancel panel
while busy, without scrolling the page on each progress event. On completion,
the review/result/error receives focus and is brought into view. Check headings
retain their initial focus. Added compact label/value grids, correctly aligned
checkboxes and clearer preparation findings prioritized before warnings/info.

Preparation exposes its existing eligibility flag in the report. Pending runtime
validation is informational; real preparation blockers remain enforced. The GUI
disables validation with an adjacent explanation/review action when preparation
is ineligible or a storage check has failed. A successful recheck or explicitly
approved missing-table repair restores the action only when preparation permits
it. No database grants, authentication selection or backend validation gates
were changed. Selected warning/blocker findings and eligibility/storage flags
are included in redacted diagnostics.

The user clarified the storage findings: its configured control account could
connect without a password, but table reads failed. The separate preparation
findings are still needed to diagnose the preparation blocker. Merely entering
a fallback root password does not replace a configured control account.

Workspace tests, Clippy with warnings denied, frontend/release builds, version
checks, packaging regression and the full UI smoke suite passed. New browser
coverage uses a long page and 1000×680 viewport to verify visible progress and
Cancel after scrolling, local result focus, checkbox/grid layout, blocked actions,
rechecks and diagnostic findings. Captured progress/review screenshots were
visually inspected. Initial focus regressions were corrected before the final
successful GUI run. No live XAMPP services, database or files were changed.

Both unsigned x64 installers were built and metadata/hash-verified without
installing them:

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.5_x64_en-US.msi` | 5853184 | `3EE1DFD052B242050D8B09A8DD0558F2E47973CB22B997B1F4CAE9A6396B6194` |
| `nsis/XAMPP Toolbox_0.10.5_x64-setup.exe` | 4133468 | `DE0CE584180E96DD7EE28C8E3D1CBC911ABC3CCA4EC3861B2F6B106D3091126C` |

## Optional Composer CLI omissions (0.10.6, 2026-10-31)

The supplied preparation report resolved the unknown file blocker. Its baseline
was verified, local patches were empty, and its only removed files were the
three historical `vendor/bin` Composer CLI stubs. Those omissions had triggered
the blanket vendor-change blocker even though runtime files matched.

Archive validation now retains the identities of its validated CLI stubs in the
in-memory download result. This provenance is excluded from serialized reports
and is not loaded from user-editable saved metadata. During comparison, only an
absent file identified by that verified archive provenance is classified as an
optional CLI omission. The rule has no release-number or command-name allowlist.
Omissions are separately listed in `omitted_cli_helpers` and the GUI review.
Missing runtime libraries, changed helpers and missing ordinary vendor files
still block. The target remains the fully verified new release; no old helper
code is copied or restored into the live installation.

Re-preparation is required to replace the earlier ineligible marker. The user's
independent storage-table read failure still needs account/schema review; this
change grants no database privileges and waives no storage/login/schema checks.

Validation passed: workspace tests, Clippy with warnings denied, frontend and
release builds, full GUI smoke tests, packaging regression and version checks.
New tests cover archive-derived provenance, review classification, missing
runtime files, modified stubs and absent regular CLI files. The official
4.9.2 → 5.2.3 reproduction copied verified upstream files into a fixture-owned
synthetic install, omitted its three CLI stubs, and successfully prepared an
eligible update with no runtime integrity blocker. It verified source hashes
were unchanged and did not use any XAMPP programs/services, production HTTP or
database. Run this optional reproduction with:

```text
cargo test -p xampp-toolbox --lib official_492_without_cli_helpers_prepares_for_523_without_runtime_integrity_blockers -- --ignored --nocapture
```

Both unsigned x64 installers were built and metadata/hash-verified without
installing them:

| Artifact under `target/release/bundle/` | Bytes | SHA-256 |
|---|---:|---|
| `msi/XAMPP Toolbox_0.10.6_x64_en-US.msi` | 5857280 | `F1CC8D91429B44F58D3D596681135DEFD30AC76E20D0093E274E5EBD74EB1C4F` |
| `nsis/XAMPP Toolbox_0.10.6_x64-setup.exe` | 4126731 | `068B58E6D55807F6C6CCE7BEDE5C929855C4932ED1DC7A5C3E117B9D12DD5C7E` |
