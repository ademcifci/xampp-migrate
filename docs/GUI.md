# XAMPP Toolbox — Tauri desktop app

## Kept PHP versions (3.4)

Open **Components → PHP → PHP versions**, or **Manage PHP** on the Apache row of Servers (it opens the PHP page, which has PHP settings and PHP versions).
The page shows the active PHP, kept versions, their sizes, end-of-life status
and Xdebug compatibility. Each kept version has its own settings. Stray entries
in `php-versions` that aren't kept PHP versions are ignored, and the page names them.

**Install another version** downloads and verifies an official PHP 8 x64
thread-safe build, carries settings and extensions through normal preparation,
and tests it under an isolated Apache. Installation leaves the active PHP in
place. Use **Switch** when ready: type the XAMPP folder, confirm the restart,
then review the result in PHP. A failed site check restores the original PHP
and returns the target to its kept folder. Close a successful switch before
switching again; both versions remain installed.

After a normal PHP update, cleanup offers **Keep the old PHP installed for
switching later**. This moves it into `php-versions` and closes the update.
**Remove** on the Versions page deletes only the selected kept folder, after
confirmation. Open changes block version management.

Settings has three PHP versions switches, all initially off: carry kept
versions through a full upgrade, include them in backups, and allow installing
PHP 8 lines that no longer get security fixes. An end-of-life installation
needs an additional warning confirmation. Switching to an already kept
end-of-life version also warns. Changing the carry setting requires rebuilding
and reviewing the full-upgrade preview.

## PHP settings and Xdebug (3.3)

Open **Components → PHP → PHP settings**, or **Manage PHP** on the Apache row of
Servers. Settings, Extensions, Xdebug and Review and apply share one batch.
Settings, Extensions and Xdebug use APG tabs with associated tab panels.
Left/Right Arrow selects the adjacent tab, Home/End selects the first/last,
and Tab moves from the selected tab into its panel. Switching is immediate,
keeps focus on the tab and preserves edits without validation. **Review changes**
validates the whole batch and opens a separate confirmation screen. Back returns
to the edited tab. Size and time fields include format examples.
The settings page shows the last active INI value, with PHP's built-in defaults
as a reference. Error reporting has four presets; an existing custom expression
is identified as custom. Time zones come from the installed PHP itself.

Extensions can be enabled or disabled. An unavailable DLL shows its reason
and cannot be enabled. Xdebug offers Leave unchanged, Install or enable, and
Remove. Installation checks the exact PHP build and the published SHA-256;
removal keeps the DLL in the work folder rather than deleting it. A PHP update
can explicitly **Download matching Xdebug when needed**; this option starts off.

Review lists changed values and warnings. Apply requires administrator rights
and the XAMPP folder typed again, saves the previous files, checks PHP and
Apache, and restarts Apache. If a previously working site regresses, the old
settings are restored and Apache is restarted again. An interrupted operation
opens **Recover PHP settings** at launch. A changed `php.ini` hash requires
reloading the page before applying. Marked test instances are refused by this
live-settings entry point.

Xdebug is for local development: it slows requests and can connect to a
debugger on port 9003. Health checks only cover the configured URLs; inspect
the changed-values report when assessing application behavior.

## Upgrade workflow notes

From 2.0.13, Automatic mode reloads the saved run whenever you return to it. A run still held by a live job is shown as running, with actions disabled until polling confirms it finished; it is not offered for recovery. F5, Ctrl+R and the WebView context menu are disabled to keep progress attached. Upgrade, Recover, Keep and Close upgrade ignore duplicate clicks while their confirmation or job is pending.

On the test pause, **Skip testing** explicitly records that testing was skipped. If a reboot stopped the test database, **Rebuild the test copy and try again** rebuilds the missing results before pausing again. **Finished** offers **Put my old XAMPP back** with the same typed-folder confirmation until Close upgrade ends the rollback window. A rollback completed in Advanced mode is reflected when returning to Automatic mode.

## Navigation and component maintenance

The sidebar lists Home, **Upgrade XAMPP**, Servers, Logs, Components, Local HTTPS,
Local domains and Settings. Below 700 px wide it becomes a top bar with a **Menu**
button. Sub-pages use explicit **Back to PHP**, **Back to Components** or
**Back to Home** buttons. Changing tasks is refused while a
mutation operation runs.

Maintenance is grouped under **Components**. Its hub offers PHP, MariaDB,
phpMyAdmin, Tomcat, Mailpit (test mail), FileZilla (FTP) and Mercury (legacy
mail). Home shows the selected installation, installed file versions and a
snapshot of server status. Unfinished update records remain visible with a
review action. Compact shortcuts put **Servers** and **View logs** next to
the recommended full upgrade.

The folders are called **XAMPP folder**, **Work folder** and **Rollback folder**
on every screen. **Rollback folder** must be a full path such as
`C:\xampp-original`: a relative one is refused before anything changes. Left
empty, it suggests a folder next to the XAMPP folder, and Automatic upgrade's
Folders page has a **Browse** button for it.

Home puts warnings at the top: recovery of an interrupted change, first run,
services and PHP security. On first run Home shows **Choose your XAMPP folder**
(Detect or Browse). The primary button is **Start automatic upgrade**.

Tomcat, Mailpit, FileZilla and Mercury each have a
separate screen opened directly from Components, matching PHP and the other
component flows. There is no component picker or tab row. Each screen has its
own title, selected XAMPP folder, status/error state, and Back to components
action. Server update links and launch recovery prompts open the relevant screen. **Disable or restore this server** is separate from update/setup
actions: disabling changes startup settings, whereas **Stop** on Servers is a
temporary stop. Existing confirmation and administrator requirements still apply.
Compatible Tomcat lines appear first; a disclosure explains other lines whose
requirements are not met. A slow Tomcat version lookup does not block navigation
to another component. Mailpit checkbox rows retain usable label widths in narrow
windows.

Task labels describe the action: **Manage PHP**, **Update MariaDB**, **Update
phpMyAdmin**, **Update Tomcat**, **Set up / open Mailpit**, **Migrate FileZilla**,
and **Disable / restore Mercury**. "Update" is reserved for components Toolbox
can update; FTP migration and legacy mail are not presented as updates.
**Manage PHP** includes updates, settings, extensions, Xdebug and kept versions.

Settings keeps unsaved edits when changing tasks, including when a delayed
settings read finishes after editing starts. Section links include PHP versions
and environment overrides, mark the current section, and open advanced options
when needed. Limits, diagnostics, service removal and environment overrides sit
under **Advanced tuning and recovery**. The Save bar stays visible.

MariaDB confirmation summarizes the version change, downtime, backup coverage
and rollback consequence. Backup exclusions have their own warning. phpMyAdmin
results separate the installed version, health checks and retained copies;
internal record state is under **Technical details**. **Close update** (or
**Close upgrade**) ends the rollback option; retained copies stay unless deletion
is explicitly selected. The CLI command names still use `finalize`.

## Servers

Choose **Servers** from the mode chooser or a component page. It shows the selected XAMPP folder, each server's version, status, run method, PIDs and configured ports with an owner when available. It refreshes on entry, on focus and every three seconds while visible. Start, Stop and Restart are enabled only when supported and allowed by the current elevation; Start all and Stop all continue through individual failures. Errors and bounded log tails appear as text. Actions use the shared job progress and cancellation controls. Closing the app does not stop servers started independently by it.

Service and scheduled-task actions require administrator rights; the screen offers **Restart as administrator** when needed. A Control Panel MariaDB can be stopped cleanly with its root password when required; the password is held only for the action and is not saved. Control Panel Apache must be stopped there if it is not a service. A manually started Tomcat that cannot be verified must also be stopped in its own controls. Mercury and FileZilla have no Start action here; use the other-components page for their existing controls and FileZilla guide. Each row shows the relevant Start/Stop action and Logs. **More** contains Restart and one **Manage <name>** button that opens the relevant component page (**Manage PHP** on the Apache row opens the PHP page, with PHP settings and PHP versions). Ports are shown grouped by the process holding them, such as `80, 443 · httpd.exe (PID 15216)`. The Tomcat status reads a stock `server.xml`. See [operator notes](OPERATOR.md#servers).

## Logs

Choose **Logs** on Servers, a server row, or beside a server's failure excerpt.
The compact filter toolbar and count cards leave more space for log entries.
The server link selects that server's streams: Apache includes PHP; Tomcat includes
Catalina and localhost. **All sources** excludes Apache access, which is available
as an explicit source. Entry times show in your local time, with the UTC time beside them.

Select a source, severity (including **Problems**), time window and literal text,
then **Apply filters**. A specified starting time requires an RFC3339 date with
`Z` or an explicit offset. Counts use source/text filters and their own 24-hour
and seven-day windows; entries and the UTC hourly timeline use all entry filters.

The page shows recent counts as cards, keeps **Watch for new entries** with
the filters, and groups clipboard actions separately from saved filtered results
below the entries. A source-attention button opens source details with keyboard
focus when logging is missing or unresolved. **How this view works** explains
the configured-path scope, bounded history and count/filter differences.
Unresolved local times remain labeled, and empty hours never imply full coverage.
The tables support keyboard scrolling. **Sources, files and coverage** shows
missing/disabled/unresolved sources, approvals, gaps, encoding assumptions and caps.

**Follow** polls about once per second while visible. New or updated rows wait
behind **Show latest**, which reports changes on the latest bounded page. Visible
entries, counts and timeline stay on one revision until that view updates. Follow
preserves focus and scroll; Show latest moves the log table to its newest page.
Paging pauses follow. **Copy page** and **Copy selected** copy displayed redacted
records only, without logging their contents or search terms to diagnostics.

**Copy filtered** copies all matching retained entries across pages, with filters,
revision, query time, counts, timeline and coverage in a metadata block. It pauses
Follow and uses the displayed revision. If that revision has changed, choose
Show latest or apply the filters before requesting the copy again. It does not
silently copy a different revision. Results over 16 MiB fail without changing the
clipboard; narrow the filters and retry. Empty results still copy their coverage.
Session approval references are omitted. Logs may contain private operational
details despite redaction; history remains incomplete.

**Export text** and **Export JSON** save the full filtered retained result with
the same revision and metadata. Text is UTF-8; JSON includes structured records.
Choose a destination in the native Save dialog. If it exists, confirm **Replace**;
Cancel writes nothing. Source logs and their hard links cannot be destinations,
including unselected sources. Changed files/folders, redirected/network paths
and alternate streams are rejected. Files use the existing private atomic writer.
The export has a separate 16 MiB output cap, including JSON escaping; narrow the
filters if needed. Follow pauses and exports never automatically retry. Leaving
or changing filters during Save cancels the old session. If an error occurs,
check the chosen destination before retrying; a write may have finished just
before a concurrent session invalidation.

Hiding pauses polling, returning resumes the cursor, and leaving closes the
session. Late opens are disposed before a replacement opens. Expiry triggers a
fresh bounded capture with a possible-history-gap notice. Busy requests retry;
folder changes clear the stale view and require **Refresh sources**.

Visible follow checks for new files about every five seconds, including dated
JULI/FileZilla files and new Toolbox sessions. It keeps the existing dataset and
pending continuations. New files start at the beginning and catch up within the
shared read budget. The current file precedes its numbered Toolbox rotations,
and already observed rotations/hard links do not duplicate events. With 16
cursors, newer eligible files take priority after old cursors drain; later writes
to retired files are marked outside coverage. Retired and snapshot-only files
stay snapshot-only until a fresh capture. Discovery history is also bounded and
its limit is shown in coverage. Discovery errors do not silently end an existing
cursor. **Refresh sources** remains a fresh capture, rather than an incremental
follow update. Sources are configured destinations, with running-service overrides
still unverified.

MariaDB source notes now distinguish registered option-file selection from
configured-only fallback. A unique service for this installation can select an
absolute local first `--defaults-file=...`, optionally followed by its service
name. Additional/ambiguous arguments or registrations remain unresolved; no stock
file is assumed in those cases. An external option file is not read. If service
inspection fails or finds no matching registration, configured-only fallback is
explicit. The same check runs on rediscovery. Service-specific groups and a
running process's actual arguments/settings remain unverified; coverage is partial.
A matching custom MariaDB service option group is explicitly unresolved, rather
than silently ignored; the default MySQL client group remains excluded.

Apache source notes now identify supported service ConfigArgs/ImagePath
`-f`/`-d`/`-D` selection. Inline directives, unsupported options, ambiguous services
or missing proven config locations remain unresolved. Tomcat can select both
JULI streams using registered procrun Bootstrap/JVM logging config and
`catalina.base`; custom managers/agents, environment overrides or ambiguous
Java-9-only options remain unresolved. Registry views must agree; unreadable or
malformed values never silently become absent overrides. No service or registry
settings are changed. These are registered settings, with active-process/startup
environment still unverified. No exact registration or unavailable inventory
retains explicit configured-only fallback.

The page also labels sources as configured destinations outside the expandable
coverage section, and the displayed backend coverage repeats that active-process
settings are not verified. This is a qualified 3.2 support boundary, not a claim
that current processes loaded the on-disk files. Pre-build runtime/trust checks
are complete; see the [qualification evidence](LOG_VIEWER_3_2_QUALIFICATION.md).

For a discovered external file, expand **Sources, files and coverage** and choose
**Review external file**. The native dialog shows its source and path label.
**Read file** approves that exact canonical file and identity for the current
viewer session; **Cancel** leaves it unread. Polling pauses during confirmation,
duplicate clicks are ignored, and focus returns to the coverage summary when
the file joins the current view. Read limits can defer entries after approval.
Approving one file does not approve its directory, siblings or replacements.

Grants stay in memory and cover later growth of that file. Closing or refreshing
the viewer, idle expiry, changing folders or starting a reserved job clears them.
A file changed during review must be reviewed again. An old confirmation cannot
approve a replacement session. Sessions allow up to 320 approved paths; Refresh
sources starts a new session when that limit is reached. Approval labels and log
contents do not pass through diagnostic command logging. CLI queries continue
to support exact-file approval. The pre-build runtime/trust checks are qualified;
the remaining release steps are the canonical build/gate and installed VM checks.

### Development IPC

Development IPC provides `logs_open(selection)`, `logs_query(session, query)`,
`logs_poll(session)`, `logs_approve(session, approval)`, `logs_copy(session, query)`,
`logs_export(session, query, format)` and `logs_close(session)`.
Selection is `"all"`,
`{"source":"php-error"}` (with any registered source ID) or
`{"server":"apache"}` (with a registered server ID). Open returns an
opaque session ID and the first shared page. Query requires that page's revision;
poll returns the new revision and count of newly opened discovered files. The
host runs bounded rediscovery on polls at five-second intervals. File paths come from the saved XAMPP and Work
Root settings, captured together; these commands accept no read path.

An unapproved file's page coverage can include an opaque `approval` reference.
It is scoped to the dataset, canonical path and identity and remains stable
across revisions for an unchanged candidate. `logs_approve` accepts only that
reference and session ID, rechecks the candidate, records its grant in memory
and returns a poll summary for querying the updated dataset. It uses the same
blocking worker, session mutex, root/job checks and byte/handle limits as reads.
`stale_approval` and `approval_limit` query details are retryable review errors;
they do not discard existing records or silently approve another candidate.

`logs_copy` returns `{text, entries}` for all matching retained entries, ignoring
the page offset but validating the revision, filters, roots and session. It runs
under the same request mutex, without advancing the dataset, and strips approval
references from metadata. `copy_limit` rejects the complete result above 16 MiB;
no partial text is returned. The UI serializes the request with follow, discards
results after navigation/filter changes and never automatically retries a copy.

`logs_export` accepts `text` or `json` and returns an entry count, or null on
Save/Replace cancellation. It runs the native dialogs on a blocking worker with
no viewer lock held, revalidates the session before writing, and never accepts a
browser destination. Serialization and commit use the session request mutex;
exports do not reserve the global mutation slot. Static `export` error details
are `source_file`, `destination` or `output_limit`. Ordinary destination errors
keep the dataset available for another explicit export. Source checks use the
bounded discovered catalog and retained file reports; runtime paths remain
unverified. Paths/contents bypass diagnostic command logging.

Only one request uses the viewer at a time, on a blocking worker. Errors carry
`code` and optional `detail`, including busy, stale session, expired, stale roots,
file status and query errors. Stale revisions can be retried without reopening
the session. Replacing or closing a viewer releases its handles; a stale close
cannot close its replacement. Sessions expire after five idle minutes (with a
five-second cleanup sweep). Reserved jobs and folder changes invalidate the
viewer, and reads do not occupy the mutation job slot.

See [the implementation plan](LOG_VIEWER_3_2_PLAN.md) for remaining work and limits.

## Prerequisites

- Windows 10/11
- Standard Windows XAMPP with Apache/MariaDB registered as Windows services. The XAMPP installer doesn't register them: use **Install as services** on Home (see below), or tick the **Service** box next to Apache and MySQL in the XAMPP Control Panel, run as administrator. An unpacked (.zip/.7z) XAMPP is supported only through Install as services; XAMPP on a USB stick is still not supported.
- [Rust](https://rustup.rs/)
- [Node.js](https://nodejs.org/) 20+ (you have npm)
- [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) (usually preinstalled on Windows 11)

## Development

```powershell
cd D:\dev\XAMPP-Upgrade\xampp-migrate
npm install
npm run tauri:dev
```

This starts Vite on port **1420** and opens the **XAMPP Toolbox** window.

On launch the app asks which mode to use. If an automatic upgrade is already under way in the work folder, it skips the question and opens that run (the Resume page, or the test results if preparation finished or paused). Likewise a PHP switch that's unfinished or waiting to be finalized opens Update PHP only on its Finished page.

**Automatic upgrade** (`ui/src/autopilot.ts`) is installer-style: Welcome → Folders → New version → Database → Options → Pre-flight checks → Preparing → Test results → Choose what to bring over → Ready to upgrade → Upgrading → Finished. Back works up to the pre-flight checks; after preparation you can also return between the review and test results. Preparation runs unattended with progress and Cancel, and never changes production. A failed or cancelled run can be resumed from the task that stopped. By default preparation pauses once the test copy is running, with its web server up on `http://127.0.0.1:8080/`, so you can try your sites on the new version; **I've finished testing, continue** stops it and carries on.

**Choose what to bring over** separates settings and personal files needing a
decision from routine old vendor files and items that stay in the rollback
folder. Recommendations take effect only when you accept them or choose a
radio option. Routine files have a folder choice; individual files can still
override it. Items that cannot be carried need no choice. Search includes
closed folders; lists show 100 items at a time. Apply rebuilds the preview,
and Next stays disabled while any decision or unapplied change remains.
The Advanced wizard uses the same panel and saved choices. Recognised Mailpit
installs include **Carry Mailpit's messages** in the personal-decision group.

**Ready to upgrade** is the only page that authorizes changing production. It needs administrator rights (it offers **Restart as administrator**, and the elevated app reopens on this page), a reviewed checkbox after the separate carry review is settled, and the XAMPP folder typed exactly. The confirmation is used for that one attempt and never saved. **Rehearse first** runs the same steps with every production step as a dry run. On **Upgrading**, Cancel works until the production swap starts. A failure before the swap restarts Apache and MariaDB and changes nothing. A failure after it (including the after-upgrade site check finding a regression) puts the old install back automatically, unless that option on Ready to upgrade was unticked; then, or if the rollback fails, **Put my old XAMPP back** does it, after confirming again. After a crash mid-upgrade, **Recover** rolls back if production had been swapped and otherwise just restarts the services. **Finished** offers **Close upgrade**, optionally deleting the old install; that confirmation names the backup folder and its `HOW-TO-RESTORE.txt`, since the backup is then the only copy. If the new XAMPP's PHP or MariaDB is out of security support (XAMPP 8.2.12 ships MariaDB 10.4, which ended in June 2024), **Finished** says so and names **Update PHP only** or **Update MariaDB only**. The pre-flight checks warn about the current PHP and MariaDB the same way. **Use the cutover wizard instead** on the test results page hands off to Advanced mode, which carries on from the same session. See [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md).

**Update PHP only** (`ui/src/php-update.ts`) replaces just the `php` folder: Check PHP → Choose a PHP version → Prepare the new PHP → Ready to switch → Switching PHP → Finished. The check is read-only. The version page lists windows.php.net's current build of each line (end-of-life lines, the installed release and older ones can't be chosen) and defaults to the newest build on the current line; another line shows a warning and asks again. An unpinned build is downloaded and checked against both published SHA-256 hashes after confirming. Prepare runs in the work folder and on port 8080 with Cancel, then lists blockers, warnings, `php.ini` settings commented out, DLLs Apache will preload and files carried over. **Ready to switch** has the same authorization as the automatic upgrade (administrator rights for a real install, a reviewed checkbox, the XAMPP folder typed exactly) and the auto-rollback option, on by default. Cancel works until Apache is stopped. **Finished** shows the website's PHP before and after, **Put my old PHP back**, and **Close update** with an opt-in delete of the old folder; after a rollback, closing the update can delete the PHP that failed, and after an interrupted switch only rollback is offered. A build already prepared for this install is offered on the check page. See [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md).

**Local HTTPS** (`ui/src/https.ts`) gives `https://localhost` and local site names a certificate browsers trust: Local HTTPS → Ready to set up HTTPS → HTTPS set up. The first page lists Apache's HTTPS sites and their certificates, the names on offer (local ones ticked; names that could be a real site's aren't), who should trust it (your account, or every account as administrator), and a preview of which HTTPS sites would change and which are left alone. The confirmation is the same as the PHP switch's (administrator rights for a real install, the XAMPP folder typed exactly). If Windows' trust dialog is answered No, **Ask Windows again** retries. When the tool has set one up, the first page shows it with **Remove it**, and applying again renews it. See [LOCAL_HTTPS_PLAN.md](LOCAL_HTTPS_PLAN.md).

**Local domains** (`ui/src/sites.ts`) serves a folder at a name of its own (`http://mysite.test/`): Local domains → Ready to add the site → Site added. The first page lists the sites set up (with Open and Remove) and the add form: a folder (from `htdocs`, typed, or Browse), a domain (suggested as `<folder>.test` until you type your own), and **Also over HTTPS** (uses Local HTTPS's certificate, re-issued to include the name). It checks as you type: what stops it (a name Apache already has, a missing folder) and warnings (a name that could be a real site's, `.local`, WordPress keeping its old address, a `RewriteBase`). The confirmation needs administrator rights (the hosts file) and the XAMPP folder typed exactly. See [LOCAL_DOMAINS_PLAN.md](LOCAL_DOMAINS_PLAN.md).

**Advanced** is the **guided step-by-step flow** (**Paths & settings** → **Discover & audit** → **Migration plan** → **Backup & verify** → **Stage & prepare** → **Isolated test stack** → optional **WordPress rollout** → **Upgrade readiness** → **Upgrade**). Use **Continue** / **Back** to move through steps; progress is remembered in browser storage. On the final step, **Continue** is hidden (use the steps list to go back). Advanced backup/staging options live under **Backup & staging options** on step 1.

**Settings** (from 1.0.0, now a sidebar item titled **Settings**): every field of the shared `AppSettings` struct on one screen, instead of split between Advanced's "Paths & settings" step and its "Upgrade" step. It's an additional view, not a replacement — editing a field here or in its Advanced-flow counterpart keeps both in sync live (`mirrorField` in `ui/src/main.ts`), and **Save settings** on either screen saves the same thing. It also has an **Apply environment overrides on restart** section for `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS`, the two `HTDOCS_RECONCILE_*` limits, and the database password — each relaunches the app with that value applied (never by resetting the app's own already-running environment). `ALLOW_PRODUCTION_WRITES`/`_READS` are deliberately not offered there: see [Production access](../README.md#production-access-cli-vs-gui).

Settings also has an **App** card with one switch, **Check online for new PHP and MariaDB patch releases** (setting `check_patch_releases`, off by default). When on, the app asks windows.php.net and mariadb.org once each time it starts, and the Current stack card on Home names a newer patch on the installed PHP or MariaDB line. It is text only: nothing is downloaded or installed.

**Install as services** (3.5.0) appears on Home when Apache or MariaDB isn't a Windows service. It registers `Apache2.4` and `mysql` the way the XAMPP Control Panel's Service boxes do, with automatic start. It needs administrator rights (Home offers **Restart as administrator**) and refuses before changing anything while Apache or MariaDB runs from the Control Panel, if another program already owns either name, if `httpd -t` fails, or while an update or other work is open. A failed start attempts to remove what that run created; any service Windows cannot delete stays recorded and is named in the error. The services it creates are recorded in `service-setup.json` in the work folder, and **Settings → Danger zone → Remove the services XAMPP Toolbox created** removes only those (Apache and MariaDB are left stopped). The CLI equivalent is `xampp-toolbox services status|install|remove`. Error boxes show the backend's failure text in full; only a frontend script error shows "Something went wrong in the app".

**Run a step out of sequence** (from 1.0.0) is a button in Advanced mode, for a narrower purpose: Advanced mode's Upgrade step (the cutover wizard) is fully self-contained for a normal start-to-finish cutover (unchanged — session setup, authorization, steps list, Run current step, Rollback, all in one place). This separate screen exists only for forcing one named step to run on a session that's ahead of (or behind) it — notably an Automatic upgrade session, whose own preparation phase calls the pre-flight gate directly without first running `HandleCorruptDatabases`/`ReviewServiceRegistrations`. It works against whatever cutover-wizard session already exists at the work root (same `cutover-wizard-session.json`) and never creates or resets one. See [CUTOVER_WIZARD.md § Why a step might need to run out of order](CUTOVER_WIZARD.md#why-a-step-might-need-to-run-out-of-order).

## Production installer

Don't run `npm run tauri:build` on its own for anything you intend to ship — a
build made that way, or copied from a different `CARGO_TARGET_DIR`/worktree
than the published artifacts, has produced an installer that didn't
match the tested binary and got flagged as a virus on a clean machine. Always
build a release via, from the repo root:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-gui-release.ps1
```

See [README.md § Release build procedure](../README.md#release-build-procedure-required)
for the full required steps and verification checks; `build-gui-release.ps1`
runs the full test gate, calls `npm run tauri:build` itself from a single
`target\`, and now also refuses to run from an agent worktree and verifies
the copied artifacts match what was just built before writing
`release-hashes.json`.

Artifacts:

- `target/release/xampp-toolbox-gui.exe` (the Cargo workspace output folder)
- Bundled MSI under `target/release/bundle/msi/` (the NSIS setup exe is no longer built; see the README's antivirus section)

These aren't code-signed, and antivirus products may flag them: ESET's machine-learning detection already quarantines one of this project's test binaries as an "ML/Augur" trojan. See [Antivirus false positives](../README.md#antivirus-false-positives) in the README before sharing a build.

## Architecture

| Layer | Path |
|-------|------|
| UI (Vite + TypeScript) | `ui/` |
| Tauri shell + IPC | `src-tauri/` |
| Migration engine | `src/` (`xampp-toolbox` library) + CLI `xampp-toolbox.exe` |

The work folder is never emptied automatically, and both of its fields (Automatic mode and Settings) say so. From 2.0.16 each backup folder and the Cold DB snapshot can be opened only by SYSTEM, Administrators and the account that made them. What to keep and what to delete when space runs short is in [OPERATOR.md § Freeing space in the work folder](OPERATOR.md#freeing-space-in-the-work-folder).

Settings persist to `{work-root}/xampp-toolbox-ui-settings.json` (MariaDB password is **not** saved). Backup DB filters, skip-file-copy, stage ZIP path, skip-backup-check, service names, promote/htdocs reconcile limits, full cold DB snapshot inventory, and allow-remote health URLs are saved with **Save settings**, and also before an Advanced action if you've edited the form. From 2.0.12, a form nobody has edited isn't saved back. Opening Advanced or Run-a-step reloads the form from the saved settings, so folders the automatic upgrade saved aren't undone by an older copy of the form. Matching `XAMPP_TOOLBOX_*` environment variables override saved values when set at launch. All of the same fields are also reachable from **Settings** (see above).

IPC commands (Rust → UI):

| Area | Commands |
|------|----------|
| Settings | `get_settings`, `set_settings`, `get_operator_settings_status`, `pick_folder`, `pick_zip_file`, `list_xampp_services` |
| Jobs and work-folder state | `cancel_job`, `recovery_records` (open records found from the work folder alone, for the launch prompt), `work_root_lock_status`, `break_work_root_lock_cmd` (removes a lock only when its process is gone), `take_elevated_relaunch_notice` |
| Discover | `detect_install`, `run_audit_cmd`, `run_discover_and_audit_cmd`, `run_plan_cmd`, `list_phases`, `run_port_check` |
| Backup & stage | `run_backup_cmd` (its result names the backup's `HOW-TO-RESTORE.txt`), `open_backup_folder` (opens a backup folder inside the work folder in Explorer; refuses anything else), `run_latest_backup_path`, `run_verify_cmd`, `run_stage_cmd`, `run_prepare_cmd`, `run_config_package`, `run_service_backup` |
| Releases | `list_known_releases` (pinned, offline), `list_available_releases_online` (live SourceForge list), `pin_release_cmd` (download + verify + trust a version) |
| Test stack | `run_isolate_cmd`, `run_validate_cmd`, `run_db_init_cmd`, `run_db_start_cmd`, `run_db_stop_cmd`, `run_db_import_cmd`, `run_apache_smoke_cmd` |
| WordPress | `run_wordpress_scan`, `run_wordpress_init_catalog`, `run_wordpress_readiness`, `run_wordpress_configure_db`, `run_wordpress_prepare_http` |
| Cutover | `run_rehearsal_cmd`, `run_cutover_gates`, `run_cutover_plan`, `cutover_automation_policy_cmd` (why one-shot cutover is not offered) |
| Services setup | `service_setup_status`, `service_setup_install`, `service_setup_remove` |
| Cutover wizard | `cutover_wizard_start`, `cutover_wizard_get_session`, `cutover_wizard_list_steps`, `cutover_wizard_run_current`, `cutover_wizard_run_step_forced` (runs a named step regardless of `current_step` — the "View/run a step out of sequence" tool), `cutover_wizard_rollback_production`, `cutover_wizard_write_profile`, `cutover_wizard_authorize`, `cutover_wizard_revoke_authorization`, `cutover_wizard_authorization_status`, `cutover_wizard_repair_candidates`, `cutover_wizard_stage_corrupt_db_actions`, `cutover_wizard_list_service_registrations`, `cutover_wizard_confirm_service_registrations`, `cutover_wizard_check_repair_target`, `cutover_wizard_get_health_probe_urls`, `cutover_wizard_set_health_probe_urls`, `cutover_wizard_acknowledge_weak_baseline`, `cutover_wizard_carry_apply`, `suggest_rollback_path` — see [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md). CLI: `cutover wizard …` |
| PHP-only update | `php_check` (read-only check; writes `reports/php-check.json`), `php_security_note` (one-line warning for the mode chooser), `php_update_status` (open switch journal, test instance or not, builds ready to switch), `php_list_versions` (online current builds plus pinned ones), `php_pin_release` (job), `php_prepare` (job, cancellable; writes `reports/php-prepare.json`), `php_switch` (job; typed XAMPP folder, auto-rollback flag; cancellable until Apache is stopped), `php_rollback` (job; typed folder), `php_finalize` (job; optional delete), `php_extension_reconcile`, `php_extension_apply`, `php_extension_repair` (the **Check PHP extensions** panel) (`src-tauri/src/php_update_commands.rs`). See [PHP_ONLY_MODE_PLAN.md](PHP_ONLY_MODE_PLAN.md). |
| MariaDB-only update | `mariadb_check`, `mariadb_status`, `mariadb_list_releases`, `mariadb_pin_release`, `mariadb_prepare`, `mariadb_prepared`, `mariadb_switch`, `mariadb_failed_exports`, `mariadb_check_repair_target`, `mariadb_resolve_failed_exports`, `mariadb_tablespace_plan`, `mariadb_tablespace_repair`, `mariadb_tablespace_recover`, `mariadb_rollback`, `mariadb_finalize` (`src-tauri/src/mariadb_update_commands.rs`). See [MARIADB_ONLY_MODE_PLAN.md](MARIADB_ONLY_MODE_PLAN.md). |
| phpMyAdmin update | `phpmyadmin_check`, `phpmyadmin_list_releases`, `phpmyadmin_pin_release`, `phpmyadmin_download`, `phpmyadmin_prepare`, `component_versions`, `phpmyadmin_web_check`, `phpmyadmin_storage_check`, `phpmyadmin_status`, `phpmyadmin_schema_review`, `phpmyadmin_validate`, `phpmyadmin_switch`, `phpmyadmin_rollback`, `phpmyadmin_finalize`, `phpmyadmin_create_missing_tables`, `phpmyadmin_repair_storage`, `phpmyadmin_recover_storage`, `phpmyadmin_storage_repair_plan`, `phpmyadmin_storage_repair_status` (`src-tauri/src/phpmyadmin_update_commands.rs`). See [PHPMYADMIN_UPDATE_GUIDE.md](PHPMYADMIN_UPDATE_GUIDE.md). |
| Servers | `servers_snapshot` (read-only inventory), `servers_action` (job with root, module and action; optional transient MariaDB password) |
| Getting data back after a rollback | `recovery_copy_overview`, `recovery_copy_start`, `recovery_copy_export`, `recovery_copy_stop`, `recovery_copy_remove`, `recovery_copy_open_export` (`src-tauri/src/recovery_copy_commands.rs`). See [OPERATOR.md](OPERATOR.md). |
| Diagnostics and about | `app_version`, `current_stack` (the footer's installed versions), `diagnostic_status`, `diagnostic_event`, `open_diagnostic_folder`, `open_third_party_notices`, `check_for_update` (`src-tauri/src/diagnostic_commands.rs`). See [DIAGNOSTICS.md](DIAGNOSTICS.md). |
| Local HTTPS | `https_status` (HTTPS sites, certificates, names, what's set up; reads only), `https_plan` (which sites the names would change), `https_apply` (job; names, trust scope, typed folder), `https_trust` (job; scope), `https_remove` (job; typed folder), `https_recover_configuration` (restores an interrupted change) (`src-tauri/src/https_commands.rs`). See [LOCAL_HTTPS_PLAN.md](LOCAL_HTTPS_PLAN.md). |
| Local domains | `sites_status` (sites set up, `htdocs` folders, ports; reads only), `sites_check` (what adding would mean; reads only), `sites_add` (job; domain, folder, HTTPS, trust scope, typed folder), `sites_remove` (job; domain, typed folder) (`src-tauri/src/sites_commands.rs`). See [LOCAL_DOMAINS_PLAN.md](LOCAL_DOMAINS_PLAN.md). |
| Elevation | `get_elevation_status`, `relaunch_elevated` (UAC prompt; the current window closes once the elevated one launches), `relaunch_with_env_settings` (relaunches with `XAMPP_TOOLBOX_ALLOW_REMOTE_HEALTH_URLS`/`HTDOCS_RECONCILE_*` overrides applied, optionally elevated), `relaunch_with_db_password` (relaunches with the database password set in the child process's environment only, never on its command line; never elevated) |
| Automatic upgrade | `autopilot_suggest_inputs`, `autopilot_validate_inputs`, `autopilot_run_folder_mismatch`, `autopilot_return_to_run_folder`, `autopilot_list_databases`, `autopilot_list_wordpress_sites`, `autopilot_preflight`, `autopilot_list_tasks`, `autopilot_get_run`, `autopilot_start_prepare`, `autopilot_resume`, `autopilot_failed_exports`, `autopilot_check_repair_target`, `autopilot_resolve_failed_exports`, `autopilot_start_test_site`, `autopilot_continue_after_tests`, `autopilot_config_differences`, `autopilot_carry_plan`, `autopilot_carry_apply`, `autopilot_list_cutover_tasks`, `autopilot_rehearse_cutover`, `autopilot_upgrade`, `autopilot_recover`, `autopilot_accept_site_regressions`, `autopilot_support_notes` (Finished page: out-of-support PHP or MariaDB now installed, naming the mode that fixes it), `autopilot_finalize_notice` (what deleting the old install would also delete, and the backup folder to restore from), `autopilot_finalize` (`src-tauri/src/autopilot_commands.rs`). Starting a run saves its folders and version as the app settings, so Advanced mode and the next launch work on the same install. |

**Current stack** lists detected component versions and support notes. **Components** offers Tomcat check, preparation, switch and rollback; a FileZilla migration guide; Mercury power controls; and Mailpit setup and Start/Stop. Administrator rights are required when a service or scheduled task must change. Automatic and Advanced full-upgrade review offer an initially unchecked Mailpit messages choice; stop Mailpit before applying it. An out-of-date review can be rebuilt without messages.

Backup, stage, DB import, Apache smoke, release pin, and cutover wizard steps run on background threads so the window stays responsive. Backup, stage, pin, and wizard steps also report progress (`job-progress` events) under the status line, with elapsed time and a **Cancel** button (`cancel_job`). Cancel stops at the next safe point: between database dumps, mid-copy (robocopy and mysqldump are killed), or mid-download/extract. A cancelled backup removes its own partial folder, a cancelled stage removes its partial extraction, and downloads go to a `.part` file that's renamed only once complete. Work past Promote's point of no return, and the whole Rollback step, ignore cancel. WordPress configure/prepare default to **preview** unless you check **Apply changes**. Automated production cutover execute remains CLI-blocked.

**Staged version** is a dropdown, not free text: it loads from the locally pinned list (`known-releases.json` under work-root) on startup, **Refresh online** repopulates it from the live SourceForge feed and labels anything not yet pinned, and **Pin selected** downloads that version, verifies its hash, and (after a confirmation dialog) trusts it for `stage` — same flow as the CLI's `release pin <version> --approve`.

Build anything you'll install or publish only with `scripts\build-gui-release.ps1`, as [CLAUDE.md](../CLAUDE.md) and the [README's release build procedure](../README.md#release-build-procedure-required) require: it runs the test gate and builds the desktop exe, MSI, CLI and Inno setup exe from one `target\`. For a quick local GUI build, `npm run tauri:build` works (its `beforeBuildCommand` reruns `npm run build`, which regenerates `dist/` from `ui/src`), but don't ship its output. `installer/build-release.ps1` only builds and copies the CLI binary; it doesn't touch `dist/`.

## Visible progress and results

From 0.10.7, Automatic upgrade, PHP update, Local HTTPS, Local domains and
Advanced use a progress panel fixed inside the viewport, matching phpMyAdmin.
Activity stays visible while scrolling to actions. Existing cancellation rules
still apply: HTTPS/domains do not gain Cancel, and protected switch phases keep
it unavailable. Advanced shows activity immediately, offers Cancel once worker
progress begins, and focuses the completed result if the current step has not
changed. Other guided modes retain their existing result focus.

phpMyAdmin storage findings can expand **Database error codes by table**.
These are numeric codes from the SELECT checks, associated with release table
names. A failed storage check still prevents validation.

## Repair storage access

From 0.10.9, a successful repair hands off to the remaining storage-schema review
when release SQL differs. The GUI displays both verified release definitions and
focuses the review. Permission repair does not automatically acknowledge schema
compatibility. A validation preflight requests any missing acknowledgement before
starting runtime checks or clearing the login password.
`phpmyadmin_schema_review` is a read-only job; it performs no database queries.

The phpMyAdmin GUI also provides **Repair storage access** (0.10.8): root
authentication, exact-folder confirmation and scoped-grant approval perform the
permission fix and storage recheck inside the app. Separate offline approval
enables a verified full data backup, targeted Aria privilege-table recovery and
database restart. Interrupted recovery reopens at launch. See the
[storage recovery guide](PHPMYADMIN_UPDATE_GUIDE.md#repair-storage-access-in-the-app-0108).

IPC commands: `phpmyadmin_storage_repair_plan` (credential-free preview),
`phpmyadmin_repair_storage` (approved job), and
`phpmyadmin_storage_repair_status` (compact recovery state).

## CLI still available

```powershell
cargo build --release -p xampp-toolbox
.\target\release\xampp-toolbox.exe --help
```
