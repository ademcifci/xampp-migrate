# PHP-only update mode — plan

**Status:** Decisions taken (§9). P0 done (§0). P1 done: `xampp-toolbox php check`, the GUI mode **Update PHP only** with its check page, the mode-chooser warning, and the audit and pre-flight warnings (Q6). P2 done: `php release list [--online]`, `php release pin <line|version> [--approve]` (both published SHA-256 hashes must agree with the download; PHP 7 and end-of-life lines refused) and `php download <version>` (verify and extract to `php-staged\php-<version>` in the work folder), checked against windows.php.net with 8.2.35-1. P3 done: `php prepare <version>` (§0.1 has what it found). P4 done on a test instance (§0.2): `php switch`, `php rollback`, `php finalize`, `php status`, `php test-instance create|start|stop`. P5 done (GUI pages 2–6, Playwright-tested against a mocked backend; §0.3). P6 in progress (§0.4): the first VM prepare found that XAMPP doesn't put PHP on `PATH`; fixed by preloading every DLL PHP needs that Apache lacks or has older.

## 0.4 P6 findings so far (2026-10-31)

**0.10.3 DLL preload fix:** a subsequent 8.2.35 → 8.3.36-1 VM switch reported
rollback after Apache tried to load `php/icudt71.dll`. The updater previously
only appended preloads, leaving references generated for an older PHP. It now
reconciles its managed block for each target, recognizing both the old generated
header and new explicit begin/end markers. Unrelated custom directives remain.
Literal LoadFile references into the active PHP directory are checked against
the prepared target; missing unmarked/custom DLL references block before a
switch rather than being silently deleted. Malformed managed blocks require
manual review.

Preparation tests the resulting PHP preload list and records a hash of the
reconciled Apache configuration. The switch requires that hash, rechecks the
source/target and writes exactly that plan. **Older preparations must be
prepared again.** Any configuration change is backed up, including removal of
an obsolete block when the new preload list is empty; rollback restores the
original configuration. This does not copy old ICU binaries into a new PHP.
Tests cover legacy ICU replacement, dependency order, CRLF/custom preservation,
idempotence, empty replacements, missing custom DLLs, malformed blocks,
preparation compatibility and rollback with/without new preloads.

For the reported rolled-back run: finalize it (deletion of its failed copy is
optional), install 0.10.3, prepare the target again, then retry the switch.
Separate live-service VM acceptance remains pending.

**0.10.2 retained-PHP fix:** existing `php-previous-*` folders no longer block
another update. The switch chooses an unused sibling name, for example
`php-previous-8.2.12-2`, and records that exact path in its journal. The GUI
previews the available name; the switch checks again under the installation
lock. Existing folders/files are preserved. Recovery and finalization use only
the journal's backup path. Finalization keeps it by default; explicit deletion
affects only that update's copy. Archived journal filenames are unique even
when finalizations happen within the same second. Existing legacy journals
remain readable, and active/unreadable journals still block a new switch.

Regression coverage uses synthetic folders and fake Apache controls to exercise
same-version name collisions, different retained versions, occupied filenames,
old/new journal recovery after either rename, keep/delete finalization, separate
archive records and the existing recovery gates. The UI smoke flow previews and
uses a suffixed backup. Separate live-service VM acceptance remains pending.

**First VM prepare (XAMPP at `C:\xampp`, 8.2.12 → 8.2.35-1) was blocked:** under Apache the new PHP didn't load curl or intl. The P3/P4 runs passed only because the development machine has `D:\xampp\php` on the system `PATH`. **XAMPP doesn't add it:** it ships copies of the DLLs PHP's extensions need in `apache\bin` (ICU 71, libssh2, nghttp2, OpenSSL, zlib, brotlicommon/brotlienc), which Windows finds because it's Apache's own folder.

- **curl:** PHP 8.2.35's `php_curl.dll` imports `brotlidec.dll`, which 8.2.12's didn't and XAMPP's `apache\bin` doesn't have. Reproduced on a test instance made from the official XAMPP 8.2.12 zip (SHA-256 matches the pinned seed) with no XAMPP folder on `PATH`.
- **intl:** imports the same ICU 71 DLLs as before. Stock XAMPP has them in `apache\bin`, and intl loaded there; it failed on the VM, whose Apache also reported OpenSSL 3.0.11 where stock 8.2.12 ships 3.1.3. So the VM's `apache\bin` differs from stock. Reproduced by removing ICU from a stock copy's `apache\bin` with `extension=intl` on (stock `php.ini` has it commented out).
- **Fix:** prepare now reads the import tables of `php8ts.dll`, `php8apache2_4.dll` and every enabled extension, follows them to the DLLs in PHP's folder, and preloads (`LoadFile`) any that Apache **lacks** as well as any where Apache's copy is **older** (still never downgrading Apache's own). Preloads are in dependency order (e.g. `icudt71` → `icuuc71` → `icuin71` → `icuio71`). DLLs XAMPP's config already loads (`libpq`, `libsqlite3`) are left to it. The `PATH` finding is now information, not a warning, and no longer claims XAMPP adds the folder.
- **Proof:** stock XAMPP 8.2.12 copy, no XAMPP folder on `PATH`: prepare ready; switch (website 8.2.12 → 8.2.35, a probe page reports curl with brotli and intl loaded); rollback (LoadFile lines removed, 8.2.12 with curl and intl); finalize. Same with Apache's ICU removed: ICU preloaded in order, intl loads. `D:\xampp` fingerprint unchanged.
- **Confirmed on the VM with 0.7.10:** prepare passed and the switch to 8.2.35-1 succeeded, through the GUI. Still open: what changed the VM's `apache\bin` (OpenSSL 3.0.11), and the rest of P6 (line change, forced failure, crash during the switch).

## 0.3 P5 notes (2026-10-30)

- **Pages as built:** Check → Choose a PHP version → Prepare the new PHP → Ready to switch → Switching PHP → Finished. "Recover" is the Finished page for a journal that stopped part-way (only **Put my old PHP back** is offered there); after a rollback, Finished offers Finalize, which deletes the failed PHP if ticked. On launch, an open journal (not rolled back) opens the PHP screen on Finished, so Restart as administrator from a rollback lands back there.
- **Authorization:** the GUI passes `allow_production_writes: true` to the library only after `switch::confirm_typed_root` accepts the typed folder (same normalization as the automatic upgrade). Administrator rights are still checked by `apache_control`. A test instance needs neither the restart nor elevation; the typed folder is still asked for.
- **Cancel:** the switch now checks for cancellation once, after the incoming copy and the health baseline and before the journal is written (plan §7); it removes the incoming copy. The page disables Cancel when progress reports "Stopping …".
- **Version list:** online current builds plus pinned ones. The installed release and anything older are disabled, as are end-of-life lines. A build already prepared for this install and its current PHP (`check_prepared`) is offered on the check page, so a restart as administrator doesn't mean preparing again.
- **Not yet run against the real backend through the GUI.** The library calls are the ones the CLI runs (tested on a test instance in P4); the IPC layer is a thin wrapper. P6 should include one GUI run on the VM.

## 0.2 P4 findings (2026-10-30)

Everything ran against a **test instance**: `php test-instance create --to <folder> --port 8181` copies an install's `apache` and `php` folders (reading the source only), points every config and `php.ini` reference at the copy, listens on `127.0.0.1:8181` only with SSL off, and marks it with `xampp-toolbox-test-instance.json`. The switch then runs exactly as on a real install, except that the instance's Apache is a process this app starts and stops instead of the Windows service. A real install additionally needs `--approve`, `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` and administrator rights. `D:\xampp` was fingerprinted before and after: unchanged.

Runs on the instance (copy of XAMPP 8.2.12):

| Run | Result |
|---|---|
| 8.2.12 → 8.2.35-1 | Switched in 5 s; the website reports 8.2.35; `LoadFile` lines for `libssh2.dll` and `nghttp2.dll` added |
| `php rollback` | 8.2.12 back in 2 s; `httpd-xampp.conf` restored |
| 8.2.12 → 8.2.35-1 again, `php finalize --delete-old` | Switched; previous PHP deleted; journal archived to `reports\` |
| 8.2.35 → 8.4.27-1 (line change) | Switched in 5 s; website reports 8.4.27 |
| `php rollback` | 8.2.35 back; its `LoadFile` lines kept (it needs them too) |
| 8.2.35 → 8.4.27-1 with the prepared `php8apache2_4.dll` corrupted | `httpd -t` failed after the swap; rolled back automatically; website stayed on 8.2.35 |

Found and fixed:

- **Line changes trip on deprecated settings.** PHP 8.4 deprecates `session.sid_length` and `session.sid_bits_per_character`, which XAMPP's `php.ini` sets, so prepare blocked. Prepare now comments out settings the new PHP reports as deprecated in the **prepared** `php.ini` only (production's is untouched), says so, and tests again. Any other startup message still blocks.
- **The tool's output never ended after starting the test Apache.** The background Apache inherited the tool's stdout, so anything reading the output (a script, a pipe) waited forever although the switch had finished. The tool now clears the inherit flag on its own std handles before starting it.
- **The folder rewrite matched inside longer paths** (`.../staged/xampp-8.2.12/xampp/apache`). A reference now only matches where a path starts (after a quote, space, `=`, `;`, `,`, `(`).
- **Downgrade warning (§5.8):** the automatic upgrade's pre-flight warns when the XAMPP being installed brings an older PHP than the install runs.

Noticed, not changed:

- **Production config leftover:** `D:\xampp\apache\conf\extra\httpd-autoindex.conf` aliases `/icons/` to `D:/xampp-upgrade/staged/xampp-8.2.12/xampp/apache/icons/`, which no longer exists (two commented-out lines in `httpd-vhosts.conf` name the same path). Likely a staging path that leaked into production during an earlier full-upgrade run; worth checking the full upgrade's config carry-over.

Still open from §5.8 and P4:

- Full file-copy backups now exclude component remnants, including all `php-previous-*` names and their numbered suffixes. Retained copies stay separate from the active `php` folder.
- **The prepared folder isn't re-verified before the switch** beyond its key files existing; a folder changed after prepare is caught by `httpd -t` and the website check, then rolled back (the corrupted-DLL run above). Recording file hashes at prepare would catch it before Apache stops.
- **Recovery after a crash** is `php rollback`, which works from whatever step the journal reached. A Windows service install hasn't been tried (no test instance runs as a service).
**Date:** 2026-10-30
**Applies to:** xampp-toolbox v0.7.8

---

## 0.1 P3 findings (2026-10-30)

`php prepare 8.2` against `D:\xampp` (PHP 8.2.12 → 8.2.35-1). Verified afterwards: no file under `D:\xampp\php`, `apache\conf`, `apache\bin` or `apache\modules` changed, and no file was added to `apache\logs` (2,216 entries compared).

**What prepare does.** Only reads the XAMPP folder; writes `php-staged\php-<version>` (the build that will be installed) and `php-test\` (everything for testing) in the work folder.

1. Extract the pinned build, then copy XAMPP's extras in from the old `php` folder: top-level entries only the old folder has, except the old build's top-level `.dll`, `.exe` and `.lib` files; plus, inside folders both have (except `ext`, `lib`, `dev`), files only the old one has. Never overwrites.
2. Copy production's `php.ini` unchanged into the prepared folder (its `\xampp\php\...` paths become right once the folder is renamed to `php`).
3. Write a **test `php.ini`**: every reference to the old `php` folder (absolute, or drive-relative `\xampp\php`) points at the prepared folder, and logs, sessions, uploads and temp files go to `php-test\`.
4. Check every enabled extension has a DLL in the new `ext`. Within one release line (8.2.x to 8.2.y), an enabled DLL the official zip lacks (Xdebug, sqlsrv, imagick, APCu, Redis) is first copied from the current `ext` (2.0.12); steps 5 and 7 then prove it loads.
5. Run the new `php.exe` with the test `php.ini` from `php-test\`: no startup messages, the expected version, and every module the current PHP loads.
6. Compare the Visual C++ runtime with what the build needs.
7. `httpd -t`, then start a test Apache on 127.0.0.1:8080 and load a test page: PHP must run as `apache2handler`, at the expected version, with every extension the current PHP loads.

**The test Apache.** Production's own `httpd.exe`, read-only, with a **minimal generated config**, not a copy of production's (§5.6 originally). A copy would write logs, a PID file and an SSL session cache into `apache\logs` and try to listen on 80 and 443. The minimal config sets `ServerRoot`, `ErrorLog`, `PidFile`, `DocumentRoot` and `PHPINIDir` in `php-test\`, listens on 127.0.0.1:8080 only, and loads three modules (`authz_core`, `mime`, `dir`) from production's `apache\modules`, read-only.

**`PATH` decides which DLLs PHP's extensions get.** The machine `PATH` here contains `D:\xampp\php`; that's how Apache finds PHP's supporting DLLs. The test runs with that entry swapped for the prepared folder, which is how production will look after the switch. If `PATH` didn't contain the `php` folder, the test leaves it as is and fails the same way production would.

Three problems found and fixed along the way, each of which a real switch would have hit:

- **`browscap.ini` lost.** The first carry-over skipped XAMPP's `extras` folder because the official zip has one too, so `extras\browscap.ini` (which `php.ini` names) was missing. PHP can't start without it ("Unable to start standard module"). Hence the "inside folders both have" rule in step 1; it adds 167 files to `extras`, including the MIB files Apache's config points at.
- **The command-line test read production.** Drive-relative paths (`\xampp\php\extras\browscap.ini`) resolved against the drive the app ran from, which happened to be D:. Hence step 3's rewrite of every folder reference and running from `php-test\`.
- **curl doesn't load under XAMPP's Apache.** Windows looks in the program's folder (`apache\bin`) before `PATH`, and Apache ships its own copies of DLLs PHP also uses. XAMPP 8.2.12's match its PHP 8.2.12; PHP 8.2.35 needs newer ones:

  | DLL | `apache\bin` | old PHP | new PHP |
  |---|---|---|---|
  | `libssh2.dll` | 1.10.0 | 1.10.0 | 1.11.1 |
  | `nghttp2.dll` | 1.57.0 | 1.57.0 | 1.70.0 |
  | `libcrypto-3-x64.dll`, `libssl-3-x64.dll` | 3.1.3 | 3.0.11 | 3.0.22 |

  `php_curl.dll` failed with "The specified procedure could not be found". **Fix: load PHP's copy first with `LoadFile`, but only where PHP's copy is newer than Apache's** (`libssh2`, `nghttp2`). OpenSSL is the other way round: Apache's 3.1.3 is newer and 3.x stays compatible, which is why it works today; loading PHP's older copy first would downgrade what mod_ssl uses. With the two `LoadFile` lines, all 43 extensions load under Apache, curl included. The extension check under Apache (step 7) now catches this kind of failure; before it was added, the test page reported success while curl was missing.

**Consequence for P4:** swapping the folder is no longer enough. The switch must also add those `LoadFile` lines to `apache\conf\extra\httpd-xampp.conf` (before the existing `LoadFile "…/php/php8ts.dll"`), pointing into the `php` folder, keep a backup of that file, and restore it on rollback (§5.7).

## 0. P0 findings (2026-10-30)

Checked against the XAMPP 8.2.12 install on this machine (`D:\xampp`, Apache and MariaDB registered as services `Apache2.4` and `mysql`) and against windows.php.net.

**windows.php.net**

- `https://windows.php.net/downloads/releases/releases.json` lists **only the newest build of each line**, keyed by line (`"8.2"`), with `version` and one entry per build type: `ts-vs16-x64`, `nts-vs17-x64`, etc. Each has `zip.path`, `zip.size` (a string such as `"32.33MB"`) and `zip.sha256`. `sha256sum.txt` in the same folder agrees.
- **Versions can carry a rebuild suffix:** today's builds are `8.2.35-1`, `8.3.36-1`, `8.4.27-1` and `8.5.12-1`. That's the same PHP version as `8.2.35`, rebuilt, and both zips stay downloadable. Parse it as PHP version plus build number; prefer the highest build.
- **Older builds move to `releases/archives/`**, which redirects to `https://downloads.php.net/~windows/releases/archives/`. The archive only publishes **SHA-1** (`sha1sum.txt`), not SHA-256.
- **Decision from this:** pin only builds that have a published SHA-256, which means the current build of each line, and that's what users want anyway. Record the SHA-256 at pin time and store two URLs, `releases/<zip>` and `releases/archives/<zip>`, tried in that order, so a pinned build still downloads after it's archived. The hash never changes.
- Build types today: 8.0–8.3 are `ts-vs16-x64`, 8.4–8.5 are `ts-vs17-x64`, 7.4 is `vc15`.
- `php-8.2.35-1-Win32-vs16-x64.zip` (33.9 MB) and `php-8.4.27-1-Win32-vs17-x64.zip` (35.5 MB) downloaded and matched their published SHA-256.

**XAMPP's Apache and the VC++ runtime**

- XAMPP 8.2.12's Apache is **Apache Lounge 2.4.58 built with VS17**, not VS16. Its PHP 8.2.12 is a VS16 (Visual C++ 2019) build and loads fine, so both vs16 and vs17 PHP builds suit this Apache.
- System `vcruntime140.dll` here is 14.51. Rule to apply in §5.4: vs17 builds need the VC++ 2015–2022 runtime at 14.30 or later, vs16 at 14.20 or later. Below that, show "install the latest Microsoft Visual C++ Redistributable (x64)". `httpd -t` remains the real test.

**`httpd-xampp.conf`**

Besides the lines in §3 it also has `SetEnv MIBDIRS ".../php/extras/mibs"`, `SetEnv PHPRC "\\xampp\\php"`, `SetEnv PHP_PEAR_SYSCONF_DIR "\\xampp\\php"` and `ScriptAlias /php-cgi/ ".../php/"`. All of them name the `php` folder, so swapping the folder still needs no edit. Both zips contain `php8ts.dll`, `php8apache2_4.dll`, `libpq.dll` and `libsqlite3.dll`.

**XAMPP's `php` folder compared with the official zip**

- Only in XAMPP: `CompatInfo\`, `CompatInfo.php`, `cfg\`, `data\`, `docs\`, `man\`, `pci\`, `pci.bat`, `pci.css`, `pciconf\`, `pciconf.bat`, `pear\`, `pear.bat`, `peardev.bat`, `pecl.bat`, `php.ini`, `phpunit\`, `phpunit.bat`, `scripts\`, `tests\`, `tmp\`, `webdriver-test-example.php`, `windowsXamppPhp\`, `www\`.
- Also only in the old folder when changing line: the **old PHP's own DLLs** (8.2's `icu*71.dll`; 8.4 ships `icu*77.dll`). **Carry-over rule:** copy everything only in the old folder **except top-level `.dll`, `.exe` and `.lib` files**, which belong to the old PHP build and are listed as left behind.
- `ext\`: 8.2.35 has every DLL XAMPP's 8.2.12 has. **8.4 drops `php_imap.dll`, `php_oci8_19.dll` and `php_pdo_oci.dll`** (moved to PECL). This only blocks if `php.ini` enables them. XAMPP's doesn't by default.
- XAMPP's `php.ini` uses drive-relative paths (`\xampp\php\PEAR`, `\xampp\tmp`) plus one absolute path (`extension_dir = "D:/xampp/php/ext"`). It also enables two extensions by old-style file name (`extension=php_openssl.dll`, `extension=php_ftp.dll`), which the extension check must resolve as well as bare names.
- `error_log` points at `\xampp\php\logs\`, which doesn't exist on this install. That's harmless, and nothing to fix here.

**Checking the PHP the website runs (Q3)**

- `http://localhost/` returns `302` with **`X-Powered-By: PHP/8.2.12`** (`expose_php = On` is XAMPP's default).
- Better still, the **`Server` header includes `PHP/8.2.12`** (`ServerTokens Full` is XAMPP's default). The PHP module itself adds this, so it reports the PHP Apache loaded, on every response, static pages included. Use `Server` first, `X-Powered-By` second, and the token file only as the opt-in fallback.

**phpMyAdmin**

XAMPP 8.2.12 ships phpMyAdmin **5.2.1** (2023-02-07). Its `composer.json` allows `^7.2.5 || ^8.0`, but it was released before PHP 8.3 and 8.4. Show a warning on line changes past 8.2: it may show deprecation notices, and a newer phpMyAdmin is advised. Read the version from `phpMyAdmin\package.json`.

## 1. Short answer

Add a third mode, **Update PHP only**, next to Automatic upgrade and Advanced. It replaces the `php` folder in an existing XAMPP install with a newer official PHP build from windows.php.net. Apache, MariaDB, phpMyAdmin and the sites stay where they are. Downtime is a restart of the Apache service.

Why it's worth doing:

- **The full upgrade can't patch PHP.** The newest XAMPP this app can install is 8.2.12, and its PHP is 8.2.12. The October 2026 advisory (CVE-2026-109618 / CVE-2026-109619, as listed by AWS) names 8.2.35 as the first fixed 8.2 release. Replacing the whole of XAMPP can't fix that; replacing PHP on its own can.
- **It's much smaller than a full upgrade.** There's no data move, the database isn't touched, and rollback is a folder rename.
- **Most of the pieces already exist:** release pinning with SHA256, safe zip extraction, `php.ini` comparison, the test web server on 8080, health checks before and after, service control, locks, journals and job progress.

The design borrows from `lightsail-php-upgrade.sh` (in `../lightsail-scripts-and-instructions/`):

- a read-only check first;
- separate **patch** and **release-line** updates;
- a table of minimum safe versions;
- a check that every extension in use exists for the new PHP;
- installing next to the old PHP and then switching;
- checking the config before a restart and restoring automatically on failure;
- a rollback checkpoint;
- an explicit warning that the command-line `php -v` doesn't prove which PHP the website runs. This app can go further and check the PHP the website is actually serving.

## 2. Scope

**In:**

- XAMPP for Windows installed with the standard installer, with Apache registered as a Windows service. This is the same requirement as the full upgrade (`services::resolve_production_services`); portable XAMPP stays unsupported.
- PHP 8.x to a newer 8.x, either a **patch** update (8.2.12 → 8.2.35) or a **line change** (8.2 → 8.3/8.4/8.5).
- Official windows.php.net builds only: **x64, thread safe (TS)**. Apache loads PHP as a module (`php8apache2_4.dll`), which only the TS zips contain.

**Out (refused with a clear message):**

- PHP 7.x installs. The DLL and module names change between 7 and 8 (`php7ts.dll`, `php7_module`), so `httpd-xampp.conf` would need rewriting. These installs use the full upgrade instead.
- Non-thread-safe or x86 builds, and builds from anywhere other than windows.php.net.
- Apache running PHP any way other than XAMPP's standard `LoadModule php_module ".../php/php8apache2_4.dll"`, such as CGI, FastCGI or several PHP installs. This follows the Lightsail script's rule: an unrecognised setup stops for manual review.
- Upgrading Apache, MariaDB or phpMyAdmin.

## 3. How XAMPP wires up PHP (what we change and what we don't)

`apache\conf\extra\httpd-xampp.conf` in a stock XAMPP 8.x install:

```apache
LoadFile "C:/xampp/php/php8ts.dll"
LoadFile "C:/xampp/php/libpq.dll"
LoadFile "C:/xampp/php/libsqlite3.dll"
LoadModule php_module "C:/xampp/php/php8apache2_4.dll"
<FilesMatch "\.php$">
    SetHandler application/x-httpd-php
</FilesMatch>
PHPINIDir "C:/xampp/php"
```

All of these paths point at the `php` folder by name, and the file names are the same in every PHP 8 build. ~~So swapping the folder is enough: no Apache config edit is needed for 8.x → 8.y.~~ **Not quite: P3 found PHP 8.2.35 needs `LoadFile` lines for DLLs Apache ships older copies of (§0.1).** P0 confirms this against 8.0–8.2 XAMPP installs and the 8.3–8.5 zips, including that `libpq.dll` and `libsqlite3.dll` are still shipped. If a `LoadFile` target is missing from the new zip, the check stops.

What's in XAMPP's `php` folder besides the official PHP files, and has to come across:

| Item | Handling |
|---|---|
| `php.ini` | Merged (§5.3). Never replaced with the zip's sample ini. |
| `PEAR\` / `pear\`, `pear.bat`, `pear.ini` | Copied across (XAMPP extras). |
| `extras\`, `browscap\`, `cfg\`, `logs\`, `tmp\` | Copied across if present. |
| Extension DLLs in `ext\` that aren't in the new zip (xdebug, sqlsrv, imagick, …) | **Same release line** (8.2.x to 8.2.y): an enabled one is copied into the new `ext` and listed in the report (2.0.12); the startup and test-server checks load it like any other. A file the new build ships is never replaced. **Line change:** **Blocker** if enabled in `php.ini`, listed and named, because a DLL built for another line won't load. The message gives the steps that work: turn it off, update, then put a build for the new line in `php\ext` and turn it on again. Before 2.0.12 even a same-line update was blocked, with advice to "get builds" that had nowhere to go. |
| Anything else only in the old folder | Listed in the review; must be acknowledged. |

The list is worked out by comparing the old folder with the new zip's file list, so it doesn't rely on a hard-coded idea of what XAMPP ships.

## 4. User flow

### 4.1 GUI: third button on the mode chooser

**Update PHP only.** Pages:

1. **Check** (read-only, the Lightsail script's "option 0"): XAMPP folder, current PHP version and build (TS/NTS, x64, VS version), the PHP the website is actually running (§5.5), enabled extensions, `php.ini` location, the Apache service name, and how far behind the security minimums it is (§5.1). Nothing changes on disk. This page is also useful on its own.
2. **Choose version:** pinned releases (§5.2). Defaults to the newest patch on the **current line**. Another line can be picked, with a warning that themes, plugins and custom code may break. Line changes need an extra confirmation, like the Lightsail script's option 5.
3. **Prepare** (production untouched, cancel any time): download and verify, extract to the work folder, carry over the extras, merge `php.ini`, compatibility checks (§5.4), and a test on 8080 (§5.6). Ends on a review page listing blockers, warnings, `php.ini` settings that were changed or dropped, and copied extras.
4. **Ready to switch:** a summary, expected downtime (one Apache restart), where the old PHP goes, administrator check with Restart as administrator, a reviewed checkbox, and the XAMPP folder typed exactly. This reuses autopilot page 9's authorization pattern.
5. **Switching:** health baseline, stop Apache, swap the folders, start Apache, confirm the website's PHP version, health recheck. Any failure triggers an automatic rollback (on by default, as in autopilot Q2).
6. **Finished:** the website's PHP version before and after, the health result, and **Put my old PHP back**. **Finalize** keeps or deletes the old folder, with the same delete rules as autopilot page 11.

### 4.2 CLI

```text
xampp-toolbox php check                       # page 1, read-only
xampp-toolbox php release list | pin <ver> [--approve]
xampp-toolbox php prepare <ver>               # page 3
xampp-toolbox php switch <ver> --approve --confirm-root <xampp> # page 5 (needs XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES, like the wizard)
xampp-toolbox php rollback --approve --confirm-root <xampp>
```

## 5. Design

### 5.1 Security minimums

A pinned data file `php-security-minimums.json`, built in like the 8.2.12 XAMPP seed, with a local override in the work folder. Each entry has the release line, minimum fixed version, advisory reference, source URL and date recorded. The October 2026 values are 8.2.35, 8.3.36, 8.4.27 and 8.5.12; lines up to 8.1 are end of life.

The check page says "behind by N patch releases", "below the advisory minimum" or "end of life". The data goes out of date, so the page shows when it was recorded and doesn't claim a version is safe beyond that.

### 5.2 Releases and trust

- A separate `known-php-releases.json` with the same shape as `XamppRelease`: version, zip name, URL, `expected_sha256`, size.
- `php release pin <ver>` reads windows.php.net's published SHA256 (`releases.json`, or `sha256sum.txt` for archived versions; P0 confirms which) **and** computes the hash of the download itself. Both must match. This is stronger than the XAMPP case, where apachefriends only publishes MD5/SHA1.
- Only the `-Win32-vsNN-x64.zip` (TS) builds are accepted. NTS and x86 are refused.
- Extraction reuses `stage.rs`'s zip safety limits and checks the hash on every use, not only when pinning.

### 5.3 `php.ini`

- **Base: the old `php.ini`**, which keeps the user's settings and XAMPP's paths (`extension_dir`, `include_path`, `error_log`, `upload_tmp_dir`, `session.save_path`, `browscap`). Those paths stay valid because the folder is still called `php`.
- Startup test: run the **new** `php.exe -c <merged ini> -m` and fail on any startup message ("Unable to load dynamic library", unknown or removed directive, deprecation). This catches dead extensions and removed settings without keeping a hand-made list of directives per version.
- For information only, `config_diff.rs` compares the merged ini with the new zip's `php.ini-production`. It lists settings PHP's own defaults changed, so the user sees what they're not getting.

### 5.4 Compatibility checks before the test server

All of these are blockers unless marked as a warning:

1. **Extensions:** every `extension=` / `zend_extension=` in the ini has a DLL in the new `ext\`, and `php -m` with the new PHP lists every module the old PHP's `php -m` lists.
2. **Visual C++ runtime:** the new build's VS version (vs16 for 8.2/8.3, vs17 for 8.4+) can be loaded by this Apache. The installed `vcruntime140.dll` must be at least as new as the build needs. P0 confirms the exact rule. A mismatch shows up as Apache failing to load the module, which check 3 below also catches. This check exists to give the user a clear message.
3. **Apache loads it:** run `httpd.exe -t` from production's `apache\bin` with a temporary config that's a copy of production's but points `LoadFile` / `LoadModule` / `PHPINIDir` at the prepared folder. `httpd -t` loads the modules, so a DLL Apache can't load fails here, before anything is switched.
4. **phpMyAdmin (warning):** the version in `phpMyAdmin\` against the PHP versions it supports. Recorded per phpMyAdmin release in a small data table.
5. **Line change only (warning):** lists the WordPress sites found, reminding the user to check plugin and theme compatibility. No automated compatibility claims.

### 5.5 Checking the PHP the website runs

The command-line `php -v` doesn't prove what Apache serves (the Lightsail script's main warning). The app checks directly. Order of preference, for the user to confirm (Q3):

1. **The `Server` header's `PHP/x.y.z`** (added by the PHP module itself, so it reports what Apache loaded), then **`X-Powered-By: PHP/x.y.z`**, on responses from the health probe URLs. XAMPP's defaults (`ServerTokens Full`, `expose_php = On`) send both (§0). This writes nothing.
2. **A temporary token file**, `xampp-toolbox-phpcheck-<random>.php` printing `PHP_VERSION`, in the DocumentRoot. It's deleted straight after, even on failure. This writes to production `htdocs` for a few seconds, so it's only used if 1 isn't possible and the user agrees.

### 5.6 Test on 8080 before switching

**As built (P3):** production's own `httpd.exe`, read-only, with a minimal generated config in the work folder rather than a copy of production's (§0.1 explains why). Its DocumentRoot is `php-test\htdocs` with a test page that returns `PHP_VERSION`, `PHP_SAPI` and the loaded extensions.

Trying the real sites on the new PHP before the switch needs the test database pipeline, so it's Q4.

### 5.7 The switch

Under the production and work-folder locks, with the elevated in-app authorization:

1. Health baseline (`health::capture`).
2. Stop the **Apache service only** (`sc stop`, `wait_for_service_state`). MariaDB keeps running. This needs an Apache-only variant of `resolve_production_services`, which currently requires both services.
3. Write the journal (`php-update-journal.json`: old and new versions, folder names, step reached) **before** any rename, as promote writes its marker first.
4. Rename `php` → the rollback folder name (Q1), then the prepared folder → `php`. Both stay on the XAMPP drive, so each rename is all-or-nothing. Prepared folders are extracted onto the XAMPP drive for this reason; if the work folder is on another drive, the prepared copy goes to a temporary folder next to `php`.
4a. If prepare preloaded any DLLs (§0.1), back up `apache\conf\extra\httpd-xampp.conf` to the work folder and insert `LoadFile "<xampp>/php/<dll>"` lines before its `LoadFile ".../php/php8ts.dll"`, then run `httpd -t` on production's config. Rollback restores the backed-up file.
5. Start Apache, then confirm it's running.
6. Confirm the website's PHP version (§5.5) equals the target.
7. Health recheck. Any regression counts as a failure (as in autopilot §3.6).

**Failure at 5–7:** stop Apache, rename the new `php` → `php-failed-<timestamp>`, rename the rollback folder back to `php`, start Apache, recheck. **Failure before step 4:** start Apache again; nothing else changed.

**Crash:** on launch, the journal plus what's actually on disk decide whether the swap happened (as autopilot's `recover_with` does). The app offers Recover, which either rolls back or only restarts Apache.

### 5.8 Interaction with the full upgrade

After a PHP-only update, the install's PHP is newer than the XAMPP release it came from. A later full upgrade to a XAMPP whose bundled PHP is **older** would downgrade it silently. The audit and the automatic-upgrade pre-flight must check this and warn: "this XAMPP brings PHP 8.2.12; you're running 8.2.35". Options there are to cancel, or to run the PHP-only update again afterwards.

The kept rollback folder (`php-previous…`) is inside the XAMPP folder. Backups copy it, and the full upgrade's promote must not carry it into the new install. One line in the backup and promote exclusions handles this.

## 6. Where the code goes

```text
src/php_update/
  mod.rs        public API, PhpUpdateRun (persisted, resumable, like autopilot::run)
  inventory.rs  the check report (§4.1 page 1, §5.1)
  release.rs    known-php-releases.json, pin, download, verify
  prepare.rs    extract, carry over extras, ini merge, checks (§5.3, §5.4), test on 8080 (§5.6)
  switch.rs     journal, swap, rollback, recover (§5.7)
src-tauri/src/php_update_commands.rs   IPC
ui/src/php-update.ts                   pages (§4.1)
```

Reused unchanged: `hash`, `safety_io` (locks, `atomic_write`, `separate`, `normalized`), `jobs` (progress, cancel), `health`, `services::wait_for_service_state`, `elevation`, `work_root_guard`, `owned_process`, `config_diff`, `path_rewrite`.

Changed:

- `apache_smoke` factored so a caller can pass its own conf and DocumentRoot.
- An Apache-only service resolver in `services`.
- A PHP-downgrade warning in `audit` and the autopilot pre-flight.
- Backup and promote exclusions for the rollback folder.
- A third button in the mode chooser.

## 7. Safety model

| Phase | Production changes | Can cancel |
|---|---|---|
| Check | None | Yes |
| Prepare (download, extract, checks, test on 8080) | None. Everything is in the work folder (or a temporary folder next to `php`, never inside it). | Yes |
| Switch, steps 1–3 | Apache stopped | Yes; Apache is started again |
| Switch, step 4 onwards | `php` folder swapped | No. Cancel is disabled, as autopilot does past its rename. Failure means rollback. |

Every production write needs the typed-path authorization and administrator rights, like the cutover. Nothing is ever deleted except on **Finalize**, which asks again.

## 8. Milestones

| | What | Proof |
|---|---|---|
| **P0** | Research, no code: windows.php.net `releases.json` / `sha256sum.txt` format and archive URLs; the VC runtime rule for loading vs17 PHP into XAMPP's Apache; contents of XAMPP 8.0/8.1/8.2 `php` folders and `httpd-xampp.conf`; whether XAMPP sets `expose_php = On`; phpMyAdmin PHP support table. Record the findings in this file. | Notes in this file |
| **P1** | `php check`: inventory, security minimums, website PHP from `X-Powered-By`. CLI plus GUI page 1. Read-only. | Unit tests on parsing; run against a real XAMPP |
| **P2** | PHP release pinning, download, verify, extract. | Unit tests; hash-mismatch test |
| **P3** | Prepare: carry-over, ini merge, startup test, extension and VC checks, `httpd -t`, test on 8080. | Unit tests; real prepare against XAMPP 8.2.12 → 8.2.latest and → 8.4 |
| **P4** | Switch, rollback, journal, recover, health. CLI first, with a dry run. Downgrade warning in the audit. | Orchestrator tests with a fake executor, as autopilot has |
| **P5** | GUI pages 2–6. | Playwright click-through, cancel, failure-then-rollback |
| **P6** | Real rehearsal on a Windows VM: patch update, line change, forced failure after the swap (corrupt one DLL in the prepared folder), crash during the swap, rollback. | Results recorded in this file |

**Testing rule (unchanged):** run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `npm run build` locally (or `scripts/check.ps1`) before each commit. GitHub CI runs on pushes to main/master, pull requests, and manual dispatch.

## 9. Decisions (taken 2026-10-30)

| | Question | Decision |
|---|---|---|
| **Q1** | Where does the old PHP go? | **`<install>\php-previous-<version>[-N]`**, an unused same-drive sibling selected for this update and recorded in its journal. Multiple older copies may coexist. An active/unreadable recovery journal still blocks a new switch. **Finalize** archives the journal and keeps its copy unless deletion is explicitly selected; it never removes unrelated retained copies. Finalization ends managed rollback for that update. Backups and the full upgrade's promote exclude retained component folders (§5.8). |
| **Q2** | Patch updates first, line changes later? | **Both together.** PHP 8.2 reaches end of life on 31 Dec 2026, so patch-only would leave 8.2 users needing a line change soon after. The code is the same; line changes add warnings and a second confirmation. 8.2/8.3 are vs16 builds and 8.4+ are vs17, so the VC runtime check (§5.4) matters only when moving to 8.4 or later. |
| **Q3** | How is the website's PHP version checked? | **`X-Powered-By` first.** XAMPP's `http://localhost/` is an `index.php` redirect, so it returns the header without writing anything. **Every PHP page checked must report the same version**, which also catches a "two PHPs" setup. The **token file** is only an opt-in fallback, and the user is told exactly what's written and when it's deleted. |
| **Q4** | Try the real sites before switching? | **Not yet.** Running the real sites on the test server against the production database would let WordPress write to it (cron, options, transients). A proper site test needs the copied test database from the automatic upgrade, so it comes in a later milestone. Instead, **every WordPress site found goes into the after-switch health check** (home page and `wp-login.php`), so a site that breaks on the new PHP triggers the rollback in Q5. Line changes say plainly that only page loads are checked. |
| **Q5** | Automatic rollback when health checks get worse? | **Yes, on by default**, with the option to turn it off. The finished page still offers "Put my old PHP back". Regressions are measured against the baseline taken just before the switch, so a page that was already broken doesn't trigger a rollback. |
| **Q6** | Show the PHP check in the existing modes? | **Yes, as a warning, never a blocker**, in the audit and the automatic upgrade's pre-flight, next to the downgrade warning from §5.8. **The mode chooser** also shows one line under the buttons when the installed PHP is below the minimum, linking to Update PHP only. |

## 10. Risks

- **Extensions not in the official zip** (xdebug, sqlsrv, imagick, ionCube) are the most likely blocker on a line change. Within a line the current DLLs are carried (2.0.12). Across lines the check names them, but the user has to find matching builds.
- **VC++ runtime:** vs17 PHP builds (8.4+) need runtime 14.30 or later. XAMPP 8.2.12's Apache is itself a VS17 build, so most machines already have it (§0). `httpd -t` catches a missing runtime before the switch, but the fix (installing the redistributable) is outside the app.
- **Application compatibility on line changes** can't be checked automatically. A health check passing means pages load without a PHP fatal or parse error (in PHP's or Xdebug's format; see [HEALTH_CHECKS.md](HEALTH_CHECKS.md)), not that every plugin works.
- **Downgrade by a later full upgrade** (§5.8) if the warning is ignored.
- **Antivirus** may lock or quarantine new DLLs, or block the rename. The switch fails before or at the rename, and rollback handles anything after it.
- **Nothing here has run against a real install yet.** P6 is the only real proof, as M6 is for the automatic upgrade.
