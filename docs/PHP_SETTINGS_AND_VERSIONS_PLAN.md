# Plan: PHP settings and Xdebug (3.3), several PHP versions (3.4)

**Status:** 3.3.0 built and verified; Windows VM qualification pending.
See [the change audit and hashes](PHP_SETTINGS_3_3_AUDIT.md).
3.4.0 is built and verified locally; see [its audit and artifact hashes](PHP_VERSIONS_3_4_AUDIT.md).
Windows VM acceptance remains pending. The 3.3.1 candidate remains staged for its separate full-upgrade
VM test. Decisions D1–D8 taken by the owner on
2026-11-29 (§1). Written 2026-11-29 against 3.2.5 (branch
`ui/desktop-shell`). It replaces the C2 and C3 sketches in
[SERVERS_AND_MAILPIT_PLAN.md §4](SERVERS_AND_MAILPIT_PLAN.md#4-part-c-features-that-live-on-the-servers-screen-32-and-later).
Line numbers are from 3.2.5, so check them again before starting.

As before, these are two releases. Each gets its own audit pass and VM
qualification. 3.4 builds on 3.3.

**Contents**

1. [Decisions](#1-decisions)
2. [What exists already](#2-what-exists-already)
3. [3.3: PHP settings and Xdebug](#3-33-php-settings-and-xdebug)
4. [3.4: several PHP versions side by side](#4-34-several-php-versions-side-by-side)
5. [Build order and sizes](#5-build-order-and-sizes)
6. [Risks](#6-risks)
7. [VM qualification checks](#7-vm-qualification-checks)

---

## 1. Decisions

Taken by the owner on 2026-11-29. D1–D4 and D8 follow the recommendations
below. D5, D6 and D7 became **settings**, off by default, so the default
behaviour is the recommendation and the alternative is one switch away
(§4.5).

| | Question | Decision |
| --- | --- | --- |
| D1 | **Xdebug download trust (R3, answered 2026-11-29).** xdebug.org publishes a SHA-256 for every Windows DLL, but only in the download link's `title` attribute on `https://xdebug.org/download` (and `/download/historical`), on the same host as the DLL. There's no separate checksum file, signature or machine-readable list. PHP's PECL builds (`downloads.php.net/~windows/pecl/releases/xdebug/`) are separate builds with different hashes and no checksums, so they can't serve as a second source. Verified: `php_xdebug-3.5.3-8.3-ts-vs16-x86_64.dll` hashes to the published `c178f050…0b439e`. Accept same-host SHA-256 as a new **AR-7**? | **Accepted**, worded like AR-6 (Tomcat's same-host SHA-512). Mitigations: HTTPS only, hash match before pinning, re-hash on every later use, size bound, and refusing a page whose format doesn't parse. Re-open if xdebug.org starts signing. |
| D2 | Which settings does 3.3 edit? | The list in §3.2. Nothing else; other lines are left exactly as they are. |
| D3 | Does Apply restart Apache by itself? | **Yes, after a confirmation.** mod_php reads `php.ini` only when Apache starts, so a change without a restart does nothing. Same health check and automatic rollback as a PHP update. |
| D4 | Where do kept PHP versions live (3.4)? | `<xampp>\php-versions\<version>\`, on the same drive, so a switch is two renames. |
| D5 | What does a **full upgrade** do with `php-versions\`? | **Setting, off by default:** *Carry kept PHP versions into the new install*. Off: not carried; the review page says "kept PHP versions stay with the old install", the new XAMPP's own PHP becomes active, and the rollback folder keeps them. On: each one is checked and copied into the new install (§4.5). |
| D6 | Are `php-versions\` folders included in backups? | **Setting, off by default:** *Include kept PHP versions in backups*. Off: excluded like `php-previous-*`, with the size and the exclusion noted in `HOW-TO-RESTORE.txt`. On: backed up and verified like the rest of the install (§4.5). |
| D7 | Can you install a PHP line that no longer gets security fixes? | **Setting, off by default:** *Allow installing PHP versions that no longer get security fixes*. Off: same rule as updates. On: the final build of an end-of-life 8.x line (today 8.0.30 and 8.1.34) can be installed as a kept version, still checked against windows.php.net's `sha256sum.txt` (§4.5). Either way, a kept version whose line has since reached end of life can be switched to, with a warning. |
| D8 | When a PHP update finishes, can you keep the old version installed instead of deleting it? | **Yes.** This is how most people will get their first kept version (§4.3). |

---

## 2. What exists already

Reuse these. Don't write a second copy.

- **Live-PHP guard:** `guard_live_php` in `src/php_update/extension_repair.rs` (~284). It takes the install and work-root operation locks and refuses while another update or a full upgrade is open. It also checks the PHP switch journal's state, and that the folder is the install's own `php`.
- **Verifying a change:** `verify_live_php` runs `httpd -t` and `php_startup_problems` (`extensions.rs` ~218).
- **Putting things back:** `failed_live_change`, `ProductionBackup` and `UndoLog` save the edited files and restore them on failure.
- **Turning extensions on:** `apply_extensions` (`extensions.rs` ~183). It uncomments or appends `extension=` lines and writes atomically. 3.3 widens it to turn extensions **off** too.
- **Repairing extensions:** `reconcile` and `repair_extensions`. They compare `ext\` with `php.ini`, copy missing DLLs, and refresh Apache's `LoadFile` preloads (`preload.rs`).
- **The PHP switch:** `src/php_update/switch.rs`. It's journalled: Apache is stopped, `php` is renamed to `php-previous-<v>` and the incoming folder renamed to `php`, then `httpd-xampp.conf`'s preloads are edited and Apache is started. Then the health check runs, with automatic rollback, recover, finalize and a typed-folder confirmation (`confirm_typed_root`). Apache service control is `apache_control_for`.
- **PHP downloads:** `src/php_update/release.rs`. It reads windows.php.net's `releases.json` and `sha256sum.txt`, pins a release, re-hashes on every use, and extracts with the hardened extractor.
- **Line support:** `support.rs` (end-of-life dates) and the version-choice cards from 3.2.3.
- **Xdebug today:** a same-line update copies `php_xdebug.dll` across (pass 12). A line change with Xdebug on is blocked, with turn-off / update / re-add steps. The PHP check notes "Xdebug is loaded", and `health.rs` recognises Xdebug's fatal-error page.
- **Editing ini files:** `set_ini_value` in `carry_forward.rs` (~685) handles sections, commented lines and multi-value keys. ANSI `php.ini` handling exists from pass 13 (`error.rs` `TextEncoding`). 3.3 should move the ini editing into one shared module instead of growing a third copy.
- **Stock `php.ini` quirks** (XAMPP 8.2; vendor copy under `xampp-migrate-scratch/local-work/m3-inst/php/php.ini`):
  - `[Date]` and `[Session]` appear twice, and `date.timezone=Europe/Berlin` sits in the second `[Date]` at the end of the file.
  - `;zend_extension=opcache` and the `opcache.*` lines are commented out under `[opcache]`.
  - There is no Xdebug section.
  - CRLF line endings.

---

## 3. 3.3: PHP settings and Xdebug

### 3.1 Where it lives

- **Screen:** a **Settings** page on the PHP component screen (Components → PHP → Settings). Its steps are Settings, Extensions, Xdebug, then Review and apply, in the shared wizard layout from `5d824eb`.
- **Entry points:** the Servers screen's Apache/PHP row gets a **PHP settings** button that opens the same page.
- **CLI:** `php settings show|set`, `php extensions list|enable|disable`, `php xdebug status|install|remove`.

### 3.2 Settings

| Setting | Input | Checks |
| --- | --- | --- |
| `memory_limit` | size (`512M`) or `-1` | PHP shorthand bytes (K/M/G) or `-1`; at least `32M` |
| `upload_max_filesize`, `post_max_size` | size | Warn if `post_max_size` < `upload_max_filesize`; warn if either exceeds `memory_limit` (unless that is `-1`) |
| `max_execution_time`, `max_input_time` | whole seconds | `0`–`3600`; `0` means no limit, which gets a warning |
| `max_input_vars` | whole number | `100`–`100000` |
| `display_errors` | On / Off | Note that On shows paths and errors to anyone who can reach the site |
| `error_reporting` | one of four presets: All; All except deprecations; All except deprecations and notices; Errors only | Written as the matching `E_*` expression; any other current value is shown read-only as "custom" |
| `date.timezone` | pick from the list PHP itself reports (`timezone_identifiers_list()` via `php.exe -r`) | Must be in that list |
| `opcache.enable`, `opcache.validate_timestamps` | On / Off | Turning OPcache on also turns on `zend_extension=opcache`; turning off `validate_timestamps` warns that edits to PHP files won't show until Apache restarts |

**How a setting is read:** the effective value is the last active line for that key in the file, whichever section it's in, because that's what PHP uses. The page shows that value and, if PHP has no line for it, PHP's built-in default from `php -n -r 'echo ini_get(...)'`.

**How a setting is written:**
- Edit the line PHP actually uses (the last active one).
- If there is no active line, uncomment the matching commented line in its usual section.
- Otherwise append the line to the right section. This is `[PHP]` for core settings, `[Date]` for `date.timezone` and `[opcache]` for OPcache settings; when the section appears twice, append to its last copy.
- Keep the file's encoding (UTF-8 or ANSI), its line endings and every other byte.
- Refuse a file with syntax this editor doesn't model, such as values with `${…}` or a key repeated in a way that can't be resolved.

### 3.3 Extensions

- **List:** every `php_*.dll` in `ext\`, with its on/off state from `php.ini`.
- **Unavailable extensions:** an extension that won't load is shown as unavailable with the reason, using the pass 38 check (no error box).
- **Turning off:** comments out the active `extension=` line(s). Turning on reuses `apply_extensions`.
- **Batching:** all changes go into the same Apply as the settings.

### 3.4 Xdebug

- **Status:**
  - whether a `php_xdebug*.dll` is present and `zend_extension=xdebug` is active;
  - its version, from `php -v` with the line enabled on a scratch ini copy;
  - whether it matches this PHP.
- **Finding the matching build:**
  - Read PHP's build from `php.exe -i`: the line `PHP Extension Build => API2022…,TS,VS16` gives thread safety and compiler, and `Architecture => x64` gives the architecture. Only x64 is supported; refuse anything else with the reason.
  - Read the newest stable Xdebug (skip pre-releases) from `https://xdebug.org/download`.
  - From each `<a title="SHA256:&nbsp;<64 hex>" href="/files/php_xdebug-<ver>-<php major.minor>-<ts|nts>-<vsNN>-x86_64.dll">`, take the version, PHP line, thread safety, compiler and hash.
  - Since 3.4.1 the order is `-ts-vs16-`. Older files use `-vs16-` and `-vs16-nts-` instead; only the current form is accepted, because only the newest stable release is offered.
  - If no link matches this PHP's line, TS/NTS and compiler, refuse with what was looked for. Never pick a near match.
- **Install:**
  1. Download over HTTPS into `<work>\xdebug\<file>`, capped at 8 MiB.
  2. Check the SHA-256 against the published hash, then pin it in `<work>\known-xdebug-releases.json` (file name, hash, size, source URL and date).
  3. Re-hash the file whenever it's used.
  4. Copy it into `<xampp>\php\ext\php_xdebug.dll`. This is the name the pass 12 same-line copy and the PHP check already expect.
  5. Add a `[XDebug]` section with `zend_extension=xdebug`, `xdebug.mode=debug`, `xdebug.client_port=9003` and `xdebug.start_with_request=trigger`.
  6. Apply as in §3.5.
- **Warning before install:** Xdebug makes every request slower, and in debug mode a page can connect out to a debugger on port 9003. It's meant for this computer, not a shared server.
- **Remove:** comments out the `[XDebug]` lines, then applies as in §3.5. The DLL is moved to `<work>\xdebug\removed\` rather than deleted.
- **During a PHP update:** if Xdebug is on and the target PHP needs a different build, prepare looks up the matching build and offers **Download the matching Xdebug** instead of today's turn-off / update / re-add steps. It's the same pinned download, placed into the staged PHP's `ext\`.

### 3.5 Apply (one action for everything on the page)

1. Confirm the typed XAMPP folder (`confirm_typed_root`) and get administrator rights, as for a PHP update.
2. Take the locks and checks from `guard_live_php`.
3. Write a journal, `<work>\php-settings-journal.json`, with steps Started, Saved, Written, ApacheRestarted, Verified and RolledBack.
4. Register it under `Component::Php` so a PHP update, a full upgrade and the other components refuse while it's open, and it refuses while they are.
5. Save `php.ini` with `ProductionBackup`, and the Xdebug DLL with `UndoLog` if one is installed.
6. Write the new `php.ini` atomically.
7. Check before restarting. Every check runs PHP with `-c <the new php.ini>` (not `-n`), so the same file Apache will load is tested:
   - `php_startup_problems`, so every extension and setting loads without a message;
   - `php -c <new php.ini> -m`, which must list the expected modules;
   - `httpd -t`.

   Any failure puts the file back without restarting Apache.
8. Take the health baseline the PHP switch uses.
9. Restart Apache through `apache_control_for`.
10. Run the health check. On a regression (a site that loaded now fails or shows a PHP fatal error), put the saved files back, restart Apache, check health again, and report what failed.
11. Mark the journal Verified. **Recover** reads it after a crash, puts the saved copy back and restarts Apache. It's offered at launch the same way the other journals are.

The report lists each changed line (old and new), the backup folder, and the health result.

### 3.6 Refusals

Apply refuses, with the reason, when:
- a PHP update journal is open (`require_repairable_php_state`), or a full upgrade or any other component update is open;
- `php.ini` is missing, can't be read, or has syntax the editor doesn't model;
- Apache isn't installed as a service (the same message as pre-flight);
- the PHP folder is a test instance (`test_instance::is_test_instance`).

### 3.7 Tests

- **Ini editing** (unit tests, using the stock vendor `php.ini` as a fixture):
  - every setting: active line, commented line, missing line, duplicate sections;
  - `date.timezone` in the second `[Date]`;
  - CRLF line endings;
  - an ANSI file with an accented comment;
  - unsupported syntax is refused;
  - a round trip without changes is byte-identical.
- **Validation:** each check's limits, and the warnings for `post_max_size` and `memory_limit`.
- **Xdebug page parser:** fixtures for the current page and the old `-vs16-nts-` naming. Also: no match for this build, a malformed hash, a pre-release skipped, a changed page layout refused, and an oversized download refused.
- **Apply:**
  - with a fake Apache controller and a fake health check: success, a failed check before restart (nothing restarted), and a health regression that rolls back;
  - recover at each journal step;
  - refused while each other journal is open.
- **UI smoke:** the page, its validation messages, Review, and the Apply and rollback outcomes, with mocked IPC.
- **Real runs:** a lean copy (PHP and Apache binaries plus a tiny config, never the whole XAMPP or real data). Install Xdebug from the pinned download, apply settings, then remove it.

---

## 4. 3.4: several PHP versions side by side

### 4.1 Model

- **Kept versions:** each one is a complete PHP folder at `<xampp>\php-versions\<version>\`, with its own `php.ini` and `ext\`. The active version is always `<xampp>\php`, so Apache's configuration, `PHPIniDir` and everything else that expects `php\` stays unchanged.
- **Switching** is the existing switch with different source and destination folders:
  - the incoming folder is `php-versions\<target>` instead of a prepared staging folder;
  - the outgoing `php` goes to `php-versions\<current>` instead of `php-previous-<v>`.
  - The journal gains `kept: true`.
- **Apache preloads:** each version needs its own `LoadFile` preloads, which `preload.rs` already rewrites for the incoming PHP.
- **Supported versions:** PHP 8.x lines only. All of them use `php8apache2_4.dll` and `php8ts.dll`. Anything else is refused.

### 4.2 Actions

- **Versions…** on the Servers screen's PHP row, and as a page on the PHP component screen, lists:
  - the active version;
  - each kept version, with its size, line support status and whether its Xdebug (if any) matches.
- **Install another version:**
  - Uses the existing prepare in full: verified download, extension and VC++ runtime checks, `httpd -t` and the test server.
  - Extensions and the 3.3 settings are carried from the active `php.ini`, the same way a same-line update carries them.
  - The result is moved into `php-versions\<v>` instead of being switched in, with a "Switch to it now" option.
  - End-of-life lines can't be installed unless the D7 setting is on (§4.5).
- **Switch to an installed version:**
  - Skips the download and the test server, but keeps everything else: the typed-folder confirmation, administrator rights, the journal, stopping and starting Apache, a check that the site reports the new PHP version, the health check and automatic rollback.
  - When rolled back, the target goes back to `php-versions\`.
  - If Xdebug is on in the target's `php.ini` but its DLL doesn't match, the switch refuses before stopping Apache and offers the matching download from 3.3.
- **Update the active version:** the normal PHP update to the newest patch on the active line. At finalize it offers **Keep PHP x.y.z installed** (D8), which moves `php-previous-x.y.z` into `php-versions\` instead of deleting it.
- **Remove a kept version:**
  - typed-folder confirmation;
  - never the active one;
  - refused while any journal is open;
  - the folder is deleted with the existing guarded delete used by finalize.

### 4.3 Interaction with the rest of the app

- **Full upgrade:** depends on the D5 setting (§4.5). By default, pre-flight and carry-forward list `php-versions\` as "kept PHP versions stay with the old install", promote doesn't copy it, and the rollback folder keeps it. Today's refusal of `*-previous-*` and `*-failed-*` folders (pass 7) is left as it is.
- **Backups:** depends on the D6 setting (§4.5). By default they're excluded, with the size noted, and `HOW-TO-RESTORE.txt` says so.
- **PHP update and finalize:** `php-versions\` is never touched except by D8's keep option.
- **Settings (3.3)** edit only the active `php\`. Each kept version keeps its own settings until it's switched in.
- **Servers screen and status bar:** show the active PHP version. The PHP row shows how many versions are kept.

### 4.5 Settings for D5, D6 and D7

Three new switches in Settings, under a **PHP versions** group, all off by default. Each follows the existing pattern used by `keep_old_dashboard`:
- a `#[serde(default)]` bool in `AppSettings` (`src-tauri/src/state.rs`), synced into a library override by `sync_operator_settings_from_settings`;
- an `XAMPP_TOOLBOX_*` environment variable that wins at launch, which is how the CLI sets them;
- a line in `OperatorSettingsStatus`, so the status shows where the value came from.

| Setting | Field / environment variable | When on |
| --- | --- | --- |
| Carry kept PHP versions into the new install (D5) | `carry_kept_php_versions` / `XAMPP_TOOLBOX_CARRY_KEPT_PHP_VERSIONS` | See below. |
| Include kept PHP versions in backups (D6) | `backup_kept_php_versions` / `XAMPP_TOOLBOX_BACKUP_KEPT_PHP_VERSIONS` | `php-versions\` is copied into the backup's `files\`, gets inventory hashes, and is verified like everything else. `HOW-TO-RESTORE.txt` lists the kept versions and says the active one is `php\`. The backup size estimate and the downtime estimate include it. |
| Allow installing PHP versions that no longer get security fixes (D7) | `allow_end_of_life_php_installs` / `XAMPP_TOOLBOX_ALLOW_END_OF_LIFE_PHP_INSTALLS` | See below. |

**D5 when on:**
- **Pre-flight** checks each kept version: it must be PHP 8.x, `php.exe -n -v` must start, and its `php8apache2_4.dll` must load in the new Apache's `httpd -t` with a scratch config. A version that fails is listed with the reason, and the upgrade refuses until that version is removed or the setting is turned off.
- **The assembly preview** copies `php-versions\` into the new install.
- **The review page** lists the kept versions that will be carried.
- **The kept versions' own files are left unchanged.** Paths in their `php.ini` point at `<xampp>\php`, which is the same folder after promote.
- **Downtime:** the estimate includes the copy.
- **Rollback:** a rollback restores the old install with its own `php-versions\`.

**D7 when on:**
- **Choosing:** the install list also offers the final build of each end-of-life 8.x line that `releases.json` and `sha256sum.txt` still list (checked 2026-11-29: 8.0.30 and 8.1.34). They aren't hidden as unavailable.
- **Each choice shows** "No security fixes since <date>", and installing it needs an extra confirmation.
- **Same trust path:** the download is checked against the same `sha256sum.txt` as supported lines; nothing weaker is accepted.
- **Updates are unchanged:** a normal PHP update still can't target an end-of-life line. The setting only widens what can be installed as a kept version.
- **Switching:** switching to such a version warns as in D7.
- **Not available:** 7.x is never offered, because it isn't 8.x (§4.1).

**When the value is read:** D5 and D6 are read when a run's assembly preview or backup is made, and the value is recorded in it. A preview made with a different D5 value counts as out of date, so promote refuses until it's rebuilt. Changing D6 after a backup doesn't change that backup; the next backup uses the new value. This avoids the live-read problem `keep_old_dashboard` has, where the setting is read at assembly time.

### 4.6 Tests

- **Switch:**
  - kept to active and back;
  - rollback on a health regression, with the target returned to `php-versions\`;
  - recover at each step with `kept: true`;
  - refusals: a non-8.x target, a missing folder, the target already active, an Xdebug mismatch, an open journal.
- **Install:** ends in `php-versions\`; extensions and settings are carried; end-of-life lines refused.
- **Finalize with Keep:** the folder ends up in `php-versions\`, and the journal closes.
- **Remove:** refuses the active version and refuses while a journal is open; the typed folder is required.
- **Full upgrade, D5 off:** pre-flight and review list `php-versions\`; promote leaves it behind; rollback restores it.
- **Full upgrade, D5 on:**
  - kept versions are carried and switchable in the new install;
  - a version that fails the pre-flight check refuses the upgrade, naming it;
  - a preview built with the other value is refused as out of date.
- **Backups, D6 off:** `php-versions\` is excluded and noted. **D6 on:** it's included, inventoried, verified, and listed in `HOW-TO-RESTORE.txt`.
- **D7:**
  - off: 8.0 and 8.1 can't be chosen.
  - on: their final builds can be installed after the extra confirmation, with the checksum still required; a normal update still can't target them; 7.x is never offered.
- **Settings plumbing:** each environment variable wins over Settings, and `OperatorSettingsStatus` reports the source.
- **UI smoke:** the Versions page, install, switch, rollback outcome and remove, with mocked IPC.
- **Real runs:** a lean copy with two PHP 8 versions. Switch both ways, force a rollback, then remove one.

---

## 5. Build order and sizes

Sizes are agent time plus review, the same measure as the earlier plan, and they're rough.

| Step | Work | Version | Size |
| --- | --- | --- | --- |
| S1 | D1–D8 decided; AR-7 written into `ACCEPTED-RISKS.md` (done 2026-11-29) | 3.3 | done |
| S2 | Shared ini editor module (moved out of `carry_forward.rs` and `extensions.rs`), settings read and validation, tests | 3.3 | ~45 min |
| S3 | Apply with journal, restart, health check, rollback and recover; extensions off; CLI `php settings` and `php extensions` | 3.3 | ~60 min |
| S4 | Xdebug: page parser, pinning, install and remove, PHP update integration, CLI `php xdebug` | 3.3 | ~60 min |
| S5 | Settings page, Servers entry point, smoke tests; docs (`GUI.md`, `OPERATOR.md`, `FEATURE_MATRIX.md`) | 3.3 | ~60 min |
| S6 | Audit pass, fixes, version 3.3.0, canonical release build | 3.3 | ~60 min plus fixes |
| S7 | Kept-version model and switch variant, journal `kept`, finalize Keep, remove; CLI `php versions` | 3.4 | Done locally |
| S8 | Install to `php-versions\`; full-upgrade, backup and restore-notes handling, both ways for D5 and D6 | 3.4 | Implemented; full VM combinations pending |
| S8b | The three settings (D5, D6, D7): `AppSettings`, environment variables, status, the Settings page group, recording D5/D6 in the preview and backup; the end-of-life install path | 3.4 | Implemented; actual end-of-life download pending VM qualification |
| S9 | Versions page, Servers PHP row, smoke tests, docs | 3.4 | Done locally |
| S10 | Audit pass, fixes, version 3.4.0, canonical release build | 3.4 | Built and verified; VM acceptance pending |

The earlier sketch estimated 90 minutes for 3.3 and 120 for 3.4. That was before the journal and recovery, the shared ini editor, the PHP update integration and the full-upgrade handling, which this plan includes.

---

## 6. Risks

- **The Xdebug page is HTML, not an API.** A layout change makes the parser find nothing, so install refuses rather than guesses. That's safe but blocks installs until the parser is updated; the refusal says to install Xdebug by hand in the meantime.
- **Same-host hash (AR-7).** A compromised xdebug.org could serve a matching DLL and hash. This is the same class as AR-1 and AR-6.
- **Restarting Apache takes sites down for a few seconds.** The confirmation says so, and the health check catches a broken restart.
- **Settings that pass every check but break a site** (a lower `memory_limit`, say) are caught only if a baseline URL fails. The report says which settings changed, so they can be undone.
- **Disk use:** each kept PHP is about 100–250 MB, and the Versions page shows sizes. There's no cap.
- **VC++ runtime:** PHP 8.4 and later need the VS17 runtime. The existing prepare check covers installs, and switching to a kept version re-checks it before stopping Apache.
- **End-of-life PHP (D7 on)** gets no security fixes. A site on it is exposed to known holes, which matters most if Apache is reachable from the network. The setting is off by default and each install asks again.
- **Carried kept versions (D5 on)** were built for the old install's Apache. Pre-flight checks that each one loads in the new Apache, but one that loads can still misbehave. Switching to it runs the health check and rolls back automatically.
- **Backups with kept versions (D6 on)** are larger and slower to make and verify.
- **A user editing `php.ini` by hand while the page is open:** Apply re-reads the file and refuses if its hash changed since the page loaded.

---

## 7. VM qualification checks

**3.3**
- Change each setting, apply it, and confirm the sites load and `phpinfo()` shows the new value.
- Force a regression using a valid limit (at least `32M`) below a test site's
  requirements: Apply rolls back and the site loads again. `8M` is refused
  by validation, before any change.
- Kill the app during the Apache restart, relaunch, and run Recover.
- Install Xdebug, then confirm with a debugger on port 9003 that a trigger request connects. Remove it again.
- Run a same-line PHP update with Xdebug on: the DLL is carried. Run a line change with Xdebug on: the matching download is offered and works.
- With an ANSI `php.ini` containing an accented comment, Apply keeps the file byte-identical apart from the edited lines.

**3.4**
- Install a second PHP 8 line. Switch to it and back, check `phpinfo()` each time, and force one rollback.
- Finalize an update with Keep; the old version appears under Versions.
- Run a full upgrade with kept versions and D5 off: they're listed on review, left in the rollback folder, and absent from the new install.
- Run it again with D5 on: they're carried, and switching to one in the new install works. Roll the upgrade back: the old install has its own kept versions.
- With D6 off, a backup excludes `php-versions\` and `HOW-TO-RESTORE.txt` says so. With D6 on, it's included and verified, and restoring by following `HOW-TO-RESTORE.txt` brings the kept versions back.
- With D7 on, install PHP 8.1.34 as a kept version and switch to it: the warning appears and the site loads. With D7 off, 8.1 can't be chosen.
- Remove a kept version.
