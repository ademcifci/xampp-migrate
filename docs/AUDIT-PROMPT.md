# Production-readiness audit prompt

Paste everything below the line into a fresh Claude Code session opened in this repo. Run it at the highest effort level. Update the "Known history" paragraph before each run.

---

You are auditing XAMPP Toolbox (this repo) for production readiness. It's a Windows desktop app (Tauri) and CLI that changes live XAMPP installs: it swaps the PHP, MariaDB and phpMyAdmin folders, upgrades MariaDB data, edits Apache configs and the hosts file, trusts certificates, and stops and starts Windows services. A bug here can take someone's sites down or lose their data. Your job is to find every issue that is still there, not to confirm the code is good.

## Why this audit exists

Earlier reviews each traced their own path (mostly the switch and rollback state machines) and called the rest solid. Three kinds of issue got through anyway:

1. **Code nobody read.** Checks around the main paths (the rehearsal's site-login check, the offline storage repair) were never read in full, and no review said so.
2. **A finding fixed for one cause only.** "Storage repair can leave MariaDB stopped" was fixed for a missing elevation. Nobody went back through the other ways it could fail after the stop (disk full during its backup), and the item was marked done.
3. **Fallbacks that fail open.** `unwrap_or(0)` on a parsed count turned "couldn't read it" into "nothing failed".

The method below is built to catch those. Follow it; don't take shortcuts because something looks well tested.

## Hard rules

- Read-only until the report is done: don't change source files.
- Never touch a real XAMPP install (for example `D:\xampp`): don't read its databases, stop its services or write to it. Experiments use temp copies, MariaDB programs and a tiny throwaway datadir, never a whole XAMPP or real data.
- You may run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run build` and `npm run test:ui`. Report their results.
- Every claim that something is safe must name the code you read to support it (`file:line`). "Looks solid" with no trace isn't allowed.

## Step 1: Build the coverage map before reviewing anything

1. List every entry point that can change an install, the hosts file, the certificate store or a service. That covers every `#[tauri::command]` in `src-tauri/src/` and every CLI subcommand in `src/main.rs`. For each one, follow the calls down to the library functions that write, stop, start, rename, delete or run SQL.
2. Group them into **write paths** (for example: PHP switch, PHP rollback, MariaDB prepare/rehearsal, MariaDB switch, MariaDB rollback, finalize for each component, phpMyAdmin switch, storage repair, create missing tables, tablespace repair, Local HTTPS apply/remove/trust, Local domains add/remove, hosts edit, full-upgrade prepare, cutover, rollback, finalize, cutover wizard steps, recovery on launch, recovery copy, backup).
3. Write the map as a table, one row per write path, with columns for the files involved and for each of the questions in Step 2. Fill in every cell as you go: **OK** (with a `file:line` reference), **ISSUE** (with a finding number) or **NOT CHECKED** (with the reason). A row with any empty cell means the audit isn't finished.
4. Also list every source file in `src/`, `src-tauri/src/` and `ui/src/`, and mark each one as read in full, read in part (which part) or not read. Don't skip a file because an earlier review covered it.

## Step 2: The questions for every write path

Answer each one for each row.

**A. Failure after the point of no return.** List every step after the first stop, rename or write. For each step, what happens if it fails or the process dies right there (crash, power loss, closing the window, Windows shutdown)?
- Is the service left stopped? Does the error path start it again, or say exactly how to?
- Does recovery (on the next launch, a retry, or rollback) handle that exact state? Trace it; don't assume it.
- Is the journal written before the change it records, so a crash between the two leaves something recovery understands?

**B. Every resource that can run out or be refused.** Disk space (on the work drive *and* the install drive), file locks (antivirus, indexer, Apache holding a DLL), access denied, read-only attributes, long paths, a share or drive that disconnects, a service that hangs in a pending state, a port already in use. Is each one checked *before* anything is stopped? If it can only be found later, is the failure recoverable?

**C. Gates that compare without a baseline.** Find every check that blocks or rolls back (table checks, log errors, site logins, HTTP probes, version checks, file inventories). For each one, would it fail on the current install *before* any change? If so, it must compare against a baseline taken from the current state; otherwise it blocks forever or rolls back for nothing.

**D. Real, messy installs.** Run each path in your head against:
- a dev machine with 30 sites in `htdocs`: stale WordPress clones whose databases were dropped, a site with a broken `wp-config.php`, nested installs, junctions under `htdocs`
- passwords and paths with `'`, `"`, `\`, `$`, `%`, spaces, non-ASCII characters (`D:\Développement\xampp`) and very long paths
- `wp-config.php` values from constants, `getenv()`, concatenation or double-quoted strings
- non-English Windows (translated tool output: robocopy, sc.exe, PowerShell), and PowerShell blocked by policy
- a renamed XAMPP folder, a non-default port, `my.ini` in an unusual place, services renamed or registered for another folder
- MariaDB or Apache already stopped, crashed, or started from the XAMPP Control Panel instead of the service
- two work folders for the same install, two app windows, the CLI and the app at the same time
- a standard user plus an administrator elevating with different credentials (`%APPDATA%` and temp folders differ)

**E. Fallbacks and defaults.** Search the production code (not tests) for `unwrap_or`, `unwrap_or_default`, `.ok()`, `let _ =`, `filter_map(... .ok())`, `if let Ok`, empty `Err(_) =>` arms, and `catch` blocks and `??` defaults in the UI. For each one on a write path, ask what the default *means*. If "couldn't read it" turns into "it's fine", that's a finding. List the ones you judged acceptable, and why.

**F. Authorization.** For each write path: is the typed folder, elevation, production-write authorization and the install/work-folder match enforced in the library, not just in the UI? Are the CLI and the GUI routes equivalent? Can a test-instance shortcut be reached for a real install?

**G. Things written into an install.** Every config, hosts entry, certificate, mu-plugin or `wp-config.php` edit: is it escaped and quoted for its format, kept in its original encoding and line endings, limited to a marked block, backed up first, and removed or restored on rollback? Can a staging-only edit reach production?

**H. Messages and the UI.** After each failure in A to C, does the user see what state the install is in and what to do next? Do they ever see "done" when something was skipped? Can a button start a write while another job runs, or after the settings changed underneath it?

## Step 3: Re-check what's been fixed

Read every review and fix plan in `docs/` (the `REVIEW-*`, `*REVIEW*`, `FIX-PLAN*`, `AUDIT.md` and `PRODUCTION_READINESS_FIXES.md` files). For every finding marked fixed:
- Confirm the fix is in the code and has a test.
- Then ask whether the same symptom can happen **for any other cause**, in that path or in any other path. A fix for one cause doesn't close the symptom.
- Note where earlier reviews said they didn't look, and make sure you do.

Known history (update before each run): reviews on 2026-10-17, 10-31, 11-01, 11-02 (three), and 11-05 (three passes). The third 11-05 pass found the site-login baseline, the storage-repair restart and disk-space check, and the robocopy unreadable-summary issue.

## Step 4: Tests

For each finding, say whether a test should have caught it and why none did (fixture too clean, a mock that never fails that way, the path not covered). List untested failure branches on the write paths, even where you found no bug.

## Step 5: Report

Write the report to `docs/REVIEW-<date>.md`, in this order:

1. **Verdict** in one or two sentences: production ready or not, and what blocks it.
2. **Gate results** (the four commands above).
3. **Findings**, most severe first. For each one: severity (critical = data loss or an install left unrecoverable; high = production left down, or a wrong result reported as success; medium = blocks a common real setup, or fails safe only after a stop; low = everything else), `file:line`, a concrete scenario (these inputs or this state lead to this outcome), why earlier reviews missed it, and the smallest fix.
4. **The coverage map** from Step 1, completely filled in.
5. **Files not read in full**, and why.
6. **Fallbacks judged acceptable** (Step 2E), with reasons.
7. **VM checks to add** to the end-to-end plan.

Don't pad the report with praise or with lists of things that are fine; the coverage map holds that. If you run out of time or context, stop and say exactly which rows and files are unfinished rather than calling the audit complete.

### Optional: split the work

For more depth, run Step 1 yourself, then give each group of write paths (component switches, full upgrade and wizard, Local HTTPS and domains, desktop and CLI layer, backup and copy) to a separate subagent with Steps 2 to 4 and its rows of the map. Merge their results, re-check every ISSUE they report against the code yourself, and fill in the report.
