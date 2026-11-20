# phpMyAdmin update mode — plan

**Status:** Implemented end to end on `feature/component-updates` (2026-10-31): CLI/GUI checks, trusted releases, preparation/config fixes, storage checks and approved missing-table creation, combined authenticated validation, switching, recovery, rollback, finalization and startup recovery. Local qualification runs official 5.2.1/5.2.3 with copied Apache/PHP/MariaDB programs, synthetic credentials/data and warm opcache. VM/installer acceptance (N6), unsupported PHP 8.4/8.5 research and MariaDB-specific groundwork remain separate. The user requested stopping after phpMyAdmin. Read the [current user guide](PHPMYADMIN_UPDATE_GUIDE.md) and [validation/progress record](archive/COMPONENT_UPDATES_PROGRESS.md). The design below records the original plan; the guide documents actual command syntax and conservative manual-review gates.

## 0. What's known already (2026-10-31)

**Safety fixes after this survey:** the config carry-over, staged isolation, fixed PHP-warning threshold, and missing `sys` filter described below are addressed on `fix/component-update-safety`; see [the review resolutions](archive/REVIEW-2026-10-31.md#resolution--fixcomponent-update-safety). Compatibility currently uses a dated offline feed snapshot; live discovery and the new mode remain unbuilt. The survey text below records the original findings.

Checked against `D:\xampp` (read only, secrets not printed), the code, and phpmyadmin.net.

**The install**

- `D:\xampp\phpMyAdmin` is **5.2.1** (`package.json`, `RELEASE-DATE-5.2.1`), as shipped with XAMPP 8.2.12.
- Not from the release zip:
  - `config.inc.php` (XAMPP's, edited by the user);
  - `tmp\`, holding a 5.2.1-specific compiled Twig cache (`tmp\twig\…`).
  Themes look like the stock four (`bootstrap`, `metro`, `original`, `pmahomme`). M0 compares the whole folder with the official 5.2.1 zip.
- `config.inc.php` holds only plain literals:
  - one server, `host = '127.0.0.1'`, `connect_type = 'tcp'`, no port or socket;
  - **`auth_type = 'cookie'`** (stock XAMPP uses `config` with root and no password), `AllowNoPassword = false`, `blowfish_secret` set, 32 characters;
  - `controluser = 'pma'` with an empty `controlpass`, and `pmadb = 'phpmyadmin'` with all 19 standard `pma__` table names;
  - no `TempDir`, so it's `./tmp/`, inside the folder that gets replaced.
- Apache (`httpd-xampp.conf`, server level, so every vhost including SSL):
  ```apache
  Alias /phpmyadmin "D:/xampp/phpMyAdmin/"
  <Directory "D:/xampp/phpMyAdmin">
      AllowOverride AuthConfig
      Require local
      ErrorDocument 403 /error/XAMPP_FORBIDDEN.html.var
  </Directory>
  ```
  The folder name `phpMyAdmin` is what the alias uses, so a swap keeps that name and needs **no Apache change and no restart**.

**phpmyadmin.net**

- `https://www.phpmyadmin.net/home_page/version.json` gives the newest release of each supported branch, **with the PHP versions it supports**. Today it lists `5.2.3` (2025-10-08, `php_versions: ">=7.2,<8.4"`, `mysql_versions: ">=5.5"`) and `4.9.11` (PHP < 8.0).
- **No released phpMyAdmin supports PHP 8.4 or 8.5 by its own statement.** The PHP mode lets users move to 8.4/8.5 and today only warns about phpMyAdmin ≤ 5.2.1 (§9 has the knock-on fix).
- Downloads: `https://files.phpmyadmin.net/phpMyAdmin/<v>/phpMyAdmin-<v>-all-languages.zip` (5.2.3: 16.4 MB). Next to it are `.sha256` and `.asc` (an OpenPGP signature). The downloads page on `www.phpmyadmin.net` also carries `sha256="…"` for each file. **Two SHA-256 values from two hosts agree** for 5.2.3 (`2d2e13c7…733f`), the same check the PHP and MariaDB modes use. Older releases stay downloadable at the same URL pattern.
- The zip has one top folder, `phpMyAdmin-<v>-all-languages\`, to unwrap.

**The code**

- Version read: `php_update::inventory::phpmyadmin_version` (`package.json`).
- The PHP mode warns with one hard-coded threshold (`php_update/prepare.rs` `phpmyadmin_predates`: ≤ 5.2.1 and target ≥ 8.3). It's only raised on a line change, and it treats 5.2.2+ as fine on 8.4, which contradicts phpMyAdmin's own `php_versions`.
- **The full upgrade drops the user's `config.inc.php`:** the new XAMPP's stock file is promoted (`config_diff::CARRIED_OVER` has only `httpd-vhosts.conf`, and phpMyAdmin isn't in `isolate::CONFIG_FILES`). On this machine that would quietly turn cookie login back into automatic root login with no password. Nothing reports it. It's worth fixing on its own (§9).
- `/phpmyadmin/` isn't a health target. A status-only probe would pass on a login page even if login is broken, so the probe needs a body check.
- `phpmyadmin` is left out of SQL backups (`discover.rs` system-DB filter). It only survives the full upgrade through the cold data copy.
- Historical scripts: never assume the stock auth mode; read `config.inc.php` with a literal-only, fail-closed parser that never runs PHP; never print secrets; `pma@localhost` with no password needs `skip_name_resolve = 0`; browser login was never actually proven.

## 1. Short answer

Add a mode, **Update phpMyAdmin**. It replaces XAMPP's `phpMyAdmin` folder with a newer official release, carries over the user's `config.inc.php` and anything else they added, tests the new copy through a private test Apache with the install's own PHP, then swaps the folders. **There's no downtime and no service restart**: the swap is two renames while Apache runs. Rollback is the same two renames back.

It's the smallest of the three component modes. It's also the one that fixes the PHP mode's phpMyAdmin warning. Build it **before** the MariaDB mode: it exercises the shared groundwork (§8) at a fraction of the risk.

## 2. Scope

**In:** XAMPP's stock layout (`<xampp>\phpMyAdmin` served by the `Alias /phpmyadmin` above); official `-all-languages.zip` releases from a branch listed in `version.json`; any newer version whose `php_versions` includes **the PHP the website runs** (the PHP check's result, not `php -v`).

**Out (refused, with the reason):**

- a phpMyAdmin that isn't at `<xampp>\phpMyAdmin`, or served by more than one alias;
- a `config.inc.php` the literal-only parser can't read: `include`/`require`, more than one server, values built by PHP expressions, or duplicate keys. Those are named, with "edit by hand, then check again";
- downgrades, and versions whose `php_versions` excludes the installed PHP (shown as "needs PHP x–y");
- Composer/git installs (a `.git` folder, or a `vendor` that differs from the release).

## 3. What's in the folder and what happens to it

| Item | Handling |
|---|---|
| Release files | From the new zip. |
| `config.inc.php` | Copied unchanged, then checked (§5.3). The app changes it only where the user ticks a proposed fix, and only in the new copy. |
| `tmp\` | **Not** carried over (old compiled templates). The new folder gets an empty `tmp\`, and writability is checked. |
| Themes not in the new zip | Carried over if their `theme.json` declares the new version; otherwise listed as left behind. |
| Files changed from the old release (local patches) | Found by comparing with the **old release's own zip** (downloaded and hash-checked like the new one). Listed as a warning; never carried over, since they patch the old code. |
| Anything else only in the old folder | Listed and carried over. |

Comparing with the old release's zip is more exact than PHP's "only in the old folder" rule, because phpMyAdmin releases are plain files with known contents. If the old zip can't be had (offline, unknown version), fall back to PHP's rule and say so.

## 4. User flow

### 4.1 GUI

1. **Check** (read-only): installed version and release date; newest version available and whether it supports the website's PHP; `auth_type` (with a plain-language warning if it's `config` with root and no password, even though `Require local` limits it to this computer); blowfish secret length (OK, too short or missing, never the value); configuration storage (database present, tables present or missing, control user can log in); `tmp` writability; `/phpmyadmin/` loads.
2. **Choose a version:** usually just "the newest 5.2.x"; other branches appear when `version.json` lists them. Versions that don't support the website's PHP are disabled, with the reason.
3. **Prepare** (production untouched): download and verify both the new and the old release; build the new folder; check `config.inc.php`; check configuration storage; **test it through a test Apache** (§5.4). Ends on a review: blockers, warnings, proposed `config.inc.php` fixes (each a checkbox), carried-over and left-behind items.
4. **Ready to switch:** summary, "no downtime; anyone logged in to phpMyAdmin is logged out", reviewed checkbox, typed XAMPP folder. Administrator rights are asked for only if the XAMPP folder isn't writable without them.
5. **Switching:** a few seconds.
6. **Finished:** version before and after, the login check, **Put my old phpMyAdmin back**, **Finalize** (deletes the old folder).

### 4.2 CLI

```text
xampp-toolbox phpmyadmin check
xampp-toolbox phpmyadmin release list [--online] | pin <version> [--approve]
xampp-toolbox phpmyadmin prepare <version> [--fix <name>...]
xampp-toolbox phpmyadmin storage-check <version>
xampp-toolbox phpmyadmin create-missing-tables <version> --approve --confirm-root <install>
xampp-toolbox phpmyadmin validate <version> [--port 8189]
xampp-toolbox phpmyadmin switch <version> --approve --confirm-root <install>
xampp-toolbox phpmyadmin rollback --approve --confirm-root <install>
xampp-toolbox phpmyadmin recover --approve --confirm-root <install>
xampp-toolbox phpmyadmin finalize [--delete-old --approve --confirm-root <install>]
xampp-toolbox phpmyadmin status
```

## 5. Design

### 5.1 Releases and trust

- `known-phpmyadmin-releases.json`: version, zip name, URL, `expected_sha256`, size, `php_versions`, `mysql_versions`, release date.
- `pin`: the SHA-256 from `<zip>.sha256` on `files.phpmyadmin.net` **and** from the downloads page on `www.phpmyadmin.net` must agree, and must match the download. Only `-all-languages.zip`.
- **OpenPGP signature (`.asc`):** not checked in the first version (it needs a crate such as `sequoia-openpgp` and a pinned release-key fingerprint). Two hashes over HTTPS from two hosts matches the PHP and MariaDB modes. Q4.
- Extract with `stage::extract_zip` into `phpmyadmin-staged\phpMyAdmin-<v>`, unwrapping the top folder; required files: `index.php`, `package.json` with the matching version, `libraries\`, `vendor\autoload.php`, `sql\create_tables.sql`.
- `php_versions` (`>=7.2,<8.4`) is parsed into a range, and that one parser serves this mode and the PHP mode's warning.

### 5.2 Configuration storage (the `phpmyadmin` database)

- Read the table names from the new release's `sql\create_tables.sql` and compare them with the `pma__` tables in the configured `pmadb` and the names in `config.inc.php`.
- Check the control user can connect over TCP from 127.0.0.1 and `SELECT` from `pmadb` (as root via `configure_client`: `SHOW GRANTS FOR 'pma'@'localhost'`). The check page states that `skip_name_resolve` must stay off for `pma@localhost` with no password.
- **Missing tables:** show the `CREATE TABLE IF NOT EXISTS` statements from the new release and, only with the user's tick, run them **before** the switch. That's safe because the old phpMyAdmin ignores tables it doesn't know. Changed tables (`ALTER`) are never run automatically; they're shown with the upgrade SQL file the release names.
- 5.2.x is expected to need nothing here; M0 confirms with 5.2.1 → 5.2.3.

### 5.3 `config.inc.php`

The literal-only parser (a Rust port of the historical `GetSetting` rules) reads every `$cfg[...]` and `$cfg['Servers'][$i][...]` assignment. It fails closed on anything it can't read as a literal and **never prints secret values**: blowfish secret, passwords and `controlpass` are shown as "set, N characters" or "empty".

Checks:

| Check | Level | Proposed fix (ticked by the user; new copy only) |
|---|---|---|
| `blowfish_secret` missing, or not 32 bytes (5.2 uses it as a sodium key) | Warning | Generate a random 32-byte secret, written as `sodium_hex2bin('…')`. Logs everyone out once. |
| `auth_type = 'config'` with root and no password | Warning | Switch to `cookie`. Only offered if root has a password, or the user is told they'll need one. |
| `TempDir` unset and `tmp\` not writable in the new folder | Blocker | Create `tmp\` (always done). |
| Settings the new version removed or renamed | Warning | Comment out, with a note. The list comes from the release's own `libraries\config.default.php`: a key that's set but missing there is unknown to the new version. |
| `pmadb` tables missing | Warning | §5.2. |
| A port or socket the MariaDB `my.ini` disagrees with | Warning | None. |

Each fix is applied to the prepared copy as a line edit with a backup of the original text, then the file is parsed again to prove the result is still literal-only and complete. The live file is never edited.

### 5.4 Test before switching

Reuse the PHP mode's **minimal-config test Apache** on 127.0.0.1:8080 (`php_update::prepare`): production's `httpd.exe`, read only, a generated config in the work folder. Unlike the PHP test, it loads the install's **current** `php` folder (read only) with a test `php.ini` whose logs, sessions, uploads and temp go to the work folder (the same `rewrite_dir_references`). Plus `Alias /phpmyadmin` → the prepared folder.

The implementation copies the prepared tree into a disposable web tree on port 8189 by default. Parsed literal edits replace/insert settings without duplicate assignments: `pmadb`/control credentials are cleared, `ZeroConf` is disabled and logs/temp/session paths are isolated. Original/prepared files are unchanged by runtime checks. Custom executable headers/footers/themes require manual qualification. The test can log in to the configured local database without writing configuration storage; other databases are only listed.

Requests, all to 127.0.0.1:8080:

1. `GET /phpmyadmin/` → 200; a body with the login form (cookie) or the main page (config); **no** `Fatal error`, `Warning:`, `Deprecated:` or `Notice:` in the body; nothing in the test PHP error log.
2. One theme CSS file and one JS bundle → 200 (proves the folder and alias are complete).
3. **A real cookie login, when a password is known.** It uses the same `XAMPP_TOOLBOX_DB_PASSWORD` / in-memory password the backup uses, sending the login token and cookies with a reqwest cookie store. It expects the main page, with the server version and at least the `mysql` database listed. That covers the "browser login was never proven" gap at protocol level. The GUI asks for the password for this step only and doesn't keep it.
4. With `config` auth: the main page loads without a login.

The same probe (1 and, if a password is given, 3) runs against production's `/phpmyadmin/` before and after the switch.

### 5.5 The switch

Under the production and work-folder locks, with the production-writes opt-in and the typed folder:

1. Refuse if a journal is open or a `phpMyAdmin-previous-*` folder exists (only one is kept). Refuse if the prepared marker doesn't match production's current version and `config.inc.php` hash, or a prepared file's hash changed.
2. Copy the prepared folder to `<xampp>\phpMyAdmin-incoming-<v>` and check its hashes.
3. Baseline: `/phpmyadmin/` probe (and login if a password is available), plus the normal HTTP health targets. **Last point to cancel.**
4. Journal. Rename `phpMyAdmin` → `phpMyAdmin-previous-<old>`, then the incoming folder → `phpMyAdmin`. On Windows a folder rename fails while any file in it is open. A request in progress can hold one for milliseconds, so **retry for up to 10 seconds**. If the first rename never succeeds, nothing changed. If the second fails, rename the first back.
5. Probe as in step 3. Failure → rename back (automatic, on by default), probe again.

There's no Apache restart. `opcache` (if enabled) re-checks timestamps by default, so it picks up the new files; M0 confirms this with opcache on, and if it doesn't, the switch offers an Apache restart.

**Neither the previous nor the failed folder is web-reachable:** only `<xampp>\phpMyAdmin` is aliased, and neither folder is under `htdocs`. Both still hold `config.inc.php` with its secrets. Finalize deletes the previous folder, and the report says where both are.

### 5.6 Interaction with other modes

- **Full upgrade:** after this mode, the install's phpMyAdmin is newer than XAMPP 8.2.12's 5.2.1. The audit and pre-flight warn: "this XAMPP brings phpMyAdmin 5.2.1; you're running 5.2.3". Promote should also carry over the user's `config.inc.php` (§9).
- **PHP mode:** the PHP check and prepare use `version.json`'s `php_versions` instead of the 5.2.1 threshold, warn on every update where the target PHP is outside phpMyAdmin's range (not only line changes), and link to this mode. Moving to PHP 8.4 or 8.5 says plainly that no released phpMyAdmin supports it yet.
- **MariaDB mode:** `mysql_versions` is checked against the target MariaDB, and `/phpmyadmin/` is in that mode's health check.

## 6. Where the code goes

```text
src/phpmyadmin_update/
  mod.rs          public API
  inventory.rs    the check
  release.rs      version.json, pin, download, verify (old and new)
  config.rs       literal-only config.inc.php parser, checks, fixes (§5.3)
  storage.rs      pmadb tables and control-user checks (§5.2)
  prepare.rs      build the folder, test Apache, probes (§5.4)
  switch.rs       journal, rename, rollback, finalize (§5.5)
src-tauri/src/phpmyadmin_update_commands.rs
ui/src/phpmyadmin-update.ts
```

## 7. Safety model

| Phase | Production changes | Can cancel |
|---|---|---|
| Check, prepare | None. The test logs in read-only, with `pmadb` off. Optional `CREATE TABLE IF NOT EXISTS` in `phpmyadmin`, only if ticked. | Yes |
| Switch 1–3 | An incoming folder next to `phpMyAdmin` | Yes; it's removed |
| Switch 4–5 | Folder swapped | No; failure means automatic rollback |

## 8. Shared groundwork (do this first, for both modes)

1. **One component version type.** Generalise `PhpVersion` (`major.minor.patch[-build]`) so phpMyAdmin and MariaDB use it, plus a range parser for `>=7.2,<8.4`.
2. **Folder-swap helpers in `src/component_swap.rs`**, taken out of `php_update::switch`: saving and loading the journal, `previous_dirs`, `confirm_typed_root`, copying an incoming folder with hash checks, and rename-with-retry. **Each mode keeps its own step enum and flow;** the PHP switch moves onto the helpers only where that's a straight extraction, with its existing tests as the regression check. No rewrite of a mode that works.
3. **`DbControl` next to `ApacheControl`** (MariaDB service or test-instance process), and test instances that can include MariaDB (MariaDB plan §5.7).
4. **Prepared-folder hashes** recorded at prepare and checked before the switch. This was an open item for PHP; do it once here and use it in all three modes.
5. **Several robocopy exclusions** in `jobs::run_robocopy`, so backups skip `php-previous-*`, `mysql-previous-*`, `mysql-failed-*` and `phpMyAdmin-previous-*`. This was an open item for PHP. For MariaDB it's essential: a previous folder is a whole data folder.
6. **One switch at a time across modes:** no component switch starts while another component's journal is open.
7. **"Newer than the XAMPP you're installing" in the audit and pre-flight,** for PHP (exists, warning), phpMyAdmin (warning) and MariaDB (**blocker**). That needs the staged XAMPP's bundled versions: read from the staged tree (`mysqld --version`, `phpMyAdmin\package.json`) once staged, and recorded on `XamppRelease` for the pinned seed.
8. **Mode chooser: two levels (Q1).**
   - **Level one**, the existing "What do you want to do?" screen: the **Update PHP only** card becomes **Update part of XAMPP** ("Update PHP, MariaDB or phpMyAdmin on their own. The rest of XAMPP stays as it is."). The others (Automatic upgrade, Advanced, Local HTTPS, Local domains) stay as they are, so level one keeps five cards.
   - **Level two**, a new screen "Which part do you want to update?": one card each for **PHP**, **MariaDB** and **phpMyAdmin**, in the same card style. Each card names the installed version and, once the read-only checks have run in the background, one status line ("8.2.12, missing security fixes", "10.4.32, no longer supported", "5.2.1, newer version available"). A card's button opens that mode's own Check page, so the PHP pages stay as built. The screen has a **Back** button to level one, and focus moves to its heading on entry, as `showMode` does now.
   - `Mode` in `ui/src/main.ts` gains `"parts"`, `"mariadb"` and `"phpmyadmin"`. Each mode's **Change mode** goes back to level two, not level one.
   - The `mode-php-note` under level one becomes one note for whichever part is below its minimum. Its button opens level two.
   - On launch, an open journal for any part opens that part's Finished page directly (as the PHP mode does today), skipping both choosers.

## 9. Fixes worth making regardless (found during this review)

- **The full upgrade loses the user's `config.inc.php`** (§0). Add it to what's carried over, or at least report the difference. On this machine it turns cookie login back into password-less automatic root login.
- The PHP mode's phpMyAdmin warning uses a fixed 5.2.1 threshold and only fires on line changes. Use `php_versions` (§5.6).
- `isolate` doesn't rewrite `config.inc.php`, so the staged test stack's phpMyAdmin connects to `127.0.0.1:3306`, which is **production** MariaDB, not the test database on 3307 (survey finding; not reproduced in this session).
- `/phpmyadmin/` isn't in the health targets; add it with a body check.

## 10. Decisions (taken 2026-10-31)

| | Question | Decision |
|---|---|---|
| **Q1** | Mode chooser layout | **Two levels:** an "Update part of XAMPP" card on the first chooser, then a screen with a card each for PHP, MariaDB and phpMyAdmin (§8.8). |
| **Q2** | Offer fixes to `config.inc.php`? | **Yes, opt-in per fix, new copy only** (§5.3). Never silently. |
| **Q3** | Create missing `pma__` tables? | **Opt-in, `CREATE TABLE IF NOT EXISTS` only,** before the switch. Never `ALTER`. |
| **Q4** | Verify the OpenPGP signature? | **Not in the first version;** two SHA-256 values from two hosts, as for PHP and MariaDB. Add it later if a pinned key fingerprint is wanted. |
| **Q5** | Allow a phpMyAdmin that doesn't declare support for the website's PHP? | **No in the version list;** but when there's no supported version at all (PHP 8.4/8.5 today), offer the newest one with an explicit "not supported on PHP x by phpMyAdmin" confirmation. That's still better than 5.2.1. |
| **Q6** | Login test password | **Ask in the GUI for this step only, never stored;** skip the login test without one. |

## 11. Milestones

| | What | Proof |
|---|---|---|
| **N0** | Research: compare `D:\xampp\phpMyAdmin` with the official 5.2.1 zip (does XAMPP change anything besides `config.inc.php`?); 5.2.1 → 5.2.3 `create_tables.sql` differences; does 5.2.3 run on PHP 8.4 / 8.5 (deprecation notices?); opcache behaviour after the rename; the cookie-login exchange (token, cookies) for §5.4. | Notes here |
| **N1** | Shared groundwork §8.1, 8.2, 8.4, 8.5, 8.6; the phpMyAdmin check (CLI and GUI); the PHP mode's warning moved to `php_versions`. | Unit tests; PHP-mode tests unchanged |
| **N2** | Releases: `version.json`, pin, download, verify. | Unit tests; hash-mismatch test |
| **N3** | Prepare: carry-over, config checks and fixes, storage check, test Apache, login probe. | Real prepare against `D:\xampp` (fingerprint before and after: unchanged) |
| **N4** | Switch, rollback, finalize on a test instance (which already copies `apache` and `php`; add `phpMyAdmin`). | Test instance: 5.2.1 → 5.2.3, forced failure (delete `vendor\autoload.php` in the prepared copy), rename blocked by an open file, rollback, finalize |
| **N5** | GUI, including the two-level chooser (§8.8); the PHP mode moves under it. | Playwright with a mocked backend; click-through against a test instance |
| **N6** | VM run through the GUI. | Results here |
