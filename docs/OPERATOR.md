# Operator notes (xampp-toolbox)

Short reference for running upgrades safely. For the full automatic flow see [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) and [GUI.md](GUI.md).

## Kept PHP versions (3.4)

The active version remains `<xampp>/php`; kept PHP 8 x64 thread-safe builds
live under `<xampp>/php-versions/<version>`. Switching exchanges these folders
using the existing PHP recovery journal, Apache restart, site checks and
automatic rollback. Each version retains its own `php.ini` and extensions.
Kept switches need the same administrator and production-write authorization
as normal PHP switches. Nothing downloads when switching a kept version.

With the usual global `--xampp-root` and `--work-root` options:

```text
php versions list
php versions install <version> --approve --confirm-root <xampp>
php versions switch <version> --approve --confirm-root <xampp>
php finalize
php versions remove <version> --approve --confirm-root <xampp>
php finalize --keep-installed --approve --confirm-root <xampp>
```

Install pins the official build, runs full preparation and the test web server,
then verifies the copy before installing it. `--download-matching-xdebug`
explicitly permits a matching Xdebug download. Remove refuses open component
or full-upgrade journals and cannot select the active `php` directory.
`--keep-installed` applies to the previous PHP after a normal successful
update; it cannot be combined with `--delete-old`. Finalizing a kept switch
preserves both versions. Use `php rollback` for an interrupted switch.

Three Settings values have CLI environment equivalents, all off by default:

| Environment variable | Effect when enabled |
| --- | --- |
| `XAMPP_TOOLBOX_CARRY_KEPT_PHP_VERSIONS` | Validate each kept build against the new Apache and carry its files through full-upgrade assembly. A changed value or changed carried files requires rebuilding the preview. |
| `XAMPP_TOOLBOX_BACKUP_KEPT_PHP_VERSIONS` | Include kept versions in the file backup and its SHA-256 inventory. The restore guide records the choice, versions and size. |
| `XAMPP_TOOLBOX_ALLOW_END_OF_LIFE_PHP_INSTALLS` | Permit installing the final PHP 8 builds still listed by the official release and checksum lists. CLI installation also requires `--confirm-end-of-life`; GUI installation asks separately. |

Without carry, review says kept versions stay with the old install, and the
new XAMPP's PHP becomes active. Without backup inclusion, the restore guide
records their exclusion. Normal PHP updates continue to refuse end-of-life
targets. A kept version that has since reached end of life remains switchable
with a warning in the GUI.

## PHP settings, extensions and Xdebug (3.3)

The PHP settings page batches common limits, error reporting, timezone,
OPcache, extension toggles and Xdebug into one Apply. It preserves unrelated
INI bytes, encoding and line endings, and uses the last active setting even
across duplicate sections. Unsupported syntax and changes made by an external
editor are refused. Settings apply only to the active `php` folder; kept PHP
versions are separate 3.4 work.

Apply needs administrator rights, a running Apache Windows service and the
typed install folder. It saves a verified snapshot under
`<work>/production-snapshots/`, writes `php-settings-journal.json`, checks the
changed INI with `php -c` and `httpd -t`, then restarts Apache and compares site
health. Xdebug is checked using its verified cached DLL before Apache stops;
the final DLL is replaced only after stopping Apache, because Windows locks
loaded DLLs. Removal saves it under `<work>/xdebug/removed/`.

A failure before restart restores the old bytes without restarting Apache.
A later failure restores them, restarts Apache and checks health again. If
restoration or restart fails, the journal stays open and blocks other updates,
including updates started from another registered work folder. Recover uses
the journal's install and work folders; keep both it and its snapshot.

CLI commands (use the usual `--xampp-root` and `--work-root` global options):

```text
php settings show
php settings set memory_limit=512M display_errors=Off --approve --confirm-root <xampp>
php extensions list
php extensions enable gd --approve --confirm-root <xampp>
php extensions disable gd --approve --confirm-root <xampp>
php xdebug status
php xdebug install --approve --confirm-root <xampp>
php xdebug remove --approve --confirm-root <xampp>
php settings recover --approve --confirm-root <xampp>
php prepare <version> --download-matching-xdebug
```

Live CLI changes also require `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`.
Xdebug matches PHP line, TS/NTS, compiler and x64 exactly. Downloads are capped
at 8 MiB, pinned after SHA-256 verification and rehashed when used (accepted
trust model: AR-7). Never use it on a shared server without assessing debugger
access. The HTTP baseline only detects regressions on URLs it exercises.

Release qualification on a disposable VM, including a restore drill, is still open; see the checklist in [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md).

## Servers

Open **Servers** to inspect the selected XAMPP folder and control supported servers. The display refreshes while visible and after actions. It identifies service, scheduled-task and process status where available, shows configured ports and their holders, and explains unavailable actions. Start all and Stop all use the safe module order and report each result even if one fails. Actions are jobs with cancellation until the change begins.

Windows service and scheduled-task actions require administrator rights. The app offers a restart as administrator. Apache runs through its service and its configuration is checked before starting. A non-service Apache started from the XAMPP Control Panel must be stopped there. MariaDB uses its service when registered; a Control Panel instance can be stopped cleanly with `mysqladmin`, using the temporary root password field if needed. Tomcat uses its service or a detached start with clean shutdown; a manually started Tomcat whose identity cannot be proven must be stopped in its own controls; Mailpit uses its registered task or a detached process. Mercury and FileZilla are shown but cannot be started here; use Components for their disable/restore controls and the FileZilla guide. The tool does not force-stop unidentified processes.

Each row has Start, Stop, Restart, Logs and one **Manage <name>** button (**Manage PHP** on the Apache row opens the PHP page, which has PHP settings and PHP versions). Ports read like `80, 443 · httpd.exe (PID 15216)`. The CLI offers `servers [--json]` and `servers start|stop|restart <module>`. Use `XAMPP_TOOLBOX_DB_PASSWORD` when a clean MariaDB shutdown needs a password; no password is passed on the command line. Servers started independently continue running after the app closes.

**Logs** opens from Servers, each server row and its
failure excerpt. Filter by source, level/Problems, time and text; inspect counts,
the UTC timeline and source coverage. Follow pauses when hidden and holds new
rows until **Show latest**, preserving the view you are reading. Paging pauses
follow; **Copy page** and **Copy selected** copy displayed redacted entries.
**Copy filtered** pauses follow and copies all matching retained entries across
pages with filters and coverage. An expired displayed revision needs an updated
view and a fresh copy request. Results above 16 MiB leave the clipboard unchanged;
narrow the filters and retry. Copied logs may contain private operational details.
While visible, Follow checks for new files about every five seconds without
replacing the current dataset. Coverage identifies retired generations and
capacity limits; later writes to retired files are not observed. Use **Refresh
sources** for a fresh capture. For an external candidate, expand **Sources, files
and coverage**, choose **Review external file** and confirm **Read file** after
reviewing its source and path label. This approves only that exact file for the
current session; replacements and siblings need their own approval. Closing,
refreshing, expiry or a folder/job change clears grants. **Export text** and
**Export JSON** save all matching retained entries with filters and coverage using
the native Save dialog and private file writing. Confirm Replace for existing
files; source logs and their hard links cannot be destinations. Each export is
limited to 16 MiB, including JSON escaping. Follow pauses, and stale results or
failed exports require another explicit request. Check the chosen destination
after an error before retrying. MariaDB source notes identify supported registered
service option-file selection or an explicit configured-only fallback. Ambiguous
registrations/additional arguments remain unresolved; external option files are
not read. Matching custom service groups are unresolved rather than silently
ignored. Running-process settings are outside the configured-destination claim.
Apache source notes also show supported service
ConfigArgs/ImagePath config/root/definition selection; Tomcat notes show supported
procrun Bootstrap/JVM JULI config/base selection. Unsupported options, registry
errors, conflicting views and ambiguous services remain unresolved. No service
or registry changes are made. Active-process/start-time overrides and inherited
environment remain unverified; configured-only fallback is explicit.
Pre-build service/runtime and trust checks are complete; see the
[qualification report](LOG_VIEWER_3_2_QUALIFICATION.md). Installed VM
checks remain pending.
See [GUI usage](GUI.md#logs),
[progress and limits](LOG_VIEWER_3_2_PLAN.md) and [CLI usage](DIAGNOSTICS.md#cli).

## Supported installs

**Standard Windows XAMPP only** — Apache and MariaDB must be registered as Windows services whose binaries live under your production folder (service names may differ from `Apache2.4` / `mysql`). The XAMPP installer doesn't register these services by itself. XAMPP Toolbox can add them: on Home, **Install as services** (or `xampp-toolbox services install --approve --confirm-root <install>`), as administrator. It refuses while Apache or MariaDB runs from the folder (stop them in the Control Panel first), while an update is open, if another program already owns the name `Apache2.4` or `mysql`, or if `httpd -t` fails. It creates `Apache2.4` and `mysql` with automatic start, starts both (a failed start attempts to remove what that run created and shows the server's log tail; any service Windows cannot delete stays recorded and is named in the error) and records them in `service-setup.json` in the work folder; Settings, Danger zone, **Remove the services XAMPP Toolbox created** (or `services remove`) removes only those. Alternatively open the XAMPP Control Panel as administrator (right-click › Run as administrator), stop Apache and MySQL, tick the box in the **Service** column next to each, and start them again. The PHP-only update needs only the Apache service. An unpacked (`.zip` or `.7z`) XAMPP on a fixed NTFS drive is supported only by registering it with **Install as services**; XAMPP run from a USB stick (true portable use) is not supported.

**Rollback folder.** It must be a full path (for example `C:\xampp-original`); a relative one is refused before any change. Left empty, the app suggests a folder next to the XAMPP folder. Automatic upgrade's Folders page has a **Browse** button for it.

**Patch notices.** Settings, App, **Check online for new PHP and MariaDB patch releases** is off by default. When on, the app asks windows.php.net and mariadb.org once each time it starts, and the Current stack card on Home names a newer patch on your installed line. It is text only; nothing is downloaded or installed.

**Ports.** The full upgrade needs XAMPP's standard ports (Apache 80 and 443, MariaDB 3306), because the new version's configs use them; its pre-flight refuses other ports before anything is prepared. The PHP, MariaDB and phpMyAdmin updates keep your ports. If your Apache uses 8080, the PHP update's test web server uses the next free port; if your MariaDB uses 3307, the MariaDB update's rehearsal does the same.

**Sleep, restart and sign-out.** While an operation runs, the app keeps Windows awake and asks it not to shut down, restart or sign out (Windows shows "XAMPP Toolbox is still working" on its shutdown screen). A forced restart still ends the app. If that happens, reopen it: the recover screen picks up where the operation stopped. Plug a laptop in, and don't schedule a Windows Update restart during a full upgrade. The CLI keeps Windows awake too, but doesn't ask Windows to hold a shutdown (accepted for now; see [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) AR-4), so a restart or sign-out ends a running CLI command; recover from the journal.

**Close what's open inside the folder.** A full upgrade renames the whole XAMPP folder, and the PHP and MariaDB updates rename `php` or `mysql`. Windows refuses while any program has something open inside it: a terminal (Command Prompt, PowerShell, Git Bash) whose current folder is there, a code editor with a project in `htdocs`, a File Explorer window, or a sync app such as OneDrive or Dropbox. Close or pause them before you start. If the swap is refused anyway, production isn't changed. The automatic upgrade and the PHP and MariaDB switches start the services again; the wizard's Promote says in its message how to start them.

**The site check reads PHP errors.** After a PHP, phpMyAdmin or full upgrade, the app loads the pages that loaded before. A page that now shows a PHP fatal or parse error counts as broken even though XAMPP answers it with HTTP 200, in PHP's own format or Xdebug's, and triggers the automatic rollback. Only the first 256 KiB of each page is read. See [HEALTH_CHECKS.md](HEALTH_CHECKS.md).

**Extensions PHP's official build doesn't include** (Xdebug, sqlsrv, imagick, APCu, Redis). A PHP update within one release line (8.2.x to 8.2.y) copies an enabled one's DLL from your current `php\ext` into the new PHP, and its tests load it like the others (2.0.12). A line change (8.2 to 8.3) can't use the old DLL: turn the extension off in `php.ini`, update, then put a build made for the new line in `php\ext` and turn it on again.

**Don't install a new XAMPP Toolbox while it's running an operation.** The Inno Setup installer refuses while one runs; the MSI can't check, so wait for the operation to finish first.

## One work-root, one orchestrator

Only one process should mutate a work-root at a time. While an **automatic upgrade** holds `autopilot-run.lock`, or a **cutover wizard** step holds `cutover-wizard-session.lock`, other backup/stage/wizard commands on that work-root are refused with a clear error. Stale locks (dead PID) are removed automatically.

### Why “another operation is running” can come from several places

The desktop app and CLI stack several independent guards; the message is the same symptom but the fix differs:

| Layer | What it does |
|-------|----------------|
| **UI operation lock** | One long-running action at a time across modes (Advanced, Automatic, component updates, Local HTTPS, Local domains). |
| **Backend `current_job`** | The Tauri worker running backup/stage/wizard/etc.; **Cancel** sets a flag read at safe points (work past a point of no return ignores cancel). In the CLI, **Ctrl+C** sets the same flag instead of ending the process, and child programs (robocopy, `mariadb-upgrade`) don't receive it. A second **Ctrl+C** ends the process at once, except while a step past a point of no return runs (a switch's swap, a rollback), which finishes first. Closing the console window still ends everything at once; recover from the journal. |
| **Work-root lock files** | `autopilot-run.lock` and `cutover-wizard-session.lock` under the work folder — block a second **process** (or a conflicting mode) from mutating that work-root. |
| **Global mutex** | `Global\XamppMigrate-{hash}` — one per normalized folder: mutating library calls lock the work folder and, when they touch it, the XAMPP folder too, machine-wide (CLI + GUI share these). |

Use **Advanced → work-root lock panel** (or wait for the other window) when lock files name a live PID. Use **Cancel** when the same window still shows progress. Do not delete lock files while another xampp-toolbox window may be running.

On launch, the app **asks** before reopening an unfinished automatic upgrade or component update; choose **Stay on menu** to pick a different mode.

## One install, one work folder

Recovery state (component update journals, an unfinished full upgrade, local domains and Local HTTPS) is kept in the work folder that made the change. So that a second work folder for the same XAMPP can't miss it, every work folder that changes an install is recorded under `%ProgramData%\XAMPP Toolbox\installs\`. A switch, repair, full upgrade or local-domain/HTTPS change then refuses while another recorded work folder still has an unfinished update for that install, and adding a local domain or HTTPS also refuses while another work folder has local domains or HTTPS set up for it (this one would rewrite Apache's config and the hosts file without them). Point the app back at that work folder to finish, roll back or remove them there. Removing a local domain or HTTPS, and Rollback production, are never blocked by another work folder's local domains.

## Authorizing production changes

| Path | What you need |
|------|----------------|
| **CLI** | `allow_production_cutover` / read flags in settings **and** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` / `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1` |
| **Advanced GUI** | Restart as administrator, type the production path to authorize (in memory only; covers wizard steps, component updates, and local domains for that install). The **Allow production cutover** / **Allow reading production** checkboxes are **not saved** (they last until the app closes) — after restart you must enable them again (and set env vars for the checkbox path) so live writes cannot stay enabled by accident. |
| **Automatic upgrade (page 9)** | Administrator + typed path per live cutover attempt (not stored in app state) |

## Other components and test mail

Open **Components**, then choose **Update Tomcat**, **Set up / open Mailpit**, **Migrate FileZilla**, or **Disable / restore Mercury**. Each opens its own screen, like PHP, without component tabs. **Disable or restore this server** changes startup settings; use **Stop** on Servers for a temporary stop. Tomcat updates require administrator rights, keep a previous copy for rollback, and repoint an existing service in place. Test your own web apps explicitly: they can connect to real databases. FileZilla's guide saves its settings and explains the manual move to 1.x. Mercury can be turned off and restored; Mailpit provides local test mail in its place.

For a full upgrade, **Carry Mailpit's messages** is off at the start of each session. Stop Mailpit before applying it. The program and scripts carry automatically, while logs stay with the old install. If Start with Windows is configured, the upgrade reapplies Local Service access; a failure is reported as a warning. Backup's separate message option is also off by default and requires Mailpit stopped.

## First live automatic cutover (M6)

Rehearsal mode on page 9 must complete with **no production changes** before the first live run. For live cutover:

1. Complete backup, verify, stage, isolated test stack, and pre-flight gates with **no blockers**.
2. Run **Rehearsal** on page 9 and confirm every production step reports dry-run (nothing changed on disk).
3. Ensure rollback folder is free, on the same drive as production, and you have a recent SQL + file backup.
4. Run live cutover only in a maintenance window; keep **Put my old XAMPP back** / recover paths in mind until you **Finalize**. Finalizing (with or without deleting the old install) accepts the upgrade: Rollback production refuses from then on.

See [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) for the full flow.

## Database cutover vs SQL backups

- **SQL backups** under `work-root/backups/` are for verify, rehearsal, and test import.
- **Live cutover** copies the cold `mysql/data` tree to `mysql-data-recovery` and restores it at promote. MariaDB must be fully stopped; the tool checks services, port 3306, and running `mysqld.exe` (scoped to production, the work-folder test instance, or unknown paths fail closed).

## Health checks and rollback

Before cutover, a **baseline** probes `http://localhost[:port]/` and top-level `htdocs` folders (default vhost only; not every named vhost). After upgrade, the same URLs are compared. Regressions can trigger **automatic rollback** when enabled on page 9. You can disable rollback on site-check failures only while keeping rollback on swap/service failures.

See [HEALTH_CHECKS.md](HEALTH_CHECKS.md) for detail.

### Copies kept by earlier component updates

Finalizing a PHP, MariaDB or phpMyAdmin update without deleting the old folder leaves it in your XAMPP folder as `php-previous-*`, `mysql-previous-*` or `phpMyAdmin-previous-*`. A rolled-back switch can leave a `*-failed-*` folder the same way. Backups leave these folders out. A full upgrade refuses to start (pre-flight, the checks before production is stopped, and Promote) while any of them is there, because it would move them into the rollback folder, and deleting the old install would then delete the only copy. Move them out of the XAMPP folder, or delete them with that component's Finalize, then start the upgrade. For the same reason, **Also delete my old install** refuses while the old install still holds one (an upgrade made with an earlier version may have moved one there), and its confirmation lists what you chose to **Leave** in the carry review. Those items go with the old install, though your backup still has them.

### Getting data back after a rollback

Rolling back a full upgrade restores the old install as it was at the cutover, including `mysql\data` and `htdocs`. Whatever the sites wrote on the new version (posts, comments, orders, uploads) isn't brought back, and nothing merges it automatically. It isn't deleted either: the new install is moved to a folder next to your XAMPP named `xampp-displaced-promoted-<random>`. The rollback result shows the exact path, and nothing removes that folder; delete it yourself once you've recovered what you need.

- **Uploaded files:** copy them from `<displaced>\htdocs\…` into the same place under your XAMPP folder.
- **Database rows:** use the recovery copy. It copies the displaced `mysql` folder into the work folder and starts it on `127.0.0.1` from there, so you can export from it. In the app, it's **Get data back after a rollback**. That screen is offered on the home screen once a rollback is recorded, after an automatic rollback, and next to Rollback production in the cutover wizard. From the command line:

  ```powershell
  $env:XAMPP_TOOLBOX_DB_PASSWORD = '<the new install''s root password>'   # skip if root had none
  xampp-toolbox recovery-copy start                  # the folder the last rollback recorded; or --from <displaced>
  xampp-toolbox recovery-copy export --database shop  # repeat --database, or leave it out for every database
  xampp-toolbox recovery-copy remove                  # stops it and deletes the copy; exports are kept
  ```

  `start` prints the databases it found. Exports go to `recovery-copy-exports\<time>-<random>\` in the work folder, one SQL file per database. Each attempt gets a separate folder with the same owner/Administrators/SYSTEM access restriction as normal backups (on filesystems supporting permissions). Then import or re-enter the rows you need on the live install. `--port` changes the port (default 3310), and `recovery-copy stop` stops the server but keeps the copy for later.

  What it guarantees:
  - The displaced folder is only read. `start` refuses a folder that anything is running from, or that overlaps the live XAMPP or the work folder.
  - The copy's `my.ini` is written from scratch. Only the settings the data files need carry over (page size, redo log size, data file layout, undo tablespaces, `lower_case_table_names`). Every path in it is checked to be inside the copy before the server starts. The copy listens on loopback only, and binary logging and the event scheduler are off.
  - The copy keeps the new install's accounts, so the root password is that install's.

  **Never start the displaced MariaDB yourself with its own `my.ini`.** XAMPP's `my.ini` holds absolute paths, and after a rollback those paths point at the live data folder.

  If the new XAMPP had a newer MariaDB than the old one, the dump may need collation edits before the older server accepts it (see the MariaDB plan §0.1).

After a **MariaDB-only rollback** (automatic, or manual without a dump), anything written to the new MariaDB after the switch isn't in the restored server. It stays in the new server's folder, kept inside your XAMPP as `mysql-failed-<version>-<time>` (with `bin` and `data` directly inside it), until you finalize and choose to delete it. Finalize refuses to delete that folder while it may hold newer writes, unless you confirm you're discarding them. To get the rows out, start a recovery copy of that folder: on the MariaDB update page, choose **Start a recovery copy of this folder**, or run `xampp-toolbox recovery-copy start --from "<xampp>\mysql-failed-…"`. The recovery copy accepts this bare MariaDB folder and, although it is inside the live install, reads it only (it must be stopped, as for any source). Export and import as above.

For a **MariaDB-only rollback with a dump first**, output goes into a separate private `reports\mariadb-rollback-<time>-<random>\` folder. Like a normal backup, the dump has no time limit, so a large install isn't refused for being slow; Cancel stops it, and nothing is rolled back until it has finished. The app budgets for the full dump, user-database dump, and compatibility copy before it starts, including a 1 GiB operating reserve. It checks space again between phases and during writes. Insufficient or unreadable capacity stops the dump without rolling back the database folders. Failed or cancelled attempts remove incomplete temporary output; completed dumps are kept, and errors identify their folder. On conversion failure, the completed unconverted user dump is also kept. Existing recovery exports created by earlier builds keep their previous permissions; review those separately if the work folder is shared.

## Local domains and the hosts file

Adding or removing a local domain reads the system **hosts** file as UTF-8 or UTF-16 only. If the file uses another encoding, the app blocks the change with an error — save the file as UTF-8 (Notepad: **Save as** → **UTF-8**) before continuing. Before each change, the app saves a snapshot of the hosts file and Apache's configs under `work-root/production-snapshots/`, and puts them back if the change fails or is interrupted. The snapshot is **deleted as soon as the change finishes or is recovered**, because it can hold a copy of the HTTPS private key. It isn't a lasting backup of your hosts file: to undo a domain later, remove it in the app, or keep your own copy of `hosts` before you start.

## Permissions on files the app edits

When the app edits `hosts`, `httpd.conf`, `php.ini`, `my.ini` and similar files, it writes a complete new file next to the old one and renames it into place, so a crash can never leave a half-written config. The new file takes the **permissions its folder passes down** and is owned by the account that ran the app (usually Administrators, because the app runs elevated). It does not keep the old file's own access list, owner, or hidden/system attributes. On stock XAMPP and a stock `hosts` file that changes nothing, because they inherit. If you have locked one of these files to a particular account, re-apply that after the app edits it. A read-only file is refused before anything is changed.

## Who can read your backups

A backup holds everything needed to rebuild your sites, and so everything an intruder would want:
- every database as SQL, including the `mysql` system database with its users' password hashes
- every `wp-config.php` and its database password
- the Local HTTPS private key (`apache\conf\ssl.key\server.key`)

The Cold DB snapshot (`mysql-data-recovery`) holds the same data as raw files.

Other work-folder folders hold copies of your databases too:
- `phpmyadmin-storage-backups\`: the whole `mysql\data` folder, kept after each phpMyAdmin storage repair
- `mariadb-rehearsal\`: every database, kept when a rehearsal fails or is cancelled, or with `--keep-rehearsal`
- `mariadb-tablespace-repairs\`: the `.ibd` files a tablespace repair moved aside
- `mariadb-repair-copies\`: the files of a database as they were just before a repair or rebuild, with `COPY-INFO.txt` saying which tables' files can be put back (MyISAM and Aria only, table by table); InnoDB files are kept in `innodb-do-not-restore\` and are never copied back
- `isolated-mariadb\`: Automatic mode's test MariaDB, loaded from a backup

From 2.0.16, each new backup folder under `backups\`, and the `mysql-data-recovery` folder, can be opened only by SYSTEM, Administrators and the account that made it. From 2.0.17 the same goes for each new folder in the list above. Everything copied into them inherits that.
- **Why it matters:** with the default work folder (`%LOCALAPPDATA%\xampp-toolbox-work`, or `%ProgramData%\xampp-toolbox-work\<SID>` when that path isn't plain ASCII, which the app also creates private) your backups were already private. A work folder you choose elsewhere, such as `D:\xampp-toolbox-work`, takes its drive's permissions, and a drive root usually lets every account on the computer read what's in it.
- **Drives without permissions:** a FAT32 or exFAT drive (many USB disks) has no permissions to set, so any account can read a backup there. Use an NTFS drive for the work folder if other people sign in to this computer.
- **Backups from 2.0.15 or earlier, and the other copies above from 2.0.16 or earlier,** keep the permissions they were made with. To make one private, run this in a terminal, with the folder's path:

  ```
  icacls "D:\xampp-toolbox-work\backups\20261121-101500-000000" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" "%USERNAME%:(OI)(CI)F"
  ```

  In PowerShell, write `"${env:USERNAME}:(OI)(CI)F"` for the last part instead. Run it on the folder itself; the files inside follow it.

## Freeing space in the work folder

Nothing in the work folder is deleted automatically. Every backup is a full copy of your XAMPP folder (apart from `mysql\data`) plus an SQL export of every database. That's usually a few gigabytes, and a new one is made by:
- each full upgrade
- each MariaDB update (it needs a complete SQL backup less than an hour old)
- each **Back up** you run yourself

When the drive runs short, the next backup refuses to start and says how much space it needs. To free space safely, first finish what's open: no PHP, MariaDB or phpMyAdmin update should be waiting to be finalized or rolled back (its page shows **Finalize** and **Roll back** while it is), and no full upgrade should be unfinished. Then:

- **Keep** the backup that `latest-backup.json` in the work folder names (its `path`). The full upgrade's Assembly preview and Promote use that one, and they refuse if it's gone.
- **Keep** the newest backup taken before a MariaDB update you finalized with **Delete the kept MariaDB folder** ticked: it's now the only copy of the old server's users and grants.
- **Delete** older folders under `backups\` once you're sure you won't restore from them. Each has a `HOW-TO-RESTORE.txt` if you want to check what's in it first.
- **Delete** `mysql-data-recovery` once a full upgrade is finalized. It is the Cold DB snapshot, and the next full upgrade takes a new one.
- **Delete** a staged copy of a new XAMPP version (under `staged\`) if you no longer plan to install it.

Delete with Explorer or a terminal while XAMPP Toolbox is closed.

## Before you uninstall the app

The installer removes the app, not what it set up. Do these first, inside the app:

1. Remove every local domain, then Local HTTPS. Removing the last domain takes the app's block out of `hosts` and removes the Apache include and the site config file. Removing Local HTTPS puts the config lines back, restarts Apache, removes the local authority from Windows and deletes the certificate files.
2. Uninstall XAMPP Toolbox from Installed apps.
3. Delete the work folder (`%LOCALAPPDATA%\xampp-toolbox-work`, or `%ProgramData%\xampp-toolbox-work\<SID>` when that path isn't plain ASCII, or the one you chose) once you no longer need its backups. It can be many gigabytes and is never removed automatically. To keep some backups and free the rest, see [Freeing space in the work folder](#freeing-space-in-the-work-folder).

If you uninstall first, nothing breaks: the authority's private key was never written to disk and it is limited to your chosen names, so a leftover entry cannot sign anything, and it expires with the certificate (397 days). Remove stray lines from `hosts` by hand, between the `# xampp-toolbox local domains` marker lines.

## MariaDB-only update

- The switch reuses an SQL backup under `backups/` only when it is **complete**, less than an hour old, passes SQL-file verification, and covers every database on the server (including **`mysql`** for users and grants), except corrupt databases explicitly excluded for this preparation. Its recorded exclusions must exactly match those choices.
- If an SQL export fails, the MariaDB-only screen lists each database and its export error, in three groups. **Need a rebuild** (error 1707, "Table rebuild required") offers **Rebuild the tables (recommended)** first, then **Leave it out of the backup**. A rebuild rewrites each table the server lists with `ALTER TABLE … FORCE` and keeps its data. It changes the live database, and it first checks that the data drive has room for a copy of those tables plus a margin (10%, at least 64 MB). Leaving the database out is second because one safe command would make it backable. **Damaged** covers two kinds, both offering **Try to repair** or **Leave it out of the backup**, with the same controls as Automatic upgrade:

- MyISAM/Aria tables marked as crashed (errors 1194, 1034, or engine errors 126/127/134/145). A repair usually fixes these, but it rewrites a damaged table from the rows that can be read and can leave out the rest. Before a repair or rebuild the toolbox copies the database's files to `mariadb-repair-copies\` in the work folder (database writes pause while it copies), and the report names the copy. The copy can put MyISAM and Aria tables back, table by table; InnoDB tables can't be put back by copying files, so their files sit in `innodb-do-not-restore\` and are kept for specialist recovery only.
- Error 1932 / "doesn't exist in engine", or 1195 (a repair already failed). A repair often can't fix these.

Under **Fix the cause first**, errors 1286 (unknown storage engine), 2013 (server lost mid-export) and 1615 (temporary) are explained in plain words, with the raw error still available. Repairs and rebuilds require administrator rights, the typed XAMPP folder, and a check of the server's identity; InnoDB dictionary damage often cannot be repaired this way. Exclusions require explicit confirmation and leave the database's files in the physical upgrade. They provide no SQL recovery for that database; the previous MariaDB folder remains available for whole-server rollback until finalized.
- Choose **Apply choices**, then re-enter the root password if needed and retry **Switch MariaDB**. Applying choices does not start the switch. The retry exports every remaining database and verifies the backup before stopping MariaDB. Failures caused by disk space, credentials, or any error other than a rebuild, crashed-table or 1932 failure cannot be excluded here. Choices survive an app restart, belong to the current installation and preparation, and reset when MariaDB is prepared again.
- Cancel is honoured through step 3; after that the switch runs to completion or rolls back (no stop mid-copy from a late cancel).
- **Rolling back loses what the sites wrote after the switch**, because the old version can't open upgraded data. With **dump first** (the app's default; `mariadb rollback --dump-first` on the command line), two files go to `reports\mariadb-rollback-<time>\` before anything stops:
  - `all-databases-mariadb-<new>.sql`: every database, `mysql` included, as the new version wrote it. Keep it as the record. **Don't import it into the old server**: its `mysql` system tables have the new version's definitions and would replace the old server's own.
  - `user-databases-for-mariadb-<old>.sql`: your databases only, with collations the old version doesn't know rewritten. Import it (or just the tables you need from it) into the restored server to bring the later writes back: `mysql -u root -p < user-databases-for-mariadb-<old>.sql`. Each table it holds replaces the restored one. Users and grants created after the switch aren't in it; recreate them by hand.

  If you asked for a dump but the new MariaDB isn't running, the rollback refuses and changes nothing: start MariaDB and try again, or roll back without the dump if you accept losing those writes. When the new MariaDB never started, no dump is needed and the result says so.
- **`mariadb finalize --delete-old --confirm-root <folder> --approve`** removes the physical `mysql-previous-*` folder (rollback window). On a real install it needs `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` as well, like the switch; `php finalize --delete-old` works the same way. Users and grants remain in the SQL backup under `backups/`, not in that folder.

### Weak HTTP baseline

If no probe URL returned 2xx/3xx at baseline capture, promote requires an explicit **weak baseline** acknowledgment. Post-cutover health checks are stricter when you add URLs to `cutover-wizard/health-probes.json` — configure those probes (and optional `body_contains`) before promoting if the live site was already flaky.

### Redirects and probe URLs

Health checks do **not** follow HTTP redirects. If `http://127.0.0.1/` redirects to a hostname or another path, add the URL that actually answers (or a `Host` header via probe specs) in `health-probes.json`. Non-loopback probe hosts require **Allow non-loopback health probe URLs** in Settings (or `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS=1` at launch).

## Promote and large `htdocs` trees

Right before its rename, promote checks that the XAMPP drive has room for the promotion preview plus the cold database copy and 1 GB to spare (the old install stays on that drive as the rollback copy); if not, it stops with nothing changed.

Before promote, the wizard reconciles production `htdocs` against the promotion preview, file by file, while your sites are stopped (by default up to **1,000,000** files and **64** folder levels). A larger `htdocs` means a longer outage; the upgrade shows no downtime estimate, because both trees are read in full (or almost nothing with the quick sizes-and-dates check) and many small files take far longer than their size suggests; progress lines name the pass, file count, size and time. Pre-flight refuses an `htdocs` over the limits before anything stops. Raise them under **Settings → Promote / htdocs reconcile limits** (saved per work folder; up to 2,000,000 files and 64 levels), or set `XAMPP_TOOLBOX_HTDOCS_RECONCILE_MAX_FILES` and `XAMPP_TOOLBOX_HTDOCS_RECONCILE_DEPTH`, which win when set at launch. Settings saved by versions before 2.0.11 with the old defaults (12 levels, 100,000 files) are read as the new defaults.

**Links in `htdocs`.** A junction or folder symlink inside `htdocs` that points to another folder in the same `htdocs` (what npm, Yarn and pnpm workspaces and git worktrees make on Windows) is carried: it isn't copied, since its folder is copied at the real path; a backup records it (and `HOW-TO-RESTORE.txt` gives the `mklink /J` line for it); the promote makes it again in the new install before finishing, and a failure there counts as an incomplete promote. From 2.0.12 the promote makes each junction directly through Windows, not by running `cmd /C mklink`, so folder names containing `&`, `^` or `%` work. With `cmd`, these broke the command after the sites were already stopped. Any other link (pointing outside `htdocs`, outside `htdocs` itself, or back to a folder that holds it) is still refused before anything changes.

## Robocopy and backups

Automatic preparation runs **two** backup steps in the same timestamped folder under `backups/`: **Copy XAMPP files** (excluding `mysql/data`), then **Export databases to SQL** (file copy runs first because it usually takes longer). Each step can **resume** independently and reuses the `backup_dir` recorded when file copy started. If database exports fail without partial backup enabled, the run blocks but keeps that folder so you can enable partial backup and resume into the export step only.

With **Carry on if some databases can't be exported** enabled (automatic upgrade or **Allow staging when the backup is partial** in Advanced settings), preparation continues and the test database import loads **only the SQL files that exported successfully**; failed databases are omitted from the isolated copy (sites that depend on them will not work there until you fix the export and re-backup).

Backup, assembly preview, and promote treat robocopy **failed file** counts as hard failures (exit codes 0–7 alone are not enough). If backup or preview fails with “robocopy reported N failed file(s)”, check `robocopy.log` under the backup or `cutover-wizard/` folder: common causes are files locked by Apache/MySQL, antivirus, or missing elevation for ACL-preserving promote (`--preserve-acls`).

## Cold DB snapshot inventory

By default the cold datadir copy records **critical** MariaDB files plus total file count/size (not a full per-file hash of every table file). In the desktop app, enable **Full MariaDB datadir inventory at cold snapshot** under Settings, or set `XAMPP_TOOLBOX_FULL_SNAPSHOT_INVENTORY=1` before launch (env wins when set).

## Htdocs check during the upgrade

With Apache and MariaDB stopped, the promote copies production `htdocs` into the new install once more, then confirms the copy. By default it reads every file in full on both sides (SHA-256), which on a large `htdocs` adds minutes of downtime; the log shows a line at least every 30 seconds while it runs. To shorten the downtime, enable **Quick htdocs check during the upgrade (sizes and dates only)** under Settings, or set `XAMPP_TOOLBOX_QUICK_HTDOCS_PROMOTE_CHECK=1` before launch (env wins when set; the CLI reads the env var only). The quick check compares each file's size and modified date (two seconds apart counts as equal) and keeps the file-count and depth limits. It does not notice a file whose content differs while its size and date are unchanged.

## Certificates and other files under `apache\conf`

The `.conf` files under `apache\conf` are compared setting by setting. Other settings and key files there that both installs have (`.crt`, `.key`, `.pem`, `.cer`, `.der`, `.crl`, `.csr`, `.cnf`, `.types`, `.p12`, `.pfx`, `magic`, `mime.types`) are compared by content: if yours differs, **Choose what to bring over** offers **Bring over** in **Needs your decision**. That catches a hand-installed trusted certificate in `ssl.crt\server.crt` and `ssl.key\server.key`, which the new XAMPP's stock pair would otherwise replace silently. Identical files aren't listed.

The review is a separate step after Test results in Automatic mode and is also
available in the Advanced wizard. It groups missing vendor files by folder,
with a recommendation to leave old vendor code behind. Accept recommendations
explicitly; nothing is accepted just by opening the page. A folder choice can
be overridden for an individual file. Settings, files in shared folders and
files that appear newer than their neighbours stay in the personal-decision
group. That modification-time check is a heuristic, so inspect custom code
with preserved timestamps yourself. Search includes closed folders and lists
show 100 entries at a time. Old program files that cannot work with the new
version are information only. Everything left stays in the rollback folder
until you delete it. Apply rebuilds the preview; unresolved decisions and
failed carry operations still prevent the upgrade.

## XAMPP dashboard

`htdocs\dashboard` holds XAMPP's own welcome pages, which name the version they shipped with. From 1.0.14 a full upgrade installs the new version's dashboard instead of copying the current one over it, so the page no longer says, for example, "Welcome to XAMPP for Windows 7.4.1" after an upgrade. Everything else under `htdocs` (including `index.php`) is still copied from production as before.

- It applies only when both the current install and the new version have a `dashboard` folder. A dashboard you deleted stays deleted.
- Files you added or changed inside `dashboard` are not carried. They stay in the backup and in the rollback folder; files only the current dashboard has are listed under `xampp_dashboard` in `cutover-wizard\promotion-preview-manifest.json`, and the Assembly preview summary gives the count.
- To keep the current dashboard, enable **Keep my current XAMPP dashboard** under Settings, or set `XAMPP_TOOLBOX_KEEP_OLD_DASHBOARD=1` before launch (env wins when set; the CLI reads the env var only).
- The choice is taken when the new install is assembled (Assembly preview) and saved in `cutover-wizard\preview-dashboard.json`; the upgrade follows that, so changing the setting afterwards needs the new install rebuilt.

## WordPress rollout catalog

From 2.0.13, isolated Apache forces `auto_prepend_file` and `auto_append_file` to `none` with `php_admin_value`, which a site's `.htaccess` cannot override. Before a test Apache starts, the tool also scans the copied sites' `.htaccess` files for paths outside the copy and proxy directives. Wordfence Extended Protection commonly leaves a production WAF path there: a refusal names the file and line to remove or adapt in the test copy. Production keeps its original configuration.

On the automatic upgrade **Options** step, each discovered WordPress folder is added to `wordpress-rollout-catalog.json` in the **work folder** (database name from `wp-config.php`, plus a generated `wp_*` MySQL user for the test copy). Existing catalog entries are never overwritten. Sites whose `DB_NAME` cannot be read as a simple `define()` literal stay disabled until you edit that JSON by hand.

**What keeps a test copy off production's files.** Before a test copy's `wp-config.php` is changed, every definition of `ABSPATH` and of the path constants (`WP_CONTENT_DIR`, `UPLOADS`, `WP_PLUGIN_DIR`, `WPMU_PLUGIN_DIR`, `WP_TEMP_DIR`, `WPCACHEHOME`, `WP_LANG_DIR`) must stay inside the copy. That includes one on the same line as an `if (!defined(…))` check, and one declared with `const` (2.0.12; before that, only a `define` at the start of a line was checked). A value that isn't a plain quoted path is refused for review by hand. Commented-out code, including `/* … */` blocks, is ignored. **Configure DB** rewrites and lints the new `wp-config.php` before it creates the test MySQL account, so a `DB_PASSWORD` it can't rewrite (from `getenv()`, say) refuses with nothing created. If the file can't then be written, the account is removed again. A `wp-config.php` starting with a byte-order mark, blank lines or `<?PHP` is accepted.

**Check the test web server** writes a small file under Apache’s configured `DocumentRoot` (not always `htdocs` if configs were customized). If that probe fails but you selected WordPress sites to rehearse, preparation continues anyway — rehearsal hits the real site URLs under `http://127.0.0.1:8080/<folder>/`.

The probe refuses to write when the test Apache's `DocumentRoot` is outside the staged test stack, because that folder could be production. Test stacks isolated by builds before 1.0.3 can have this problem: the stock XAMPP 8.2.0 config uses `DocumentRoot "/xampp/htdocs"`, which Windows resolves on the current drive (your real `\xampp`). From 1.0.3, isolation rewrites that form into the staged tree and refuses to continue if `DocumentRoot` still points outside it. If you see "DocumentRoot ... is outside ...", update to 1.0.3 or later and re-run preparation from **Reset test stack** so the stack is isolated again.

**Copy selected sites** and **WordPress rehearsal** run per site: a site missing from the file backup or failing robocopy is recorded as skipped and preparation continues with the rest. The run stops only if every selected site fails. Skipped sites are listed in the task message; manual testing URLs include only sites that copied successfully.

## MariaDB “Test connection” / `SHOW DATABASES` failures

On failure, the GUI message includes a **redacted command line** (password file path hidden). For a fuller trace, set **`XAMPP_TOOLBOX_MYSQL_DEBUG=1`** before launching the app, retry **Test connection**, then open **`%TEMP%\xampp-toolbox-mysql-client.log`**. You can also run `C:\xampp\mysql\bin\mysql.exe --help` in the VM and check which `defaults*` options the client lists.

## Pinning a new XAMPP version

`release pin <version> --approve` cross-checks SourceForge’s MD5 when the feed publishes one. If the feed has **no** MD5, approve is refused unless you pass **`--without-feed-md5`** (GUI: second confirmation after **Refresh online**). Trust is still anchored on the SHA256 computed from your download.

## Latest backup

A backup exports **every database** the server lists except `information_schema`, `performance_schema` and `sys`, which the server rebuilds itself. That includes `mysql` (accounts and grants), `phpmyadmin` and `test`. Naming databases (`--database`) or excluding some (`--exclude-database`) makes a *selected-databases* backup, which is labelled as such and is not a full backup.

`work-root/latest-backup.json` points only at a **full-install backup**: every database and the file copy. A database-only backup (`--skip-file-copy`, or the MariaDB update's own SQL backup) or a selected-databases backup never becomes latest, so it can't stand behind staging or a full upgrade. The file copy step alone never updates it either, so a backup whose database export failed is never "latest" (unless you accepted a partial backup with `--allow-partial`).

- **Stage, rehearsal, cutover gates, and promote** use only that pointer, and require a verified full-install backup. If it is missing or stale they stop and ask you to run backup again (or, for stage, pass `--backup-path`).
- **Verify, test-database import, prepare, and the GUI's backup path field** fall back to the backup folder under `backups/` when there is exactly one complete full-install backup. More than one without a pointer is an error, not a guess.
- An explicit `--backup-path` always wins and is used even when `backups/` is ambiguous.
- Backups made before the scope was recorded didn't include `mysql`, `phpmyadmin` or `test`. They verify as "older backup" and no longer qualify for staging or a full upgrade; take a new backup.
- The backup checks free space on the work folder's drive first (the file copy, plus the data folder's size for the exports, plus 1 GiB). Unknown free space refuses too. Before each export it checks again against twice that database's data and index size as the server reports it (`--hex-blob` can double binary data), or twice its folder's size (MariaDB's encoded name, so `my-site` is `my@002dsite`) when the server's figures can't be read, or the whole data folder's size when neither is known. A failed backup run is removed.
- The `backup` summary says what the backup holds; only `verify` says whether it checks out.
- During each SQL export, a bounded writer also checks free space before every write and retains 1 GiB. If the export reaches its disk-space budget or capacity cannot be read, it stops and removes the incomplete output while preserving any earlier completed destination. This protects normal backups, recovery-copy exports, and dump-before-rollback. Recovery-copy preflight also retains 1 GiB.

### Restoring a standalone backup by hand

The tool has no "restore production from backup" command. Every backup folder holds a **`HOW-TO-RESTORE.txt`** with the steps below, filled in for that backup: the MariaDB version it came from, the XAMPP folder, the database port, the exact `mysql.exe` line for each database file, and which databases it doesn't hold. It's written with the manifest, so it always matches it. The backup result in the app and the CLI names it; **Open backup folder** on the Backup step opens the folder, and the confirmation before **Also delete my old install** says where it is. Practise the restore on a disposable copy first (see the launch gate's restore proof).

1. **Pick the server.** User databases can be restored into the MariaDB version the backup came from or a newer one; only the `mysql` system database (step 3) needs the same version. Each `sql\database-NNNN.sql` file is a complete `mysqldump --databases` export (it creates the database). The manifest (`backup-manifest.json`) maps each file to its database name. Stop Apache so sites don't write meanwhile.
2. **User data:** open Command Prompt (not PowerShell, which has no `<` redirection) in the backup folder. First run `"<XAMPP>\mysql\bin\mysql.exe" --protocol=tcp --port=<port> -u root -p --max-allowed-packet=1G -e "SET GLOBAL max_allowed_packet=1073741824;"` once: the dumps use `--hex-blob`, so a row with a binary value over about 512 KB becomes an INSERT over stock XAMPP's 1 MB limit, and the import would stop half-way. The setting lasts until MariaDB restarts. Then, for each database except `mysql`, run `"<XAMPP>\mysql\bin\mysql.exe" --protocol=tcp --port=<port> -u root -p --max-allowed-packet=1G < "sql\database-NNNN.sql"`; `HOW-TO-RESTORE.txt` has each line ready. The file drops and recreates that database's tables, so anything written since the backup is lost; take a fresh backup first if in doubt.
3. **Accounts and grants (`mysql`):** import it only into the *same* MariaDB series it came from, then run `FLUSH PRIVILEGES;`. Importing it into a different version can damage the system tables: on another version, recreate the accounts instead (`SHOW GRANTS FOR ...` on the old server, or by hand).
4. **Files:** `files\` is a copy of the install without `mysql\data`. Copy back only what you need (a site under `files\htdocs`, a config under `files\apache\conf`), not the whole tree over a live install.
5. Start the services and check the sites and data.

**Consistency limits.** Exports run against the live server with `--single-transaction`, which gives each InnoDB database a consistent view. MyISAM and Aria tables (including older `mysql` system tables) are not transactional: if they change during the export, the dump can mix older and newer rows, and different databases are exported at different moments. For a strictly consistent copy, back up while nothing writes (stop Apache and scheduled jobs), or use the full upgrade's cold data-folder snapshot, which copies `mysql\data` with MariaDB stopped.

## After code changes

Run `.\scripts\check.ps1 -IncludeUiSmoke`, then your manual **M6** VM rehearsal ([AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md) § Next).


### Local-only sites with overlapping folders

A site marked **This computer only** stays restricted when another app-managed domain serves its folder, including through a parent document root, a compatibility path, or a junction. The restriction takes precedence over that other domain's network-access option; unrelated content in the public domain stays accessible. Regenerating Local domains configuration applies these rules to existing saved sites.

These generated URL restrictions cover app-managed domains and routes below the default `htdocs` root. If you manually configure additional virtual hosts or aliases outside those managed routes, configure and verify their access rules too; the app does not classify arbitrary Apache directives.
