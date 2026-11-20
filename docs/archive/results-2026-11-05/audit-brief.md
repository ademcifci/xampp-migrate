# Audit brief (shared by every reviewer)

Repo: D:\dev\XAMPP-Upgrade\xampp-migrate (Rust lib in src/, Tauri commands in src-tauri/src/, UI in ui/src/).
XAMPP Toolbox changes live XAMPP installs: swaps PHP/MariaDB/phpMyAdmin folders, upgrades MariaDB data,
edits Apache configs and the hosts file, trusts certificates, stops/starts Windows services. A bug can take
sites down or lose data. Your job: find every issue that is STILL THERE in your scope. Not confirm it's good.

This is the sixth audit pass. Previous passes: docs/archive/REVIEW-2026-11-05-full-audit.md (read its sections for your
area first: findings 1-20, coverage map, "files not read"), docs/archive/REVIEW-2026-11-05.md, docs/archive/REVIEW-2026-11-02.md,
docs/INDEPENDENT-*-2026-11-02.md, docs/archive/CURRENT-CODE-REVIEW-2026-11-02.md, docs/archive/review-2026-11-01/REVIEW.md,
docs/archive/REVIEW-2026-10-31.md, docs/archive/review-2026-10-17/REVIEW.md, docs/archive/AUDIT.md, docs/archive/PRODUCTION_READINESS_FIXES.md,
docs/*FIX-PLAN*.md. Grep them for your files/paths. All findings there are claimed fixed at HEAD (97baaa9).

## Hard rules
- READ-ONLY. Do not modify any file in the repo. Scratch files only in your own temp/scratchpad.
- NEVER touch a real XAMPP install (e.g. D:\xampp, or any C:\xampp): don't read its databases, don't stop/query-modify
  its services, don't write to it. Don't run sc/net stop/start. Don't run the app or CLI against real paths.
- You MAY run `cargo test -p xampp-toolbox <filter>` (or `cargo test --workspace <filter>`) to probe behaviour, and
  write a throwaway test in a temp copy ONLY if outside the repo (prefer reasoning from code). Tests already pass at HEAD.
- Every "safe/OK" claim must cite file:line you actually read. "Looks solid" without a trace is not allowed.
- Read your assigned files IN FULL (production code fully; *_tests.rs files at least enough to know what failure
  branches they cover). If you can't finish, say exactly which line ranges you didn't read.

## Method (apply to every write path in your scope)
A. Failure after the point of no return: list every step after the first stop/rename/write. For each: what if it
   fails or the process dies there (crash, power loss, window closed, Windows shutdown)? Service left stopped? Does the
   error path restart it or say exactly how? Does recovery (next launch, retry, rollback) handle that exact state —
   TRACE it. Is the journal written BEFORE the change it records?
B. Resources: disk space (work drive AND install drive), file locks (AV, indexer, Apache holding a DLL), access denied,
   read-only attributes, long paths (>260), disconnecting share/drive, service hung in START_PENDING/STOP_PENDING,
   port in use. Checked before anything stops? If only found later, recoverable?
C. Gates without a baseline: every check that blocks or rolls back (table checks, log errors, site logins, HTTP probes,
   version checks, file inventories). Would it fail on the CURRENT install before any change? Then it needs a baseline.
D. Messy installs: 30 sites in htdocs, stale WP clones with dropped DBs, broken wp-config.php, nested installs,
   junctions under htdocs; passwords/paths with ' " \ $ % spaces non-ASCII (D:\Développement\xampp), very long paths;
   wp-config values from constants/getenv()/concatenation/double quotes; non-English Windows (translated robocopy,
   sc.exe, PowerShell output), PowerShell blocked by policy; renamed XAMPP folder, non-default port, my.ini in an
   unusual place, services renamed or registered for another folder; MariaDB/Apache already stopped, crashed, or
   started from XAMPP Control Panel instead of as a service; two work folders for one install, two app windows,
   CLI + app at once; standard user + admin elevating with different credentials (%APPDATA%/temp differ).
E. Fallbacks: in PRODUCTION code (not tests) find unwrap_or, unwrap_or_default, unwrap_or_else, .ok(), let _ =,
   filter_map(..ok()), flatten() on Results, if let Ok without else, Err(_) => arms, `.catch(` and `??` in UI.
   For each on a write path: what does the default MEAN? "Couldn't read it" -> "it's fine" is a finding. List the
   ones you judged acceptable with a one-line reason.
F. Authorization: typed folder, elevation, production-write authorization, install/work-folder match — enforced in
   the LIBRARY, not just UI/command layer? CLI and GUI equivalent? Can a test-instance shortcut be reached for a
   real install?
G. Things written into an install (configs, hosts entries, certs, mu-plugins, wp-config edits): escaped/quoted for
   the format, original encoding + line endings kept, limited to a marked block, backed up first, removed/restored on
   rollback? Can a staging-only edit reach production?
H. Messages/UI: after each failure in A-C does the user see what state the install is in and what to do? Ever "done"
   when something was skipped? Can a button start a write while another job runs, or after settings changed underneath?

Step 3 for your scope: for every prior finding touching your files that's marked fixed: confirm the fix is in the code
(file:line) and has a test (name). Then ask whether the SAME SYMPTOM can arise from any OTHER CAUSE, in this path or
another. A fix for one cause doesn't close the symptom. (Known pattern: "unreadable free space = enough" was fixed on
three paths one at a time; "storage repair leaves MariaDB stopped" was fixed cause by cause.)

Step 4: for each finding, should a test have caught it and why didn't one (fixture too clean, mock never fails that
way, path not covered)? List untested failure branches on your write paths even where no bug.

## Severity
critical = data loss or install left unrecoverable; high = production left down, or a wrong result reported as
success; medium = blocks a common real setup, or fails safe only after a stop; low = everything else.
Be calibrated: only report what you can support from code you read. Mark "PLAUSIBLE (needs VM)" when it depends on
real Windows/MariaDB behaviour you can't verify. Don't re-report a prior finding that is genuinely fixed.

## Output (your final message is the ONLY thing returned; make it complete and self-contained, markdown)
1. FINDINGS: for each: title; severity; CONFIRMED or PLAUSIBLE; file:line(s); concrete scenario (inputs/state ->
   outcome); why earlier reviews/tests missed it; smallest fix; test that should have caught it.
2. COVERAGE ROWS: one row per write path in your scope, columns A..H, each cell = OK (file:line) / ISSUE (your
   finding title or #) / NOT CHECKED (reason) / n/a (reason). No empty cells.
3. STEP 3 RE-CHECK: prior fixed findings in your scope -> fix location, test name, other causes found or "none found
   after checking X, Y".
4. FALLBACKS JUDGED ACCEPTABLE: file:line - reason.
5. UNTESTED FAILURE BRANCHES on your write paths.
6. FILES: each assigned file -> read in full / read in part (which lines) / not read (why).
7. VM CHECKS to add.
Keep prose tight. No praise, no lists of things that are fine outside the coverage rows.
