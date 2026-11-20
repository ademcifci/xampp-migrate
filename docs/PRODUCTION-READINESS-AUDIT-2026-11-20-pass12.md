# Production readiness audit, pass 12: XAMPP Toolbox 2.0.11

Date: 2026-11-20. Source: HEAD `e8dc365` (clean working tree). The release files were built from `0836c38`; since then only `release-hashes.json` has changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

In scope:
- data loss, or a change to the wrong target
- a stack left broken or unrecoverable
- a "success" message that isn't true
- exposure of local services to the network
- the integrity of what the app downloads and runs with administrator rights
- whether the app works for the XAMPP setups people actually have

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found.** On the code side, 2.0.11 is fit for the VM qualification run. Fix the first three MEDIUM findings before a public release.

This pass concentrated on what earlier passes hadn't read closely, plus the new 2.0.11 code:
- Local HTTPS and local domains
- the WordPress rollout
- recovery copy
- the PHP and MariaDB `prepare.rs`
- most of `ui/src/main.ts`
- the carried `htdocs` links and the service-state API change

The MEDIUM findings, in priority order:

- **M1.** The WordPress rehearsal's check that a test site can't reach production's files only spots `define()` at the start of a line. A one-line `if (!defined(...)) define('WP_CONTENT_DIR', 'D:/xampp/...')` gets past it, and the "isolated" test site then loads and writes production's `wp-content`.
- **M2.** Advanced mode saves its settings form before every action. Entering Advanced mode doesn't reload that form, so a stale copy silently undoes the folders that Automatic mode just saved.
- **M3.** A PHP-only update refuses any enabled extension the official zip doesn't include (Xdebug, sqlsrv, imagick, APCu, Redis), even for a patch update within one line. The advice it gives can't be followed. Pass 10 assumed the old Xdebug DLL is copied across; in `prepare` it isn't.
- **M4.** "This computer only" for a local domain restricts only the new name. The same folder stays open to the network at `http://<pc>/<folder>/`. For a junction under `htdocs`, the GUI even defaults to network access right under a warning that says "this computer only".
- **M5.** The 2.0.11 `htdocs` link recreation runs `cmd /C mklink /J` with unquoted paths. A link under a folder whose path has `&` (and no space) passes pre-flight, then fails after the sites are stopped, forcing a rollback.
- **M6.** A wizard step's confirmation is chosen in the browser, but the server runs whatever step is current when the call lands. A double-click can run the next step (including **Complete**) without its own confirmation.
- **M7.** After adding a local domain, the served-site check accepts any HTTP answer from 127.0.0.1, even when another virtual host answered.

Five LOW findings follow.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 7 | M1 to M7 |
| LOW | 5 | L1 to L5 |

## Scope

**Left out on purpose:**
- testing on a disposable VM, which is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, and AR-3 manual-only CI
- unsigned releases
- the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor `D:\xampp` was touched.

- `cargo test --workspace`: 1,056 passed, 0 failed, 18 ignored. Same as the 2.0.11 build record.
- I recomputed the SHA-256 of every file in `release\`. All five match `release-hashes.json` (`commit 0836c38`, `dirty: false`, `msi_payload_matches_exe: true`). `xampp-toolbox-gui-2.0.11.exe` and `xampp-toolbox.exe` are byte-identical to the files in `target\release`.
- I built a small Rust program that passes `C:\x\R&D\node_modules` to `cmd.exe /C` through `std::process::Command`. `cmd` split the line at the `&`: it ran `echo C:\x\R` and then tried to run `D\node_modules` (M5).

**Checked by reading:**
- the 2.0.11 diff: `htdocs_links.rs`, the promote and backup changes, `file_inventory.rs`, `jobs.rs`, `services.rs`, `discover.rs`, and the settings migration
- `local_https/` and `local_sites/` in full, with `local_config.rs` and the sites and HTTPS commands
- `wordpress_rollout.rs`, `wordpress.rs`, `wp_config.rs`, `recovery_copy.rs`
- `php_update/prepare.rs` and `release.rs`; `mariadb_update/prepare.rs`, `ini.rs` and the switch's data copy
- `ui/src/*.ts` (all of `main.ts`), `src-tauri/src/` (commands, autopilot commands, elevated launch), `tauri.conf.json` and the capabilities

## MEDIUM

### M1. A one-line conditional `define()` slips past the WordPress test site's path check, so the test site uses production's files

- **Where:**
  - `src/wordpress_rollout.rs` lines 742 to 772 (`confined_path_defines`): `if !has_define(content, key) { continue; }`.
  - `src/wp_config.rs` line 320 (`has_define`): the pattern is `^\s*define\s*\(…`, matched line by line, so only a `define` at the start of a line counts.
- **What:** `ABSPATH` is checked with `define_value_sources`, which finds a `define` anywhere; there's even a test for "on one line after the `defined()` check". The other path constants are checked with `has_define`: `WP_CONTENT_DIR`, `UPLOADS`, `WP_PLUGIN_DIR`, `WPMU_PLUGIN_DIR`, `WP_TEMP_DIR`, `WPCACHEHOME` and `WP_LANG_DIR`.

  Take a copied `wp-config.php` that holds `if (!defined('WP_CONTENT_DIR')) define('WP_CONTENT_DIR', 'D:/xampp/htdocs/shop/wp-content');`. It also slips through with `defined('X') || define(...)`, or with `<?php define(...)` on line 1. `has_define` returns false and the check is skipped. Then:
  - The test site loads plugins and themes from production's `wp-content`.
  - It writes uploads, caches and plugin or theme updates there.
  - The guard mu-plugin goes into the copy's `wp-content\mu-plugins`, which WordPress no longer reads, so the mail block it adds isn't loaded.
- **Why MEDIUM:** this is a wrong-target write into production's site files, the class the check exists to prevent. The trigger is uncommon, though some hosts and migration plugins write exactly this pattern. It doesn't reach production's database, and the rehearsal is opt-in.
- **Fix:**
  1. In `confined_path_defines`, use `define_value_sources(content, key)` for every key, as `confined_abspath` does. Accept only a plain literal under the site folder (or a relative `UPLOADS`), and refuse anything else.
  2. Use the same detection for the `WP_HOME`/`WP_SITEURL` checks in `prepare_rollout_http`.
  3. Optionally refuse `const WP_CONTENT_DIR = …` as well.
  4. Replace `has_define` with `!define_value_sources(..).is_empty()` everywhere, which also fixes L1.
  5. **Tests:** each of the three one-line shapes above is refused.

### M2. Advanced mode re-saves a stale settings form, undoing the folders Automatic mode saved

- **Where:**
  - `ui/src/main.ts` line 1355 (`runAction`): `await saveSettings()` runs before every action. The Run step button (line 2223) and the rollback button do the same.
  - `ui/src/main.ts` line 1686: `$("mode-advanced").addEventListener("click", () => showMode("advanced"))` doesn't reload the form. `showMode("advanced")` (line 1569) doesn't either.
  - The form is filled only at launch (line 2667), on opening Settings (line 1709), and from Automatic mode's `openCutoverWizard` (line 1588).
  - `src-tauri/src/autopilot_commands.rs` line 621 (`remember_inputs`): Automatic mode writes the work, XAMPP and rollback folders and the staged version into the settings, behind the form's back.
  - `src-tauri/src/commands.rs` line 385 (`guard_folder_change`): refuses a folder change only while `open_records` finds unfinished switch or cutover work. A prepared or paused automatic run isn't counted.
- **What:**
  1. You launch the app. The form holds the saved folders (S0).
  2. In Automatic mode you choose a different XAMPP or work folder and start preparing. The settings become S1.
  3. While the run waits for you to test your sites, you go back to the chooser, open Advanced, and click something harmless such as "Check ports".
  4. `set_settings(S0)` goes through. The settings, and the remembered work folder, go back to the old folders.
  5. Automatic mode no longer finds its run until you pick the folder again. Advanced actions now act on the old install.
- **Mitigation already in place:** writes to a live install still need the typed path, and a folder change drops any authorization. So this misdirects rather than damages.
- **Also:** the Detect button says "click Save settings to use this folder" (line 1918). In fact, the next Advanced action of any kind saves it.
- **Fix:**
  1. Reload the form (`writeForm(await invoke("get_settings"))`) whenever Advanced mode or Run-a-step opens.
  2. Better: stop saving inside `runAction`, and save only from the Save button. Or have `set_settings` take a version or hash of the settings it was based on, and refuse when the stored copy has changed since.
  3. **Test:** a UI smoke step that changes folders through Automatic mode, enters Advanced mode, runs a read-only action, and checks that the settings didn't change.

### M3. A PHP-only update can't get past an enabled third-party extension, and the advice can't be followed

- **Where:**
  - `src/php_update/prepare.rs` lines 198 to 204: `missing_extension_files` checks every `extension=`/`zend_extension=` in production's `php.ini` against the new build's `ext` only.
  - `prepare.rs` lines 518 to 544 (`carry_over`): `ext` is in `BUILD_DIRS`, so nothing from the old `ext` is ever copied.
  - `prepare.rs` lines 1555 to 1562: the blocker reads "Get builds of them for PHP {} (thread safe, x64), or turn them off in php.ini, then prepare again."
  - `src/php_update/extensions.rs` line 311 (`versions_allow_old_ext_copy`): the same-major.minor rule. It's used only by extension repair after a switch, not by prepare.
- **What:** Xdebug, sqlsrv/pdo_sqlsrv, imagick, APCu and Redis are not in the official windows.php.net zip. If any is enabled, prepare always blocks, including a patch update such as 8.2.12 to 8.2.x, where the old DLL is ABI-compatible.

  "Get builds of them" leads nowhere:
  - `download_and_extract` wipes and re-extracts the prepared folder on every prepare, so a DLL dropped there is lost.
  - Production's `php\ext` isn't read.

  The PHP check reports a loaded Xdebug only as information, so the user passes the check and then hits the block.
- **Correction to pass 10 M1:** pass 10 said a same-line update "copies the old `php_xdebug.dll` across". In the PHP-only path, it doesn't; the update refuses instead. Pass 10's fix (Xdebug-aware error markers) still matters for the full upgrade's baseline, but the PHP-only scenario it described can't currently happen.
- **Why MEDIUM, not HIGH:** nothing breaks and the refusal comes before any change. A workaround exists:
  1. Comment out the extension.
  2. Update PHP.
  3. Use extension repair, which does copy the old DLL within one line.

  But the app doesn't say so, and Xdebug is on a large share of developer machines.
- **Fix:**
  1. In prepare, copy each enabled DLL that's missing from the new `ext` from the old `ext` when `versions_allow_old_ext_copy` holds. List each copy in the report. The CLI and test-Apache probes that already run will prove the DLL loads.
  2. For a line change, either read user-supplied builds from a documented folder (for example `<work>\php-extra-ext\8.3\`), or change the message to name the steps that do work: turn it off, update, then add a matching build through extension repair.
  3. **Tests:** a same-line prepare with `zend_extension=xdebug` and the old DLL present passes and reports the copy. A cross-line prepare still blocks, with the new wording.

### M4. "This computer only" for a local domain doesn't restrict the folder, and the junction default contradicts its own warning

- **Where:**
  - `src/local_sites/conf.rs` lines 58 to 68 (`directory_block`): `Require local` is written only inside the site's own `<VirtualHost>`.
  - `conf.rs` lines 87 to 93: the default `localhost` host serves `htdocs` with no `<Directory>` block, so stock XAMPP's `Require all granted` applies.
  - `src/local_sites/mod.rs` lines 567 to 579: for a junction under `htdocs`, the warning reads "Apache serves that folder's files for this name, to this computer only".
  - `ui/src/sites.ts` lines 418 to 429 (`insideHtdocs`, `applyNetworkDefault`): the network default comes from a text prefix check, so a junction under `htdocs` gets **Allow network** ticked.
  - `sites.ts` line 461: `localOnly: !checked` is always sent, so the backend's link-aware `default_local_only` never applies from the GUI.
- **What:**
  1. The user adds `shop.test` for `htdocs\shop` and unticks network access. The confirmation reads "Network access: This computer only".
  2. From another device, `http://<pc-ip>/shop/` still serves it. Only `http://shop.test/` is restricted.
  3. For a junction `htdocs\proj` pointing to a project elsewhere, the box defaults to ticked. The site is written with `Require all granted` while the warning on screen says "to this computer only". The project is then reachable from the network both by name and at `/proj/`.
- **Why MEDIUM:** exposure is no worse than stock XAMPP, but the safeguard is weaker than the UI says, and one default contradicts the text next to it.
- **Fix:**
  1. Return `default_local_only` in `SiteCheck`, use it as the GUI default, and send `None` unless the user changed the box.
  2. Make the junction and outside-`htdocs` warnings depend on the actual setting.
  3. When "this computer only" is chosen for a folder Apache can reach through `htdocs`, either say that `http://<pc>/<folder>/` stays open, or also write a `<Directory "<folder>"> Require local </Directory>` at server level in the managed file, so every route is restricted.
  4. **Test:** a junction under `htdocs` gets the local-only default, and the rendered config restricts the folder outside the vhost too.

### M5. Recreating `htdocs` links through `cmd /C mklink` breaks on `&`, `^` or `%`, after the outage has begun

- **Where:** `src/htdocs_links.rs` lines 141 to 158 (`recreate`). It is called from `cutover_wizard/steps.rs` `promote_after_rename`, after the rename, inside `uncancellable_guarded`.
- **What:** Rust's `Command` quotes an argument only if it has a space or tab. `cmd.exe` then parses the line itself, and nothing is escaped:
  - an `&` in an unquoted path splits the command
  - `^` is removed
  - `%NAME%` is expanded, even inside quotes

  I confirmed the split with a test build (see Scope). Take an XAMPP root with no space in its path and a workspace under a folder such as `htdocs\R&D\app`:
  - **Pre-flight passes:** `internal_link` reads the link through the file system, not `cmd`.
  - **The promote fails after the swap:** `recreate` returns an error, the promote is marked incomplete, and it rolls back.

  Nothing is lost, but the user sits through a full outage and a rollback for a check that could have run beforehand. With `%`, the expanded path can create a junction at an unintended path under `htdocs`. The follow-up `internal_link` check then refuses it, again only after the outage.
- **Also (cost):** one `cmd.exe` per link. A pnpm workspace can hold thousands of junctions. That adds minutes to the outage, and neither the scan nor the recreation is in the downtime estimate.
- **Fix:**
  1. Make the junction directly: `CreateFileW` with `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`, then `DeviceIoControl(FSCTL_SET_REPARSE_POINT)` with a mount-point buffer. A small, well-known routine, or the `junction` crate, does this. It removes `cmd` and the parsing entirely.
  2. If `cmd` stays, refuse at pre-flight any carried link whose path or target holds `& | < > ^ % "`, and give the reason.
  3. Add the link count to the downtime estimate.
  4. **Test:** a workspace junction under `htdocs\R&D` with no spaces in the root is either recreated correctly or refused at pre-flight, never after the rename.

### M6. A wizard step's confirmation is chosen before the dialog, but the server runs the current step

- **Where:**
  - `ui/src/main.ts` lines 2222 to 2235: the `btn-wizard-run` handler reads the session, chooses the dialog text for that step, and awaits the dialog. Only then does it call `runAction`. The button stays enabled throughout.
  - `src-tauri/src/commands.rs` lines 1465 to 1481 (`cutover_wizard_run_current`): takes no expected step, and runs `session.current_step`.
- **What:**
  1. A double-click on **Run** for Health check opens two handlers. Both read "Health check" and both show its "reads from production" dialog.
  2. The user confirms the first. Health check finishes in seconds and the session moves on.
  3. The user confirms the second. The server now runs the next step: **Complete** (which accepts the upgrade, after which Rollback production is refused), or **Start production services** after Validate, or **Stop production services** after the health baseline. That step's own confirmation was never shown.

  Whether the dialog plugin shows a second dialog while one is open needs checking on the VM; the race itself is in the code.
- **Also:** the `invoke` calls made before the dialog (lines 2224 to 2225, 2254, 2288, 2346) have no `catch`. If one fails, the button does nothing, and the error only reaches the log through `unhandledrejection`.
- **Why MEDIUM:** it can skip a confirmation before an irreversible acceptance. It needs a double-click and a quick step.
- **Fix:**
  1. Add `expected_step` to `cutover_wizard_run_current`, and refuse when it isn't `session.current_step`. The page sends the step it confirmed.
  2. Take `tryBeginOperation()` (or disable the button) before the first read.
  3. Wrap the reads in `try`/`catch` and pass errors to `reportAppError`.

### M7. The local-domain served check accepts an answer from any virtual host

- **Where:** `src/local_sites/mod.rs` lines 1089 to 1140 (`check_served`). It checks that `httpd -S` lists the name somewhere in `xampp-toolbox-sites.conf`. Then it accepts any HTTP response from 127.0.0.1: `client.get(&address).send()`, with any status. The route check in `local_https/apache_conf.rs` (`parse_vhost_map`) ignores the address a vhost is bound to.
- **What:** some XAMPP guides write `<VirtualHost 127.0.0.1:80>` or `<VirtualHost localhost:80>` in `httpd-vhosts.conf`. Apache then uses only those IP-specific hosts for loopback connections, and never reaches the `*:80` hosts in the sites file.

  The check gets an answer from the user's old host and reports the site as added. The browser on 127.0.0.1 shows the wrong site. The same happens when the name already exists in a config file other than `httpd-vhosts.conf` or `httpd-ssl.conf`, the only two files the duplicate check reads (`mod.rs` lines 473 to 497).

  For HTTPS, the certificate check catches most of this; plain HTTP has no such check.
- **Why MEDIUM:** a false success message on a common hand-edited setup. Nothing breaks.
- **Fix:**
  1. Add `Header always set X-Xampp-Toolbox-Site "<domain>"` (inside `<IfModule headers_module>`) to each generated vhost, and require it in the response.
  2. Also flag, in the check, any vhost on the HTTP port bound to a specific address.
  3. **Test:** a fixture vhost on `127.0.0.1:80` makes the check fail with a message naming that file.

## LOW

### L1. `has_define` doesn't skip `/* … */` comment blocks

- **Where:** `src/wp_config.rs` lines 320 to 332. Only a line starting with `//`, `#` or `/*` is skipped.
- **What:** a `define('WP_CONTENT_DIR', …)` line inside a commented-out block makes `has_define` true, while `wp_define` (which masks comments) finds nothing. The site is refused with "sets WP_CONTENT_DIR with an expression this can't check". It fails safe, but the message is wrong.
- **Fix:** comes with M1 (use `define_value_sources`, which masks comments).

### L2. `configure-db` creates the test MySQL account before checking that `wp-config.php` can be rewritten

- **Where:** `src/wordpress_rollout.rs` lines 470 to 488 (ownership record, `CREATE USER`, `GRANT`), then lines 528 to 535 (`replace_define_value(...).ok_or_else(...)`).
- **What:** readiness requires `DB_NAME`, `DB_USER` and `DB_HOST` to be literals, but not `DB_PASSWORD`. With `define('DB_PASSWORD', getenv('X'))`, or a failed `php -l`, the account and its ownership file stay behind. The error ("replace DB_PASSWORD failed") doesn't mention them. The `wp-config.php` write at line 539 is a plain `fs::write`. A backup is taken first, and the file is the staged copy, so the impact is small.
- **Fix:**
  1. Do the replacement and lint as a dry run before any SQL.
  2. On a later failure, `DROP USER` as the GRANT-failure path already does.
  3. Use `safety_io::atomic_write`.

### L3. The WordPress HTTP rehearsal refuses a `wp-config.php` with a BOM or `<?PHP`

- **Where:** `src/wordpress_rollout.rs`, `prepare_rollout_http`: `content.strip_prefix("<?php")`.
- **What:** a UTF-8 BOM (common from Windows editors), `<?PHP`, or leading whitespace gives "nonstandard wp-config header". Safe, but it blocks the rehearsal for an ordinary file.
- **Fix:** strip an optional BOM and leading whitespace, then match `<?php` without regard to case, keeping the original bytes on write.

### L4. A failed PHP switch can say "Your XAMPP wasn't changed" based on old status

- **Where:** `ui/src/php-update.ts` lines 852 to 872. After `php_switch` fails, `await refreshStatus()` is called and its result ignored. If that read also fails, the old `status` stays. Because there was no open journal before the switch, the page says nothing changed.
- **What:** both calls must fail, which is unlikely: `php_update_status` reports an unreadable journal rather than failing. The MariaDB page already uses the returned status (`mariadb-update.ts` lines 787 to 795).
- **Fix:** use the value `refreshStatus()` returns. If it's `null`, say the outcome couldn't be confirmed and point to the status and rollback page.

### L5. One saved site's compatibility path can block every other site edit

- **Where:** `src/local_sites/conf.rs` line 97: `sites_conf` re-runs `paths::validate_prefixes` for every saved site. `src/local_sites/paths.rs` lines 43 to 47 refuse a prefix once a real file or folder exists there.
- **What:** site A was saved with `/dashboard/`, and later the user creates `A\dashboard\`. Every add, edit or removal of any *other* site then fails. The message ("A compatibility path overlaps an existing file or folder…") doesn't name site A.
- **Fix:** for sites already saved, report the overlap as a warning naming the site and path, and keep the hard check for new or edited prefixes.

## Checked and found sound

- **2.0.11 service state.**
  - `services::current_state` reads `dwCurrentState` through `OpenServiceW` and `QueryServiceStatusEx`. It falls back to English `sc query` text only when the service manager can't be asked, and it never guesses.
  - The waits, `service_running`, `assert_production_mariadb_service_stopped` and the services backup's image path all use the API.
  - No production path still parses translated `sc` labels.
- **2.0.11 `htdocs` links**, apart from M5.
  - `internal_link` canonicalises both ends, and refuses a target that is `htdocs` itself, an ancestor of the link, or another link.
  - A recorded link must be a plain relative path, and recreation refuses anything already in the way.
  - Links are made before the incomplete-marker goes, so a failure rolls back.
  - After the promote, the old install's junctions still point (by absolute path) into the live `htdocs`. Deleting the old install is still safe: `remove_dir_all` (Rust 1.99) removes a junction without following it.
  - The copy exclusions never touch `htdocs`.
  - Old saved defaults (12 levels and 100,000 files, exactly) migrate to the new ones, and other saved values are kept.
- **Local HTTPS and domains.**
  - **Hosts file:** BOM and line endings are kept, ANSI is refused, the read-only attribute is checked, writes are atomic, edits are serialised by a named mutex, and each install owns its own block. Names are limited to ASCII letters, digits, hyphens and dots, so a newline can't be injected.
  - **Apache config:** edits keep and restore exactly the lines they change, with `httpd -t` before and after. Every change runs in a recoverable transaction.
  - **Certificates:** the CA is P-256 with `pathlen:0` and critical name constraints, and its key is never saved. The server key's ACL limits it to the owner and administrators. The CA is re-validated before any change to the certificate store.
- **WordPress rollout**, apart from M1 and L1 to L3. The `wp-config.php` literal reader masks comments, decodes escapes exactly, and refuses `getenv`, constants and concatenation. Catalogue identifiers are limited, and SQL goes in over stdin.
- **Recovery copy.**
  - The source must be a stopped tree that doesn't overlap production or the work folder.
  - The copy is built in `.partial` and published by one rename.
  - The generated `my.ini` binds to loopback, with every path inside the copy.
  - The server's identity is checked before export.
  - `remove` deletes only `recovery-copy` and `recovery-copy.partial`, after confirming their real paths.
- **PHP and MariaDB prepare.**
  - Downloads are HTTPS-only, to a `.part` file with a size cap. The hash is checked before extraction, and the extractor is hardened.
  - The PHP build must be thread-safe x64, and the test Apache must load it as `apache2handler`.
  - The MariaDB rehearsal copy is made with `mariabackup`, `mariadb-upgrade` runs only against the copy on a loopback port, and the rehearsal `my.ini` is fully retargeted.
  - Credentials never appear on a command line.
- **UI and Tauri surface.**
  - **Untrusted text:** the only `innerHTML` inserts a fixed string.
  - **CSP:** strict, with `withGlobalTauri` off. The capabilities are the defaults, and links open only through `safe-open.ts` (http and https).
  - **Paths from the page:** each is re-checked in Rust.
  - **Destructive commands:** each checks the typed path in Rust.
  - **Jobs:** one job at a time on the backend, plus a page-wide operation lock.
  - **Cancel:** never reports success, and is disabled at the promote.
  - **Elevated relaunch:** quotes arguments correctly, allow-lists environment keys, and keeps the password out of the command line.
- **Release files:** see Scope.

## Suggested order of work

1. **M1, M2 and M3.** They're small and self-contained. M1 is one function and its tests. M2 is a reload on mode entry, or ending the implicit save. M3 is a copy step in prepare, plus the message.
2. **M5**, before anyone runs the 2.0.11 full upgrade on a real developer `htdocs`. Pre-flight refusal is enough as a stopgap.
3. **M6, M4, M7.**
4. The LOW items whenever their files are next touched.

Every fix here changes code. Bump the version and rebuild with `scripts\build-gui-release.ps1` before the next build you test or publish, as `CLAUDE.md` requires. Add the matching checks to the VM list in `NEXT_SESSION.md`:
- a same-line PHP update with Xdebug on
- a junction under a folder with `&` in its name
- a `127.0.0.1:80` vhost when adding a local domain
- a double-click on a wizard step

## Remediation status (after the audit)

All twelve findings are fixed in the working tree. The version is bumped to **2.0.12** in `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json`, `package.json`, `package-lock.json` and `Cargo.lock` (the app's own two entries only). `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. `Cargo.toml` gains the `Win32_System_IO` feature of `windows-sys` (already a dependency) for M5.

**Built** from commit `7355616` with `scripts\build-gui-release.ps1`, which reran the gate: 1,067 tests passed, 0 failed. `release-hashes.json` records `dirty: false` and `"msi_payload_matches_exe": true`, and `xampp-toolbox-gui-2.0.12.exe` is byte-identical to `target\release\xampp-toolbox-gui.exe`.

Verification, with a scratch `CARGO_TARGET_DIR`, nothing in `D:\xampp` changed: `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\`, passed every step.

- Tests: 1,067 passed, 0 failed, 18 ignored (11 new).
- Clippy with warnings denied: clean.
- UI typecheck and build, third-party notices and packaging regression: passed.
- `npm audit`: 0 vulnerabilities. `cargo audit`: 0 vulnerabilities, 7 allowed warnings (unchanged).
- Playwright smoke: all checks passed.

| ID | Status | What changed |
| --- | --- | --- |
| M1 | Fixed | `confined_path_defines` checks every `define` of each path constant wherever it sits, through `define_value_sources`, via the new `wp_config::define_literals`. Each value must be a plain literal inside the site, and anything else is refused for review by hand. `const NAME =` is refused (`wp_config::const_declared`). `has_define` now uses the same detection, so the `WP_HOME`/`WP_SITEURL`/… check in `prepare_rollout_http` sees mid-line defines too. Tests: the one-line `if (!defined())`, `defined() \|\|`, line-1 `<?php define(…)`, a safe define followed by an unsafe one, `const`, and `getenv()` are each refused; a safe mid-line define passes. |
| M2 | Fixed | `writeForm` records the form it filled. `saveSettings` doesn't send a form that hasn't changed since (so a stale, unedited form can't undo what Automatic mode saved), and records each save. Entering Advanced or Run-a-step reloads the form from the saved settings unless it holds unsaved edits. The Detect message now says the folder is saved by **Save settings** or by the next step run there. |
| M3 | Fixed | Prepare copies each enabled extension DLL the official build lacks from the current `php\ext` when the versions share a release line (`versions_allow_old_ext_copy`). It never replaces a file the new build ships. The copies are listed in the report's new `copied_extensions` and in an information finding, and are covered by the prepared-files inventory. The existing startup and test-server checks load them. A line change still blocks, now with steps that work (turn off, update, put a build for the new line in `php\ext`, turn on). Same-line misses name both places looked in. Test: Xdebug (by full path) and sqlsrv copied, curl (shipped) left alone, Redis (in neither) still missing. |
| M4 | Fixed | A this-computer-only site whose folder is inside `htdocs` (junctions included) also gets a server-level `<Directory "<folder>"> Require local </Directory>` in the managed file, so `http://<pc>/<folder>/` is restricted too. `SiteCheck` returns the link-aware `default_local_only`, and the Sites page applies it once the check answers, unless the box was changed by hand or a site is being edited. The junction warning no longer claims "this computer only" regardless of the setting. Tests: the restricted site's block (3 `Require local`), none extra for a folder outside `htdocs`. |
| M5 | Fixed | `htdocs_links::make_junction` creates the junction with `FSCTL_SET_REPARSE_POINT` (a mount-point `REPARSE_DATA_BUFFER`) on a new empty folder, and removes that folder if the call fails. No `cmd`, so no parsing of `&`, `^` or `%`, and no process per link, which also removes the per-link cost from the outage. Network targets are refused. Tests: links under `R&D`, `100%PATH%`, `a^b` and `café` are made at the right place, with nothing stray beside them; a failed junction leaves no folder. The restore guide's `mklink /J` lines are unchanged (quoted, run by hand). |
| M6 | Fixed | `cutover_wizard_run_current` takes a required `expected_step` and refuses ("nothing was run") unless it is the session's current step. The Run button ignores a second click while the first is open and sends the step it confirmed. The reads before the dialogs (Run, Rollback, the step picker and Run (forced)) now report errors instead of failing silently. Test: a matching step passes; a moved-on step (`complete` vs `health_check`) and an empty one are refused. |
| M7 | Fixed | Each generated vhost sets `X-Xampp-Toolbox-Site: <name>` (inside `<IfModule headers_module>`). `check_served` requires that header with the right name, and the error names the likely cause (a `127.0.0.1:` or `localhost:` vhost, or a second `ServerName`). If `httpd.conf` doesn't load `mod_headers`, an answer alone is accepted, as before. Tests: matching (any case), another site's marker, missing marker, and no `mod_headers`; and the marker appears in both the HTTP and the HTTPS host. |
| L1 | Fixed | With M1: `has_define` and the path check mask `/* … */` blocks. Test: a define in a block comment is ignored. |
| L2 | Fixed | `configure_site_db` rewrites `wp-config.php` and lints it before any SQL (the preview runs the same check), so a value it can't rewrite refuses with nothing created. The write is atomic; if it fails, the account is dropped and the ownership record removed. |
| L3 | Fixed | `php_open_tag_end` accepts a UTF-8 BOM, leading whitespace and any case of `<?php` (followed by whitespace or the end), and keeps everything before the tag as it was. Test: each form, and the shapes still refused. |
| L4 | Fixed | After a failed switch, the PHP page uses the status it just read. If that read failed too, it says the outcome couldn't be confirmed and points to the status page, instead of "Your XAMPP wasn't changed". |
| L5 | Fixed | Writing the sites file checks saved compatibility paths for syntax only (`paths::validate_prefix_syntax`). New and edited paths still refuse a real folder (`validate_prefixes`). The site check warns about each saved site whose path now hides a folder, naming the site and path. Test: a saved prefix that now hides a folder doesn't stop the file being written, and is still refused for a new site. |

**Docs brought up to date in the same change:**
- `OPERATOR.md`: extensions outside the official build, how the junctions are made, and how WordPress test copies are kept off production's files.
- `PHP_ONLY_MODE_PLAN.md`: step 4, the carry-over table and the risks.
- `LOCAL_DOMAINS_PLAN.md`: the marker header, "this computer only" and the served check, and saved compatibility paths.
- `CUTOVER_WIZARD.md`: Run current step.
- `GUI.md`: when the form is saved.
- `docs/README.md`: local site access, and this audit as the latest; pass 10 moved to `archive/` with its links fixed.
- `NEXT_SESSION.md`: the 2.0.12 state and its VM checks.

**Still to prove on the VM** (in `NEXT_SESSION.md`): Apache's merge of the server-level `<Directory>` with the `localhost` and user vhosts (a second machine should get 403 at `/shop/`), the `mod_headers` marker on a real install, and the junction call on a real NTFS volume with a developer `htdocs`.
