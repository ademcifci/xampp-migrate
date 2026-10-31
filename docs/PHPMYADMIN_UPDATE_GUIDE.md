# Updating phpMyAdmin independently

For persistent operation logs (0.10.1+), use **Open logs folder** in the app
footer. See [diagnostics](DIAGNOSTICS.md) for locations and troubleshooting.

From 0.10.5, operation progress and Cancel stay in a panel at the bottom of the
window while work runs, even when the action was below the original status.
Completed checks bring their result into view. Preparation blockers are shown
first and validation stays disabled until preparation is eligible and any known
storage failure is resolved. **Review preparation findings** returns directly
to those findings. Checkboxes sit beside their labels and summaries use a
compact label/value layout.

Use **Update part of XAMPP → phpMyAdmin**. This replaces the `phpMyAdmin`
folder with a verified official release, preserves configuration and supported
custom files, and keeps the previous copy for rollback. Apache and other sites
keep running. A request during the two folder renames may need retrying;
existing phpMyAdmin sessions may need to log in again.

## GUI workflow

1. Check the current installation and choose/pin a release. Both published
   SHA-256 values and the downloaded archive must agree.
2. Prepare files. Review local patches left behind, custom themes, collisions,
   compatibility warnings and proposed configuration fixes. Fixes are optional:
   generate a cookie secret; require cookie login and clear configured login
   credentials; comment settings absent from the target defaults. They change
   the prepared copy only; an original-config backup stays outside its web tree.
3. Check configuration storage. Missing tables and permission failures are
   distinct. Proposed CREATE statements are shown for review. Creating missing
   tables requires an explicit checkbox, the typed XAMPP folder and root
   credentials. Only pinned `CREATE TABLE IF NOT EXISTS` statements run;
   databases, existing tables, ALTER statements and grants are not changed.
   If creation stops partway, recheck storage before retrying; it is idempotent.
4. Validate the prepared update. A disposable Apache copy uses current PHP,
   isolated logs/sessions/temp, and the preserved configuration with control
   storage and zero-configuration writes disabled. It checks PHP/SAPI/nonce,
   the page and assets, and a real cookie/token login when a password is supplied.
   Config authentication uses its configured account. Cookie login without a
   supplied password requires the separate skip acknowledgement; the warning
   remains visible. Password fields clear when operations start and are not
   saved to settings, command arguments or reports.
5. Review the validation warnings, tick the review checkbox and type the XAMPP
   folder to install. Supply the password again if cookie login was validated.
   Automatic rollback is on by default. Cancellation stops at the first rename.
6. After health checks pass, keep the previous copy while accepting the update.
   **Put my previous phpMyAdmin back** restores it. **Finalize** archives the
   journal; deleting the retained copy is a separate checkbox and typed-folder
   confirmation. Finalizing without deletion keeps the copy; relocate it before
   another update because only one previous copy is supported.

An unfinished journal reopens the recovery screen at launch. **Recover** uses
the on-disk folder inventories, not just the recorded step. It handles a crash
after a rename but before its journal write. It never guesses around corrupt,
ambiguous, linked or externally changed recovery folders: these need manual
review. Manual rollback proves restored files and reports when HTTP health
could not be verified; start/check Apache before using the restored application.

## CLI workflow

Pass `--xampp-root <install>` and `--work-root <work>` as global options. Work
must be private and outside XAMPP. Run `phpmyadmin --help` for complete arguments.

```text
phpmyadmin check
phpmyadmin release list [--online]
phpmyadmin release pin <version> --approve
phpmyadmin prepare <version> [--offline] [--fix cookie-secret] [--fix cookie-auth] [--fix retired-settings]
phpmyadmin storage-check <version>
phpmyadmin create-missing-tables <version> --approve --confirm-root <install>
phpmyadmin validate <version> [--port 8189]
phpmyadmin switch <version> --approve --confirm-root <install>
phpmyadmin status
phpmyadmin rollback --approve --confirm-root <install>
phpmyadmin recover --approve --confirm-root <install>
phpmyadmin finalize [--delete-old --approve --confirm-root <install>]
```

Set `XAMPP_MIGRATE_DB_PASSWORD` for transient root authentication. It is passed
to helper probes through stdin and removed from their environment. A real
installation also needs `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` for switching,
rollback/recovery, missing-table creation and retained-copy deletion. The GUI's
typed confirmation supplies its explicit authorization. Administrator rights
are needed only when filesystem permissions require them; no service edit is
performed. A permission-denied error offers **Restart as administrator** in the
GUI; review the recovery state and confirm the folder again after restarting.
Keeping a copy at finalization only changes work-folder bookkeeping.

`prepare` returns exit 2 after producing its review, because preparation alone
does not authorize installation. Run `validate` next. Failed/incomplete storage
checks and non-successful switch outcomes also return 2. Read the JSON outcome
to distinguish restored files from a state requiring recovery.

`validate --allow-skipped-login` explicitly waives the cookie-login probe when
no password is supplied. `--acknowledge-schema-change` records a manual review
when old/new storage SQL differs; it never causes ALTER to run. Preparation's
`--allow-unsupported-php` is available only when no recorded release supports the
website PHP. It cannot waive PHP warnings/fatal errors or other validation
failures.

## Readiness and recovery records

Preparation records source/prepared hashes in
`phpmyadmin-prepared/phpMyAdmin-<version>.prepared.json`, with its per-version
`.review.json`. Combined validation
creates the matching `.validated.json`, bound to that marker, the pin and
Apache/PHP/configuration fingerprints. Source/prepared/runtime edits invalidate
readiness. Old markers without `validation_eligible` must be prepared again.
Loose `reports/phpmyadmin-web-check.json` and `phpmyadmin-storage-check.json`
cannot make a copy ready to install.

`phpmyadmin-update-journal.json` records intent before copying/renaming and the
old/new inventories. Incoming, previous and failed paths are derived from its
strict release identities and operation ID, stay immediately under XAMPP and
must not be reparse points. Finalization archives the journal under `reports`.
Previous/failed copies are excluded from full XAMPP file-copy backups.

## Supported layout and manual-review cases

Automatic updates require the stock single local `/phpmyadmin` alias, a literal
single-server configuration, a verified old-release comparison and unmodified
vendor files. Remote databases, custom sockets/TLS, dynamic filesystem aliases,
linked trees, executable custom headers/footers/themes, nested configuration
extensions and nonstandard temporary directories require manual qualification.
Apache must not expose the installation root or the retained copies. Active
includes are inspected; unused `conf/original` templates are not treated as live.

Current validation uses a local HTTP Apache endpoint. The existing phpMyAdmin
page/login and normal website baseline must pass before installation. A bad
baseline blocks changes. Warm opcache with timestamp validation is retried after
the swap; disabled timestamp validation must be corrected and Apache restarted
by the operator before automatic updating. Unsupported PHP 8.4/8.5 combinations
are not claimed to work merely because an override was acknowledged.

The tool checks storage table presence and SELECT access, not arbitrary column
migrations. Changed schema needs manual review; it will not ALTER or grant
permissions. Unknown/retired-setting fixes are proposals based on the target's
defaults, so review commented settings before accepting them.

## Disposable qualification

Older comparison archives can contain Composer CLI symlinks. From 0.10.4,
bounded `vendor/bin` entries are accepted only when their relative targets name
regular files inside the same verified baseline ZIP. Their target-path text is
stored as an ordinary comparison file; no filesystem link is created, followed
or executed. Upgrade archives continue to reject symlinks. The official 4.9.2
baseline is covered by an online/offline qualification test. Other configuration
and vendor-file integrity checks still apply after extraction.

The rule has no release-number, CLI-filename or vendor-package allowlist.
Additional official baseline qualification passed for 4.8.5, 4.9.11, 5.1.4 and
5.2.3. Synthetic cases vary versions, command names and vendor-package paths,
and apply the rejection rules across the same versions. This coverage was added
without changing the runtime code already included in the 0.10.4 installers.

From 0.10.6, preparation also distinguishes **absent optional CLI helpers** from
runtime vendor changes. Only paths proven by the verified baseline ZIP to be
validated historical Composer CLI stubs receive this treatment. Their omissions
are listed separately in the review and do not block validation. Missing runtime
files, modified helpers and missing ordinary vendor files still block. The rule
does not depend on a release number or command-name list, and no old helper code
is copied into the new release. Prepare the files again to regenerate an older
blocked preparation record. Storage/account/schema checks remain separate.

`phpmyadmin test-instance-create <destination> --port <http> --db-port <db>`
copies only Apache/PHP programs and a verified original phpMyAdmin release.
It generates its own minimal Apache/PHP configuration and synthetic cookie-auth
config, copying no source sites, phpMyAdmin credentials or database data. The
PHP program tree is copied and its active ini regenerated. It creates no
database server: provide a separate disposable database on the selected port.
Use the existing `php test-instance start` / `stop` commands with that test root
to manage its Apache. Source and test/work folders must be separate.

The optional complete-stack automated qualification additionally copies stock
MariaDB backup templates into a new datadir, starts copied programs on random
ports, uses fixture credentials/data, and tests official 5.2.1 → 5.2.3. It does
not open vendor `mysql/data`, stop services, edit hosts or trust certificates.

```text
cargo test -p xampp-migrate --lib complete_phpmyadmin_update_qualifies_real_apache_login_swap_crash_recovery_and_config_auth -- --ignored --nocapture
```

Set `XAMPP_MIGRATE_TEST_VENDOR_ROOT` explicitly to the vendor program/template
tree. The test fingerprints source inputs and cleans up its processes/folders.
It downloads official archives and can take several minutes on Windows.
Windows VM/installer acceptance remains a separate release check.
