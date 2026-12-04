# Migration safety and compatibility

## Backups

New backups use manifest version 2. SQL exports include database creation SQL and the source database's character set/collation. File backups include a SHA-256 inventory. Verification checks the inventory as well as successful SQL exports; file counts alone no longer establish integrity. Each time the manifest is saved, `HOW-TO-RESTORE.txt` is rewritten beside it from the manifest: manual restore steps for that backup (there is no restore command; see [OPERATOR.md](OPERATOR.md), "Restoring a standalone backup by hand").

Older backups remain on disk and their manifests remain readable. A backup without a file inventory cannot satisfy file-integrity verification. Legacy SQL exports without schema creation metadata cannot be imported automatically into a fresh isolated server. Create a fresh backup for automatic migration rather than modifying an old manifest or manufacturing an inventory to make it pass.

The partial-export option permits continuing with successfully exported databases. It does not permit corrupted files, a missing manifest, or failed integrity checks. Production database discovery and exports use the same explicit server endpoint and in-memory credential. Configuration includes that prevent unambiguous endpoint selection require manual review.

A failed export is classified from the error the dump recorded, never from a later verification result:

- **Error 1707, "Table rebuild required"**: tables written by an older server in a format this one won't export. The data is intact. **Rebuild** runs `ALTER TABLE … FORCE` on each table the server lists. That is the fix the server names, and it keeps the data. Before the first change it lists every table needing a rebuild (read-only `CHECK TABLE … FOR UPGRADE`, since the dump stops at the first bad table). It then refuses unless the data drive has room for a copy of all of them plus a margin (10%, at least 64 MB). Before the first `ALTER` it keeps a copy of the database's files (see below). Tables are rebuilt one at a time, with a cancel honoured between tables, and the first failure stops the rebuild. The report names what was rebuilt, what failed, what wasn't reached, and what a check afterwards still finds. Leaving the database out of the backup is offered only second: one safe command would make it backable.
- **A MyISAM or Aria table marked as crashed**: error 1194 ("marked as crashed and should be repaired"), 1034 ("Index for table … is corrupt" / "Incorrect key file"), or engine error 126, 127, 134 or 145 inside error 1030. This usually follows an unclean MariaDB shutdown. **Repair** usually fixes it, but rewrites the table from the rows that can be read and can leave out the rest, and the screen says so.
- **Error 1932, "doesn't exist in engine"**, or **1195**, a crashed table whose automatic repair already failed: **Repair** is offered too, but is best-effort. It often can't fix InnoDB dictionary damage, and a failed repair may fail again.
- **Anything else** (disk space, credentials, …) has to be fixed at its cause. Neither action, nor exclusion, is accepted for it. Three of these get a plain-words explanation in place of the raw error, which stays available:
  - 1286 "Unknown storage engine": turn the engine on, or convert or drop the table.
  - 2013 "Lost connection" mid-export: the server stopped, often because a table crashed it; check its error log.
  - 1615 "Prepared statement needs to be re-prepared": temporary; trying again usually works.

Rebuild and repair change the live database. Both need administrator rights, the XAMPP folder typed to confirm, and the same server-identity check (rebuild checks again just before its first `ALTER`). Each choice is checked against its database's kind before anything runs: a repair of a 1707 table or a rebuild of a 1932 one is refused, with nothing applied. SQL goes to the client on standard input, never on its command line, so accented database and table names reach the server intact. That holds for the rebuild, the repair and the tablespace repair alike.

A repair is a `CHECK TABLE` of every table, then, only if one is wrong, a safety copy, `REPAIR TABLE` for each failing table, and a second `CHECK TABLE` of those. The result is read from that second check, never from `REPAIR TABLE`'s own reply (InnoDB answers `OK` while repairing nothing). A check that stops part-way (a lost connection, no answer for some tables) is an error, never "nothing needs repairing". A database whose tables all check OK is left alone and nothing is copied.

**Safety copy.** A repair can drop rows it can't read, and a stop in the middle of a rebuild's `ALTER TABLE` can leave orphaned `#sql-*` files, so before either the toolbox copies the database's files to `mariadb-repair-copies\<folder>-<time>-<id>\` in the work folder, with a `COPY-INFO.txt` that says how to put back what can be put back.
- The copy is taken under `FLUSH TABLES WITH READ LOCK`, held on one connection, so MyISAM and Aria files are consistent on disk. The lock is server-wide, because a crashed table may not open and a per-table lock would fail on exactly those tables. **Database writes pause until the copy finishes**, which is bounded by one database's size. It is released as soon as the files are copied, and can't outlive the operation.
- Files are sorted per table from their names. MyISAM and Aria tables (`.frm`, `.MYD`, `.MYI`, `.MAD`, `.MAI`, partitions) stay in the copy's root, and `COPY-INFO.txt` lists each table's files so just those can be copied back into `mysql\data\<folder>\` while MariaDB is stopped; it never says to move the whole folder aside. Tables with `.ibd`, `.isl` or `.cfg` files (InnoDB) go in `innodb-do-not-restore\` and are never copied back: a file copied while the server runs doesn't match its logs, and putting it back can corrupt this and other tables. They're kept for specialist recovery only. A table stored outside the data folder (`.isl`) has only its pointer in the copy. A copy with no MyISAM or Aria table says it can't put anything back, and reports say so.
- It is refused, with nothing changed, when the work folder's drive lacks room (the files plus 10%, at least 64 MB), when the folder holds a subfolder or link, or when the lock or a copy fails.

## Isolated databases and sites

The disposable database uses a generated administration credential distinct from the production password. Windows DPAPI protects that credential for the Windows account that initialized the test database. It is stored separately from run/session JSON; production passwords remain session-only. Restarting elevated under the same account is supported. If another account cannot decrypt the disposable credential, rebuild the isolated database using the owning account; do not change production accounts.

Test processes are tracked by executable/config location and process creation time, not just PID. Old PID-only tracking cannot authorize shutting down a live process. Stop a legacy instance manually before rebuilding test state. An unrelated listener on the test port is never sufficient proof of ownership.

The automatic flow copies selected catalog sites from the backup recorded for that run. It isolates their database configuration and applies the existing WordPress rehearsal guards before publishing the copies under test Apache. Unsupported site layouts/configuration require explicit manual setup. A successful fixture test is not a claim that every WordPress plugin or arbitrary application has been qualified.

Resume distinguishes an intact database from a running database process. Missing or rebuilt data invalidates dependent imports/site rehearsal and the prior manual-test acknowledgement. Schema imports stream SQL, can be cancelled, and do not leave a successful completion marker for partial work.

## Cutover and recovery

Production, rollback, and work paths must be separate. Destinations are normalized before output is created, including paths that do not exist yet. Junctions/symlinks in copy sources require manual review rather than automatic traversal, except a folder link inside `htdocs` to another folder in the same `htdocs` (workspace links): it's never followed, its folder is copied at the real path, and it's recorded and made again (see OPERATOR.md, "Links in `htdocs`"). A second GUI mutation is rejected, and OS-held folder locks exclude conflicting CLI/GUI operations across work folders targeting the same installation. Do not mix old and new application versions during an active migration.

Service control requires exactly one verified Apache registration and one verified MariaDB registration for the chosen installation (standard Windows XAMPP with services). An unpacked (.zip/.7z) XAMPP on a fixed NTFS drive is supported only once registered through **Install as services**; true portable use (USB stick) is not supported. The application does not fall back to unrelated services with stock names.

A cold database snapshot is eligible for promotion only after a completed live stop and snapshot in the current session. Its completion record binds source, session, maintenance window, and file inventory. A leftover nonempty directory, legacy snapshot, or dry-run record does not qualify. Take a fresh snapshot after the latest verified stop.

Rollback displaces the promoted tree to a unique sibling on the production volume, even when the work folder is on another drive. It retains that displaced tree, including any writes made after the upgrade. Restoring the old database does not merge those writes; retain both copies if reconciliation is needed.

Session writes are atomic and keep a prior valid copy. Promotion and rollback journals contain the paths/session needed for recovery. Rollback records the old directory's filesystem identity so retry can recognize restoration completed before a crash. Do not reset an unfinished promotion's session or delete its journal to bypass a guard. Service/process quiescence must be confirmed before restoring files.

Unknown future manifest/run/session formats are not silently interpreted as the current format. Legacy runs gain missing preparation tasks and require completing those dependencies before a new automatic upgrade; interrupted live cutovers retain their recovery route.

## Local qualification

Run the ordinary checks and browser smoke suite:

```powershell
.\scripts\check.ps1 -IncludeUiSmoke
```

To additionally qualify copied vendor binaries with disposable datadirs and local test ports:

```powershell
.\scripts\check.ps1 -IncludeUiSmoke -RealStackVendorRoot D:\xampp
```

The real-stack test reads binaries/templates from that directory, copies them into a new temporary fixture, and creates synthetic databases. It requires free ports 3307 and 8080 and does not control Windows services. It covers password-protected export on a nondefault source port, fresh import with different credentials, collation preservation, repeat site isolation, Apache/PHP reading the isolated database, test-server restart, and real-orchestrator resume after losing only the disposable datadir.

Windows service-control cutover, full production-version upgrades, alternate-account/elevation combinations, and crash/power-loss qualification beyond the recorded fixture tests require separate disposable-environment qualification. Passing mocked orchestration tests does not establish those results.
