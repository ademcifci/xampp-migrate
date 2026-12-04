# Guided cutover wizard

From 2.0.19, the content review also counts files only the current install has
inside program folders, including PEAR packages/registry entries, Perl modules
and helper DLLs. These require a Carry or Leave decision before Automatic mode
can continue. Old binaries need a build compatible with the new component;
the tool refuses to carry those binaries automatically. Review Leave items in
the finalize confirmation before deleting the retained install.

Apache access-control directives are carried as a complete set within their
block: carrying `Require local` replaces the stock grant instead of adding to it.
Local-only sites also enforce the restriction after `.htaccess` authorization;
folders containing `[` or `]` must be renamed before adding a local site.

Requires a **standard Windows XAMPP** install with Apache and MariaDB registered as Windows services. An unpacked (.zip/.7z) XAMPP on a fixed NTFS drive is supported only once registered through **Install as services**; true portable use (USB stick) is not supported.

The cutover wizard runs **one step at a time** from the desktop app. It persists progress in:

`{work-root}/cutover-wizard-session.json`

Assembly options: `{work-root}/cutover-wizard/assembly-profile.json` (use **Write default assembly profile** in the UI).

## Safety: production XAMPP is not modified by default

| Layer | Default |
|-------|---------|
| **Writes** (stop services, tree swap, rollback) | **Dry run** unless settings **Allow production cutover** + env `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1`, or (GUI only) **Authorize production changes** |
| **Reads** (cold `mysql/data` copy, `httpd -t`) | **Dry run** unless **Allow reading production paths** + optional env `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1`, or (GUI only) **Authorize production changes** |
| **Work root only** | Gates, plans, service backup, staged promotion preview, assembly htdocs overlay |

**Authorize production changes (GUI):** the in-app alternative to the env var. It requires the app to be running as administrator (the Upgrade step offers **Restart as administrator**) and the production XAMPP path typed exactly (case, slash style, and a trailing slash don't matter). It grants writes and reads for the **current session only**: it's bound to that session's production root, rollback root, and creation time, it's never saved, and it's cleared when the app closes or the session is reset. The CLI doesn't have this path; it keeps the env var.

**Administrator rights:** live Stop/Start production services, and Promote with preserved ACLs, refuse up front when the process isn't elevated. Promote checks this before renaming production.

Cold snapshot copies **to** `work-root/mysql-data-recovery/` (satisfies gate marker `ibdata1`). It **reads** the live datadir; stop MariaDB first (port 3306 free).

## Steps (in order)

1. Initialize session  
2. **Review service registrations** — lists every Windows service registration whose path references the production root and either auto-confirms the common case (exactly 2 matches) or requires you to confirm which are expected; anything left unconfirmed is named in the step's summary rather than silently assumed correct. Informational only (nothing is changed) — see [Corrupt databases and service registrations](#corrupt-databases-and-service-registrations).  
3. **Handle corrupt databases** — a no-op when the latest backup has no database whose export failed with damaged tables (mysqldump error 1932) or tables needing a rebuild (error 1707). Otherwise lets you rebuild, repair or exclude each affected database, then reruns the backup. See [below](#corrupt-databases-and-service-registrations).  
4. Run cutover gates — **pre-flight** scope: everything except the cold DB snapshot (which can only be taken once production is stopped, and which Promote requires). `NO_GO` fails the step and the wizard stays on it. The CLI `cutover gates` and the GUI readiness tab still run the full set.  
5. Write cutover plan JSON  
6. Backup Windows service configs  
7. Stop isolated test MariaDB  
8. **Assembly preview** — staged tree → `cutover-wizard/promotion-preview/`, then writes production configs into the preview (from the pristine pre-isolate copies when available, with every `test isolate` edit reversed: ports back to 80/3306, paths rooted at production, SSL/vhosts Includes re-enabled); optional htdocs overlay from latest backup per profile. Fails if any config still carries test-stack settings or work-folder paths. Promote re-runs the same check before touching production.  
9. **Review config differences** — confirms you've read `cutover-wizard/config-differences.json`, which Assembly preview writes. Production's `httpd-vhosts.conf` is carried over into the preview as-is. Everything else gets the new version's defaults, so the report lists settings only your current install has (not carried over), changed values, new defaults (for `php.ini`, `my.ini`, and the Apache confs), and files under `apache/conf` (certificates, extra confs) that would be left behind. Promote requires this step to have run after the latest Assembly preview.  
    The report is **recomputed from the current preview** whenever the automatic-upgrade results screen opens and just before the automatic upgrade checks it, so a report saved by an older build never outlives the comparison rules. Paths are compared after folding both `D:\xampp`-style roots and XAMPP's stock `"/xampp/..."` form to the same placeholder. Stock vendor content (Tomcat's bundled apps, phpMyAdmin's `vendor`/`libraries`, installer files such as `uninstall.exe` and `xampp-control.ini`) is not counted as lost; installer files and vendor settings files the new version changed appear in the review-only list. Your own content outside `htdocs` (a custom Tomcat webapp, `projects/`, loose files at the top level) is counted and makes the automatic upgrade refuse. The GUI groups the result: settings missing from the new files, your own files not copied, files the new install replaces, files that couldn't be compared, then the review-only list.  
10. **Capture health baseline** — while production is still live: HTTP status of `http://localhost/` and each site folder in htdocs (redirects recorded, not followed), plus a MariaDB handshake on 3306 (no credentials). Saved to `cutover-wizard/health-baseline.json`, which records the session that captured it and when. Read-only. Refused once Promote has changed production, and while production's services are stopped for the upgrade: a baseline taken then would describe the new install or sites that are down.
11. Stop production services (dry run by default). Before stopping, it refuses unless Capture health baseline ran live in this session (a dry run or skip doesn't count) and its file belongs to this session, the config review is current (run after the latest Assembly preview), and the rollback folder doesn't exist yet. Promote would refuse the last two with the sites already down.
12. **Cold DB snapshot** → `mysql-data-recovery` (runs after production services stop, since MariaDB must be stopped first)  
13. Promote tree (dry run by default). Refuses unless Assembly preview completed in this session, and refuses if the latest Cold DB snapshot attempt failed (a failed or cancelled copy can leave a partial snapshot that still contains `ibdata1`). Resyncs htdocs from the now-quiesced production tree, swaps production for the preview, then restores `mysql/data` from the cold snapshot. Before the swap it checks again that production's configs and carried files haven't changed since Assembly preview (an edit made while the services were stopped would otherwise be left only in the rollback folder). Copies use robocopy `/COPY:DAT` (data/attributes/timestamps only, not ACLs) by default — any custom NTFS permissions on folders under the old production tree (e.g. write access a PHP app needs on an uploads/cache directory) are **not** preserved unless `cutover wizard start --preserve-acls` was used to start the session, which switches the htdocs-resync and preview-to-production copies to `/COPY:DATSO` (also preserves ACLs/ownership). That requires running elevated; without it, robocopy reports per-file failures for the ACL/owner writes, which the wizard's existing partial-copy check (`require_robocopy_integrity`) then correctly blocks on rather than silently promoting with an incomplete copy. CLI: `cutover wizard start --preserve-acls`. GUI: the "Preserve NTFS ACLs/ownership on promote" checkbox on the Cutover wizard tab, set before clicking Start / reset session.
14. Validate production: `httpd -t`, plus a check that the live configs point at the production root and ports, not the test stack or work folder (dry run until reads enabled)  
15. Start production services (dry run by default)  
16. **Post-cutover health check** — rechecks the baseline's URLs and MariaDB, retrying while services warm up. Anything that answered 2xx/3xx before and doesn't now, a page that loaded cleanly and now shows a PHP fatal or parse error (even with HTTP 200), or MariaDB going from responding to not, fails the step (details in [HEALTH_CHECKS.md](HEALTH_CHECKS.md)); consider **Rollback production**. It uses only a baseline captured by this session before the last stop; a baseline from another session, one saved by an older version (no session recorded), or one captured after the stop is refused, since it can't show what the upgrade broke. After a promote it refuses until Start production services has run live since the promote. Skipped when no promote happened and Start production services didn't run live in this session.
17. Complete — accepts the upgrade. After it, **Rollback production** refuses (as it does once an automatic upgrade is finalized): putting the old tree back would restore `mysql\data` from cutover day and silently undo every change made since.  

**Rollback production** is not part of the automatic forward sequence — it must be invoked explicitly (CLI `--step rollback_production`, or the dedicated confirm-gated button in the GUI), never auto-run as "the next step" after a successful cutover. See [Rollback](#rollback) below.

## Corrupt databases and service registrations

**Review service registrations** and **Handle corrupt databases** run before the pre-flight gates so that whatever they produce — a fresh backup, a confirmed list of expected services — is what the gates and Promote actually see. Neither one changes the gates' own pass/fail logic.

**Handle corrupt databases** addresses two export failures that otherwise fail the "Backup verify" gate outright with no way through it: mysqldump error 1932 ("table doesn't exist in engine"), real MyISAM/InnoDB-level corruption, and error 1707 ("Table rebuild required"), tables an older server wrote in a format this one won't export (data intact). GUI: the step shows each affected database, with its kind, and a per-database choice that fits the kind:

- **Rebuild** (1707 only; listed first and recommended) — lists every table needing a rebuild with a read-only `CHECK TABLE … FOR UPGRADE`, checks the data drive has room for a copy of them plus a margin, then runs `ALTER TABLE … FORCE` on each, one at a time, stopping at the first failure. Keeps the data. Same server-identity check as Repair, made again just before the first `ALTER`.
- **Repair** (1932, 1195 and crashed MyISAM/Aria tables) — runs `CHECK TABLE` on production, and if a table is wrong keeps a copy of the database's files in the work folder (`mariadb-repair-copies\`), sends `REPAIR TABLE` for each failing table and checks them again; only that second check decides whether it worked. A rebuild keeps the same kind of copy before its first `ALTER`. The copy restores MyISAM and Aria tables table by table; InnoDB files are kept separately in `innodb-do-not-restore\` and are never copied back. This usually fixes MyISAM/Aria corruption (and can leave out rows it can't read); it often **cannot** fix the InnoDB dictionary-mismatch case (which normally needs `DISCARD`/`IMPORT TABLESPACE` or a known-good source).
- **Exclude** — leaves that database out of the backup with an explicit, confirmed exclusion. This makes the backup count as a full-install backup for the gate/Promote (`BackupScope::FullExceptConfirmedCorrupt` in `manifest.rs`) even though it's missing that one database — but it does **not** exclude the database from the live upgrade itself, which still touches the whole data directory. If the upgrade damages an excluded database further, there is no backup to recover it from.
- **Leave failing** — do nothing; the database stays an ordinary "Backup verify" failure for next time.

After acting on the selections, the step always reruns a full backup + verify, whether or not everything was fixed.

**Which databases are offered.** Only databases whose export itself failed at backup time are candidates, with one of these:

- mysqldump error 1932 (or "doesn't exist in engine"), or 1195 (`fix: repair`);
- a MyISAM/Aria table marked as crashed: 1194, 1034, or engine error 126/127/134/145 (`fix: crashed`; Repair applies and normally works);
- error 1707 or "Table rebuild required" (`fix: rebuild`).

`corrupt-db-candidates` reports each one's `fix`. A size or hash mismatch in an export file, or digits `1932`/`1707` in a size, hash, path or database name, is not a diagnosis and offers nothing. A choice that doesn't fit its database's kind (Repair for 1707, Rebuild for a damaged or crashed table) stops the step before anything runs.

**Repair checks which server it will reach.** `mysqlcheck` connects to whatever answers on the install's configured MariaDB port, so before launching it the tool checks that server is this install's: the listening process must run from this install's `mysql` folder, and the server must itself report this install's data folder and port (read on one connection, with the listener re-read afterwards). Results:

- **Verified**: repair proceeds.
- **Mismatch** (another program, data folder or port answers): repair is refused and nothing is sent. This cannot be overridden.
- **Unverifiable** (no listener found, several listeners, program or metadata unreadable, listener changed during the check): repair is refused unless you override it. In the GUI, Run asks "Repair anyway" before staging; in the CLI pass `--allow-unverified-server` to `stage-corrupt-db-actions`. Overrides are logged (`repair_unverified_server_allowed`).

A short window remains between the final check and the client's own connection, because `mysqlcheck` cannot assert the server's identity on its own connection.

CLI:

```powershell
xampp-toolbox cutover wizard corrupt-db-candidates --work-root $work
xampp-toolbox cutover wizard stage-corrupt-db-actions --work-root $work --repair dbone --rebuild joomla15 --exclude dbtwo --leave-failing dbthree
xampp-toolbox cutover wizard run --work-root $work --step handle_corrupt_databases --force-step

xampp-toolbox cutover wizard service-registrations --work-root $work
xampp-toolbox cutover wizard confirm-service-registrations --work-root $work --confirmed Apache2.4 --confirmed mysql
xampp-toolbox cutover wizard run --work-root $work --step review_service_registrations --force-step
```

### Running a step out of its normal order

A session advanced by a different flow — notably **Automatic upgrade**, whose own preparation phase calls `WizardStepId::RunGates` directly without first running these two steps — can reach the pre-flight gate with its `current_step` sitting somewhere other than `handle_corrupt_databases`/`review_service_registrations`. The CLI's `--step <name> --force-step` (shown above) runs that one named step regardless of the session's current step, without resetting anything else about the session. **Do not start a new session to work around this** (`cutover wizard start` / the GUI's "Start a session" archives the existing session and resets it to `Initialize`, which would desync a flow — like Automatic upgrade — that is still tracking its own progress against the old one).

GUI: Advanced mode's Upgrade step (the cutover wizard) is fully self-contained for a normal, start-to-finish cutover — session setup, authorization, the steps list, **Run current step**, Rollback — exactly as before. **Run current step** sends the step whose confirmation you just answered, and the app refuses ("nothing was run") if the session has moved to another step since, for example after a double-click on a quick step. Before 2.0.12 a second click could run the next step (even **Complete**) without its own confirmation. For a session that needs one step run *out of its normal order* (see below), use the separate **Run a step out of sequence** screen (a mode card on the picker) instead: pick any step from its **Step to run** selector, review/edit whatever panel it shows, then click **Run (forced)**. It never creates or resets a session — it acts on whatever session already exists at the work root — and production writes still need authorizing in Advanced mode first if the step needs to run live (a **Go to Advanced mode to authorize** button is right there if it isn't).

**If a step fails with a MariaDB "Access denied" error** (e.g. rerunning the backup inside `HandleCorruptDatabases`) — type the MariaDB root password into Advanced mode's **MariaDB root password** field (Paths & settings step) before running the step; both the Advanced "Run current step"/"Rollback production" buttons and the "Run a step out of sequence" screen's "Run (forced)" button read from that one field (it's never saved to disk). The CLI uses `XAMPP_TOOLBOX_DB_PASSWORD` instead.

**If "Results" says "Dry run only, nothing was changed"** — even after selecting Repair/Exclude and clicking Run — the session isn't authorized for production writes yet, so nothing was actually attempted. A warning banner appears directly above the Run button whenever this is the case, before you even click it (on both screens). Authorizing needs the app running as administrator and the production XAMPP folder typed exactly; it's cleared by restarting as administrator, resetting the session (**Start / reset session**), or closing the app, so re-check it if a step that previously ran live starts dry-running again.

### Why a step might need to run out of order

Automatic upgrade's own preparation phase calls the pre-flight gate check directly, without first running `ReviewServiceRegistrations`/`HandleCorruptDatabases` — so a session it created can reach the gate with those two steps never having run. The **Run a step out of sequence** screen exists for exactly this: pick the step by name there and run it against that same session, then switch back to Automatic upgrade and resume. **Don't use Advanced mode's "Start / reset session" to work around this** — it archives and resets the existing session back to `Initialize`, which desyncs Automatic upgrade's own progress tracking (same session file, different progress record).

## Assembly profile

```json
{
  "overlay_htdocs_from_latest_backup": true
}
```

When true, assembly preview overlays `backups/<latest>/files/htdocs` onto the promotion preview after copying staged XAMPP.

## Rollback

Rollback runs only if `promote_live_completed` is true in the session (set after a **live** promote step). It moves the current production tree aside under `cutover-wizard/displaced-promoted-*` and renames `rollback_root` back to production. If the file swap succeeds but Apache/MySQL cannot be confirmed running afterward, the step **fails** (files are already restored — start services manually, then verify the site).

Rollback refuses once the upgrade has been accepted (wizard **Complete**, or **Finalize** on the automatic upgrade's last page). Before its renames it stops only for a `mysqld.exe` running from the install or the rollback folder; an unrelated MariaDB elsewhere, or the work folder's test copy, doesn't block it.

## CLI

```powershell
xampp-toolbox cutover wizard list-steps --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard start --work-root D:\xampp-toolbox-work --xampp-root D:\xampp
xampp-toolbox cutover wizard write-profile --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard run --work-root D:\xampp-toolbox-work
xampp-toolbox cutover wizard run --work-root D:\xampp-toolbox-work --step run_gates
xampp-toolbox cutover wizard status --work-root D:\xampp-toolbox-work
```

Pass `--allow-production-reads` / `--allow-production-cutover` on `start` and `run` when you intend live steps (still requires env vars for actual reads/writes). Or use `scripts\wizard.ps1 -CutoverWizard`.

`start` requires `--xampp-root`: a session is never bound to an auto-detected install. `run --allow-production-cutover` also requires the session's folder typed again with `--confirm-root D:\xampp`, and refuses a `--xampp-root` that names a different install than the session's.

## Certificate references (Assembly preview)

Assembly preview refuses when a carried Apache config names an `SSLCertificateFile`, `SSLCertificateKeyFile`, `SSLCertificateChainFile` or `SSLCACertificateFile` that will not exist after the swap (for example a hand-made `apache/ssl/localhost/server.crt` that nothing carries over). Paths under the production root and the stock `/xampp/...` form are looked up in the preview, relative paths against `apache`, and other absolute paths as written. This tool's own certificate files (`apache/conf/xampp-toolbox-https/`) are carried and pass. Fix by moving the files into the install, or set up Local HTTPS again, then run Assembly preview again.

## Carrying settings and files forward

The promoted install is the new vendor tree plus a few things carried from production. Everything else production has
(extensions you enabled, an `Alias` for one of your sites, a character set in `my.ini`, a certificate folder, `php7/`)
would be left only in the rollback folder. Instead of refusing, the automatic upgrade (page "Test results") and the
wizard (the box above the steps once Assembly preview has run) list each of those items and ask for one decision:

- **Carry into the new install.** A setting is merged into the new file (an extension the new PHP has is switched on where
  the new `php.ini` has it commented out; an Apache directive the new file has commented out is switched on in place;
  a block such as a virtual host is added, and the files it names, such as its certificate, are carried with it). A
  file or folder is copied in as it is now.
- **Leave it, I'll handle it myself.** The upgrade may go ahead; the item stays in the rollback folder.

Choices are saved in `cutover-wizard\carry-decisions.json` and applied every time the preview is built, so the same
choices show in both modes. "Apply my choices" rebuilds the preview; the automatic upgrade's Next button stays off until
every item has a choice, and the upgrade itself refuses (before stopping anything) while any item is undecided.

What is never carried, and why (the item is listed with its reason, and only "leave" is possible):

| Item | Reason |
| --- | --- |
| `php\ext\*`, `apache\modules\*` from the old install | Program files of the old version; get the build that matches the new one. |
| An extension whose DLL the new PHP doesn't have | It would fail to load. |
| A `LoadFile`/`LoadModule`/`Include`/certificate line naming a file the new install won't have (and that isn't being carried) | Apache wouldn't start. |
| MariaDB options outside a list of well-known ones (character set, collation, `max_allowed_packet`, buffer sizes, `sql_mode`, ...) | A newer server stops starting on an option it doesn't know; add those by hand after the upgrade. |
| A Windows file or folder that is, or contains, a link or junction | Links aren't copied. |
| An Apache file whose structure can't be read (an unclosed block) | Check it by hand. |

Nothing in production is changed by any of this; carrying only changes the preview in the work folder. Choices can't be
changed after the new install is swapped in.

**Upgrade page option, "If my sites can't be checked automatically".** Before it stops anything, the automatic upgrade
captures a baseline (do your sites and MariaDB answer?). When it can't confirm them, list the addresses that must answer
afterwards and tick the box: the baseline is then acknowledged for you, as Advanced mode's "Accept weak baseline" does.
A baseline where nothing answered at all (sites and MariaDB) is still refused.
