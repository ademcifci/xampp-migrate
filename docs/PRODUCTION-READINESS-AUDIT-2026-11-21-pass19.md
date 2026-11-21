# Production readiness audit, pass 19: XAMPP Toolbox 2.0.17 (built)

Date: 2026-11-21. Source: commit `d00f594` (2.0.17), built and recorded in `dc8f974`. `release\` holds the 2.0.17 artifacts.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope. Other devices on the LAN, and another signed-in standard account, are in scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

### Remediation status (2.0.19)

The original findings below describe 2.0.17. Their fixes are in 2.0.19;
release verification and publication state are recorded in `NEXT_SESSION.md`.

| Finding | Change |
| --- | --- |
| H1 | PHP and MariaDB public rollback/status resolve an open journal's root during a missing-folder swap. GUI authorization and CLI rollback use that root. Exact-root confirmation remains required. Failed restoration names the manual rename and service restart. |
| M1 | Apache access rules in a matching scope are carried as a complete set; vendor rules are commented out before the production set is inserted. |
| M2 | Local-only virtual hosts and htdocs/junction URL routes apply Location authorization with `AuthMerging And`, preserving the restriction after project `.htaccess` grants. |
| M3 | Site paths containing square brackets are refused with a rename instruction before configuration changes. |
| M4 | PHP logs and configured runtime output within PHP are excluded from preparation drift checks and refreshed after Apache stops. Links and unsafe program/config targets are refused. |
| M5 | MariaDB records possible execution before the incoming tree becomes live. Rollback also upgrades old journals when a swapped-in tree exists, so deletion requires the newer-writes acknowledgement. |
| M6 | Files missing from program folders, including PEAR packages, Perl modules and helper DLLs, appear in the counted review and require a decision. Incompatible binary files require manual replacement; Leave items appear in the existing finalize review. |
| L1 | Local-config pruning only deletes `local-config-*` snapshots; PHP extension repair copies remain intact. |
| L2 | All three components restore after a failed second rename, even with automatic health-failure rollback disabled. |
| L3 | MariaDB preparation records hashes of carried source files. Switch checks them before downtime and immediately before the swap; missing evidence requires preparation again. |
| L4 | MariaDB `bind-address` and `skip-networking` are carryable. |
| L5 | Mutexes have an explicit current-user/Administrators/SYSTEM DACL and owner. Existing ownership is inspected; foreign ownership produces an account-specific refusal. |
| L6 | CI push/PR triggers are restored; source and the verified build record are integrated into local main, with annotated v2.0.19 identifying the build record. Remote push awaits explicit destination approval after automatic review rejected it. Public binary publication still needs the owner's VM qualification. |

Regression coverage includes public missing-folder recovery/authorization, complete
Apache access-rule replacement, authorization generation, bracket refusal, PHP
runtime refresh, legacy MariaDB crash/write preservation, snapshot retention,
carried-source drift and mutex ownership. No real XAMPP is modified.

Pre-build gate: **1,115 Rust tests passed, zero failures, 20 opt-in tests
skipped**; clippy, UI build, notices, audits (zero vulnerabilities), packaging
regressions and all UI smoke checks passed. The new opt-in disposable Apache
authorization test passed when run explicitly against extracted vendor binaries.

**Built:** 2.0.19 from `5eedcbd`, with the full gate repeated before packaging.
The updated `release-hashes.json` records `dirty: false` and
`msi_payload_matches_exe: true`; all five artifact hashes and sizes were verified
again, including GUI/CLI agreement with `target\release` and shipped notices
agreement with the source file. The built CLI reports 2.0.19.

**Original 2.0.17 verdict:** one HIGH (H1), no CRITICAL. See the remediation status above for 2.0.19.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 1 | H1 |
| MEDIUM | 6 | M1 to M6 |
| LOW | 6 | L1 to L6 |

- **H1:** if a PHP or MariaDB switch or rollback stops with the `php` or `mysql` folder missing, the app refuses to roll back. Apache or MariaDB stays down, and nothing tells you how to fix it by hand.
- **M1 to M3:** three ways a "this computer only" restriction can quietly let the LAN in: a carried `Require local` in the full upgrade, a site's own `.htaccess`, or `[ ]` in a site's folder name.
- **M4:** with a `php\logs` folder, the PHP switch can refuse forever, and "prepare again" doesn't help.
- **M5:** a crash in a narrow window of the MariaDB switch can let Finalize delete writes without the "discard newer writes" check.
- **M6:** the full upgrade doesn't see PEAR packages, Perl modules or helper DLLs you added to program folders. Finalize can then delete the only live copy.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the hidden update check, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor any real XAMPP was touched.
- `cargo test --workspace` at `dc8f974`: **1,105 passed, 0 failed, 19 ignored**.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as pass 18.
- `release\`: all five SHA-256 values match `release-hashes.json`, which records `d00f594`, `dirty: false` and `msi_payload_matches_exe: true`. Versions agree in `Cargo.toml`, `src-tauri/Cargo.toml`, `tauri.conf.json` and `package.json`.

**Checked by reading.** This pass concentrated on what pass 18 did not reread:
- the MariaDB, PHP and phpMyAdmin switches, rollbacks and finalizes, and their GUI and CLI entry points
- the full upgrade: wizard steps, Promote, rollback, finalize, carry-forward, the config-differences scan, and Automatic mode
- `local_https` and `local_sites` (the local CA, certificates, generated Apache config)
- the Tauri surface, elevated relaunch, downloader, extractor, backup and operation locks
- the Inno Setup script and the release record

## HIGH

### H1. PHP and MariaDB rollback refuse to run when the `php` or `mysql` folder is missing, which is exactly when they're needed

- **Where:**
  - `src/php_update/switch.rs:896` (`rollback`) and `src/mariadb_update/switch.rs:1176` (`rollback`) both start with `php_update::inventory::resolve_xampp_root` (`inventory.rs:131-137`).
  - That calls `discover::is_probable_xampp` (`src/discover.rs:110-116`), which requires `apache`, `mysql`, `php` and `htdocs` to all be folders.
  - GUI: `php_rollback` (`src-tauri/src/php_update_commands.rs:240-250`) and `mariadb_rollback` (`src-tauri/src/mariadb_update_commands.rs:321-345`) take the root from the journal. But `component_allow_production_writes` → `install_root_matches_explicit_setting` → `explicit_xampp_root_setting` (`src-tauri/src/commands.rs:63-78`) runs the same check first.
  - CLI: `php rollback` (`src/main.rs:2330`) and `mariadb rollback` (`src/main.rs:1685`) call `mariadb_update::resolve_root`, which uses the same check.
- **What the code does.** `rollback_journal` is written to recover from a state where the live folder is absent: the old copy is in `php-previous-*` / `mysql-previous-*` and the new one is in `*-failed-*` or `*-incoming-*`. The tests exercise that state (for example `recovery_restores_php_when_either_rename_outpaces_the_journal`), but they call `rollback_journal` directly. Every public entry point first requires the folder to exist. The GUI then says "`<root>` doesn't look like an XAMPP folder", and the CLI returns `InstallNotFound`.
- **How it goes wrong (PHP; MariaDB is the same with `mysql`):**
  1. The switch succeeded. Later you click **Roll back**.
  2. `rollback_steps` stops Apache and renames `php` to `php-failed-<ver>-<time>`. That works.
  3. Renaming `php-previous-8.2.12` back to `php` fails after its retry. A terminal or editor has something open inside it, or antivirus is scanning it. The app's own error says to close it and "run the step or recovery again".
  4. You close it and click Roll back again. It is refused, because `C:\xampp\php` doesn't exist. Apache stays stopped, every site is down, and no screen or document says the fix is to rename `php-previous-8.2.12` to `php` by hand.
- **It's worse on the MariaDB page.** `switch::status` (`src/mariadb_update/switch.rs:1711-1727`) fails the same check and returns no journal with an empty `xampp_root`. The page's recovery branch (`ui/src/mariadb-update.ts:981`) needs that root, so it is skipped: no open update and no Roll back button are shown, only "doesn't look like an XAMPP folder". The CLI's auto-detect skips the broken install, or picks a different XAMPP that the journal then refuses.
- **A trap in the obvious workaround.** Creating an empty `mysql` (or `php`) folder to get past the check makes rollback rename that empty folder to a new `*-failed-*` and overwrite `journal.failed_dir`. If a real failed copy that may hold newer writes already existed, Finalize and the "discard newer writes" check lose track of it. The right manual fix is renaming `*-previous-*` back to the live name, then Roll back.
- **Other ways in:**
  - a crash or power loss between the two switch renames
  - automatic rollback turned off and the incoming → live rename fails (see L2: that outcome sends you straight here)
  - the automatic rollback's own `previous → live` rename fails
- **Why HIGH:** the stack is left broken and the app blocks its own route back. The trigger is a locked folder during a rename, which the code itself treats as a normal event (it retries and explains it). Restoring by hand is one rename, but nothing tells you which one.
- **Fix:**
  1. In both `rollback` functions and the GUI path: when an open journal exists for this root, accept the root if it has `apache` and `htdocs` and either the live component folder or the journal's `previous_dir` / `failed_dir` / `incoming_dir`. Do this instead of `is_probable_xampp`. Keep the `normalized(journal.xampp_root) == normalized(root)` check and the typed-root confirmation.
  2. `explicit_xampp_root_setting` needs the same relaxation, or a variant used only by the rollback commands. The Settings screen should also not refuse a saved root just because `php` or `mysql` is mid-swap.
  3. In both components' `status`, keep the open journal when the root doesn't pass the check, and fill in `xampp_root` from the journal, so the recovery screen and its Roll back button still appear.
  4. Make the rename error name the manual fix: "rename `<previous_dir>` to `php`, then start Apache".
  5. Add a test that calls the public `rollback()` and `status()` (both components) with the live folder missing. The existing tests call `rollback_journal` / `rollback_with` directly (for example `switch_tests.rs:275`), which is why they pass.
  6. Check that the phpMyAdmin rollback, Automatic mode's recovery and the wizard's rollback have no equivalent check. I found none: phpMyAdmin isn't in `is_probable_xampp`, and the full-upgrade rollback works from its own recorded paths.

## MEDIUM

### M1. Carrying `Require local` in the full upgrade doesn't restrict anything: htdocs can open to the LAN

- **Where:** `src/carry_forward.rs:251-275` (`diff_nodes`) and `:334-398` (`apply_apache`), used by `plan_internal` (`:994-1069`).
- **What the code does:** `diff_nodes` only looks one way. It lists directives production has that the new file lacks, never stock directives you removed. `apply_apache` inserts the carried line before the block's closing tag, and the new install's stock line stays.
- **How it goes wrong:**
  1. A common hardening step: in `httpd.conf`, inside `<Directory "D:/xampp/htdocs">`, you replace `Require all granted` with `Require local`.
  2. The config review lists `httpd.conf: Require local`, and you choose to carry it.
  3. The new block now has `Require all granted`, then the carried `Require local`.
  4. Apache 2.4 treats several `Require` lines with no container as `<RequireAny>`, so everyone is allowed. All of htdocs is open to the LAN again.
  5. `httpd -t` passes and the health check (from localhost) passes, so nothing says so.
- **Why MEDIUM:** a safeguard you set up, and chose to carry, silently stops working. The impact is LAN exposure, not data loss. Most directives are fine because the last one wins (`Options`, `AllowOverride`, `php_value`), and loosening access works. Only access rules that add up are affected: `Require`, `Allow`, `Deny`, `Order` and `Satisfy`.
- **Fix:** treat a block's access-control directives as one unit. When production's set differs, carrying it comments out the new block's `Require`/`Allow`/`Deny`/`Order` lines that production lacks. Or mark it "not carryable, set it by hand". Test: htdocs with only `Require local` carries into a block that ends with no `Require all granted`.

### M2. A site's own `.htaccess` can undo "this computer only"

- **Where:** `src/local_sites/conf.rs:58-73` (`directory_block`) and `:134-153` (the extra `<Directory>` blocks for folders under htdocs and links into it).
- **What the code does:** a `local_only` site gets `<Directory "folder"> … AllowOverride All / Require local`. `AllowOverride All` includes `AuthConfig`, and Apache's default is `AuthMerging Off`. So a `Require` in that folder's `.htaccess`, or in a subfolder's, **replaces** `Require local` instead of adding to it.
- **How it goes wrong:**
  1. You add `shop.test` for a folder outside htdocs. It defaults to "this computer only", and the UI says so.
  2. The project's `.htaccess` has `<IfModule mod_authz_core.c> Require all granted </IfModule>`, a common 2.2/2.4 compatibility pattern. Or a plugin folder has `<FilesMatch "\.(js|css|png)$"> Require all granted`.
  3. Any LAN device that sends `Host: shop.test` to this computer's IP gets the site, or those files. For a folder inside htdocs, `http://<ip>/<folder>/` works too.
  4. The served-site check connects from 127.0.0.1, so it can't notice.
- **Why MEDIUM:** the safeguard is weaker than the UI says. It needs a specific but realistic `.htaccess`, and it exposes one site's files to the LAN.
- **Fix:** in every `local_only` virtual host, add `<Location "/"> AuthMerging And / Require local </Location>`. Location sections merge after `.htaccess`, and with `And` the project's grant can only narrow access. For the htdocs route, add a matching `<Location "/<path under htdocs>/">`. Don't remove `AuthConfig` from `AllowOverride`: a project's own `Require all denied` would then cause HTTP 500. Add a test with an `.htaccess` fixture.

### M3. `[` and `]` in a site's folder name turn its `<Directory>` blocks into wildcard patterns

- **Where:** `src/local_sites/conf.rs:45-52` (`apache_quoted_path` rejects only `"`), used at `:59`, `:137` and `:149`.
- **What the code does:** it writes the folder path into `<Directory "…">` as it is. Apache treats a `<Directory>` path containing `[…]` as an fnmatch pattern. `…/shop [old]` then matches `shop o`, `shop l` or `shop d`, never the real folder. Windows allows brackets, and names like `Project [2024]` are common.
- **How it goes wrong:**
  1. You add `old.test` for `D:\xampp\htdocs\shop [old]` and tick "this computer only".
  2. None of the site's `Require local` blocks applies. XAMPP's `<Directory "D:/xampp/htdocs"> Require all granted` does, along with htdocs' `Indexes Includes ExecCGI`, which the code means to leave out.
  3. `httpd -t` and the localhost check pass. The site is open to the LAN.
  4. For a this-computer-only folder outside htdocs, the same mismatch falls through to `<Directory /> Require all denied`. You get a 403, the served-site check catches it, and the change rolls back. That case is only a confusing refusal.
- **Why MEDIUM:** a safeguard fails silently, but only for folder names with brackets.
- **Fix:** refuse `[` and `]` with a clear message, as `apache_quoted_path` does for `"`. Alternatively escape each `[` as `[[]` in `<Directory>` paths only; a backslash won't work. Leave `DocumentRoot` and `Alias` as they are, since they aren't patterns. Add a unit test.

### M4. With a `php\logs` folder, the PHP switch can refuse forever, and "prepare again" doesn't help

- **Where:**
  - `src/php_update/prepare.rs:573-629`: `capture_carry_over_source` hashes every file under `php\` except `ext`, `lib`, `dev` (`BUILD_DIRS`, `:569`) and top-level binaries. That includes `logs\php_error_log`.
  - `src/php_update/switch.rs:299-303`: the switch probes the live sites, then calls `verify_source`, and again after the stop.
- **What happens:** XAMPP's `php.ini` sets `error_log="\xampp\php\logs\php_error_log"` with `log_errors=On`. If `php\logs` exists, any notice from a probed page, or from normal traffic since Prepare, changes that file. `verify_source` then refuses with "…changed since preparation; prepare PHP again".
- **How it goes wrong:**
  1. You have `C:\xampp\php\logs`, made by hand or left by an older XAMPP. A site's front page raises a PHP warning.
  2. Prepare, then Switch. The baseline probes add a log line, and the switch refuses. Nothing changed, so this fails safe.
  3. You prepare again, as told. The next switch fails the same way, every time.
- **Why MEDIUM:** nothing breaks, but this setup can never switch, and the message sends you round in a loop.
- **Fix:** leave out of the prepare-vs-switch comparison the files live PHP writes at runtime: `php\logs`, plus any `error_log`, `session.save_path`, `upload_tmp_dir` or `xdebug.log` target inside `php\`. Copy them from the old folder into the incoming one after Apache stops and before the rename.

### M5. A MariaDB switch interrupted just after the swap records "new server never ran", but Windows can start it on reboot

- **Where:**
  - `src/mariadb_update/switch.rs:755`: the journal starts with `new_server_ran: Some(false)`.
  - `:804-805`: the second rename, then `NewInPlace` is saved.
  - `:945-951`: `first_start` sets `None` ("may have run") only after that.
  - `:1648-1662`: Finalize asks for `discard_newer_writes` only when `failed_copy_may_hold_newer_writes()` is true.
- **How it goes wrong:**
  1. The switch renames `mysql-incoming-<ver>` to `mysql`. Power is lost, or Windows crashes, before `first_start` saves `None`.
  2. On reboot, the auto-start MariaDB service runs the new `mysqld.exe` from `mysql\bin`. The switch doesn't change the service's start type. Sites write to it for hours.
  3. You open the app, see the unfinished switch and roll back without "dump first". The new folder becomes `mysql-failed-*`.
  4. You finalize with "delete old folder". `new_server_ran` is still `Some(false)`, so there is no "discard newer writes" prompt. Every write since the reboot is gone.
- **Why MEDIUM:** loss is bounded and the window is milliseconds wide, but it bypasses a safeguard written for exactly this case. The comment at `:157-160` says a crash must never read as "never ran".
- **Fix:** save `new_server_ran = None` with `OldMovedAside`, before the second rename, which is the moment the service can start the new folder. Or, in `rollback_with`, compare `data\ib_logfile0` and the error log against `previous_dir` when the journal says `Some(false)`. Add a test: crash at `NewInPlace` with `Some(false)`, the new folder's log has grown, and Finalize with delete must refuse without the discard flag.

### M6. The full upgrade doesn't see PEAR packages, Perl modules or helper DLLs you added to program folders

- **Where:** `src/config_diff.rs:398-411` (`PROGRAM_FOLDERS`) and the scan at `:670-697`. Inside `php`, `perl`, `apache`, `mysql` and similar folders, only files with settings extensions are compared, so `php\pear\Mail.php` hits the `continue`.
- **How it goes wrong:**
  1. You ran `pear install Mail Net_SMTP`, an old XAMPP way to send mail. Or you added Perl modules under `perl\site\lib`, or ImageMagick `CORE_RL_*.dll` next to `php.exe`.
  2. Neither the config review nor the carry plan lists them, so Automatic mode's "every item needs a decision" check passes.
  3. After the swap, `require_once 'Mail.php'` is a fatal error on the site's mail pages. The health check (home pages and listed URLs) misses it.
  4. Finalize with "delete old install" removes the only live copy, and its notice doesn't mention it. The backup's `files\` copy still has it.
- **Why MEDIUM:** a safeguard is weaker than it claims. [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md) step 9 says your own content outside htdocs "is counted and makes the automatic upgrade refuse". It is recoverable from the backup, and no database data is involved. It's partly a design choice: the test at `config_diff.rs:1413` treats `perl/lib/Old.pm` as a dropped vendor file. PHP-only mode already carries `pear\`; the full upgrade doesn't.
- **Fix:** compare PEAR's registry (`php\pear\.registry\*.reg`) and offer packages only production has as carryable content. For other files only production has in program folders, add a review-only entry and name them in the finalize confirmation. At minimum, correct the CUTOVER_WIZARD.md claim.

## LOW

### L1. A Local HTTPS or domains change deletes the PHP extension repair's saved copies

- **Where:** `src/local_config.rs:343-381` (`prune_snapshots`), run at the start and end of every Local HTTPS or domains change. `src/php_update/extension_repair.rs:357` and `:377` use the same `production-snapshots` folder (label `php-extensions`).
- **What:** `prune_snapshots` was written when only local-config snapshots lived there. It deletes everything except the open local-config snapshot. If an extension repair's rollback partly failed and its message pointed you at `production-snapshots\php-extensions-…`, adding a local domain before restoring by hand silently deletes the only copy of the original `php.ini`, `httpd-xampp.conf` and replaced DLLs.
- **Fix:** delete only entries whose name starts with `local-config-`. Add a test that a `php-extensions-*` snapshot survives a domains change.

### L2. With automatic rollback off, a failed second rename leaves no live folder

- **Where:** `src/php_update/switch.rs:444`, `src/mariadb_update/switch.rs:914`, `src/phpmyadmin_update/switch.rs:448-452`. Restore is forced only before `OldMovedAside`.
- **What:** you untick "put the previous copy back automatically" (or pass `--no-auto-rollback`), the old folder is moved aside, then the incoming → live rename fails (antivirus holding a freshly copied file). The result is "needs recovery" with no `php`, `mysql` or `phpMyAdmin` folder. The opt-out exists so you can inspect a new copy that fails its health checks, but here no new copy is in place to inspect. For PHP and MariaDB, the Roll back you're told to run is then refused by H1.
- **Fix:** always restore when the step is `OldMovedAside` (the live path is empty). Keep the opt-out for `NewInPlace` health failures only.

### L3. Files carried from the old `mysql` folder are frozen at prepare time

- **Where:** `src/mariadb_update/prepare.rs:396-447` (`carry_over`, run once at prepare). `src/mariadb_update/switch.rs:416-486` (`check_prepared`) re-checks only `my.ini`'s hash and the version.
- **What:** a non-release file under `mysql\` that changes between Prepare and Switch (a certificate or key `my.ini` names, a script) keeps its prepare-time version. Finalize with delete then removes `mysql-previous-*`, the only copy of the newer one.
- **Fix:** record a hash of each carried item in the marker, and refuse with "prepare again" if one differs at switch time.

### L4. `bind-address` and `skip-networking` can't be carried from `my.ini`

- **Where:** `src/carry_forward.rs:457-496` (`SAFE_MY_INI_OPTIONS`).
- **What:** if you limited MariaDB to localhost, the full upgrade says "add it by hand after the upgrade". Until you do, the new MariaDB listens on every interface, because stock `my.ini` has no `bind-address`. This is the database version of M1.
- **Fix:** both options are stable across MariaDB versions; add them to the list.

### L5. Another signed-in account can hold the operation lock and block every change

- **Where:** `src/safety_io.rs:494-529` (`operation_lock`): `CreateMutexW(NULL, …, "Global\XamppMigrate-<sha256(path)>")`.
- **What:** the name can be worked out from the XAMPP path, the mutex has default security, and standard users can create objects in `Global\`. A second account signed in at the same time (fast user switching) can create and hold it. Every backup, switch, rollback and recovery then fails with "another migration operation owns this folder". Locks are taken per step, so a rollback can be blocked partway through.
- **Why LOW:** denial of service only, and it needs a hostile second account that is signed in. Such an account usually has easier routes, since XAMPP folders inherit "Authenticated Users: Modify".
- **Fix:** create the mutex with an explicit DACL (current user, Administrators, SYSTEM). On `ERROR_ALREADY_EXISTS`, check the owner and refuse with "another Windows account holds this lock".

### L6. 2.0.17 is built from an unmerged branch with no tag, and isn't pushed

- **What:** the build is from `fix/audit-pass4-extractor-docs`, which is 344 commits ahead of `main`. There are no tags, and `git status` shows two commits not pushed to its remote. The README directs users to the GitHub releases page and to "`release-hashes.json` at that release's commit". Until that commit is pushed and tagged, there is nothing public to check the hashes against, and `main` is far behind what ships.
- **Fix:** before publishing, merge to `main`, tag `v2.0.17` at `dc8f974` (or `d00f594`), push both, and attach the five artifacts and their hashes to that release. Restore the CI triggers at the same time (AR-3's own re-open condition).

## Checked and found sound

- **Swaps and recovery:** every component switch saves its journal before each rename and reconciles a crash from what's on disk. Finalize deletes only prefix-checked folders directly inside the install, sets them aside first, and puts them back if the journal can't be archived. The full upgrade's Promote, rollback (directory-ID checked, resumable) and finalize (acceptance recorded before delete; junctions not followed) held up at every interruption point traced.
- **PHP:** thread-safe x64 builds only; two agreeing SHA-256 sources; exactly one `php_module` from this install; absolute `PHPIniDir` and `extension_dir`; extension checks under Apache; `httpd -t` before start.
- **MariaDB:** cold copy checked against an inventory; slow shutdown proven from new log output; leftover rehearsal servers stopped by recorded identity; a non-standard datadir, includes, plugins and encryption refused; `my.ini` edits only comment, rename or pin.
- **phpMyAdmin:** a literal-only `config.inc.php` parser that fails closed; SaveDir/UploadDir inside phpMyAdmin block; download URLs built from the parsed version, two hash sources, no redirects, 128 MB cap; a compatible PHP version is required; test instances listen on `127.0.0.1`.
- **Local HTTPS:** a new name-constrained (critical), `pathlen:0` ECDSA authority each time. Its private key is never written to disk. Trust and removal check the certificate's raw bytes. Server names are restricted to safe characters, and rollback covers every failure up to the served-certificate check.
- **Tauri and elevation:** only `core`, `dialog` and `opener` defaults, a strict CSP, `withGlobalTauri: false`, `openUrl` limited to http(s), an allow-listed `--set-env`, production opt-ins forced off on settings load, and the DB password never passed to an elevated launch.
- **Downloads and extraction:** HTTPS only including redirects, size caps, written to `.part` and hash-checked before use. The extractor refuses device names, ADS, trailing dots, absolute paths and `..`, and checks containment after normalization.
- **Backup:** every database comes from the server; `--single-transaction --routines --triggers --events --hex-blob`; the password goes through a defaults file; written to `.partial`; the closing comment is required.
- **Installer:** the Inno wrapper waits on the operation mutex (`AppMutex`), maps the MSI's exit codes, and installs per-machine. The app refuses `WM_QUERYENDSESSION` during a job, so the MSI's Restart Manager can't close it mid-switch.
- **Dependencies:** no known vulnerabilities in either lockfile.

## Suggested order of work

1. **H1**, with **L2** (same code, and L2 leads into H1). Add the public-entry-point tests.
2. **M1, M2, M3, L4:** all about "this computer only" or localhost restrictions. Each fix is small and in two files.
3. **M4, M5:** small, local changes in the PHP and MariaDB switches.
4. **M6:** at least correct the CUTOVER_WIZARD.md claim; ideally list PEAR packages in the review.
5. **L1, L3, L5.**
6. Bump to 2.0.18, rebuild with `scripts\build-gui-release.ps1`, then **L6** when publishing.

VM checks this pass adds, for the 2.0.18 run:
- Lock `php-previous-*` (open a terminal inside it), then roll back a PHP switch. After closing the terminal, Roll back again should finish. Repeat for MariaDB.
- Put `Require local` in htdocs' `<Directory>`, carry it in the full upgrade, and check from another device that htdocs is refused.
- Make a this-computer-only local domain whose `.htaccess` has `Require all granted`, and one in a folder named `site [old]`. Check that both are refused from another device.
- Create `php\logs` and run a PHP switch on a site that logs a warning. It should switch.
