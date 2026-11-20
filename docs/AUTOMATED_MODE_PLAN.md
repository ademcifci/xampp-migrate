# Automated mode ("installer-style") — feasibility and plan

**Status:** In progress. M0, M0b, M1, M3, M4, M5 done; M2 largely done; next is M6, the real rehearsal on a VM (see "Where we're up to")
**Date:** 2026-10-15 (plan written), last updated 2026-10-16
**Applies to:** xampp-toolbox v0.7.3

---

## Where we're up to

Start here when picking this up in a new session.

### Done

| Milestone | What exists now | Key commits |
|---|---|---|
| **§3 blockers** | Production-correct configs in the preview (`src/production_config.rs`); blocking pre-flight gates; admin-rights checks + Restart as administrator; in-app `ProductionAuthorization` (GUI only); progress events + Cancel for long jobs (`jobs::JobControl`); health baseline + post-cutover check (`src/health.rs`) | `05fcbe8`, `0d1c964`, `30b504e`, `912830e`, `ef4162e`, `0128b7b`, `085106a` |
| **M0** | Promote marker written before the rename; resolved service names for the service backup; PHP check follows the selected version | `9d54cd1` |
| **M0b** (Q4) | vhosts carried over; `config-differences.json` report; required **Review config differences** wizard step | `8e2b756` |
| **M1** | `src/autopilot/`: preparation-phase orchestrator with a persisted run file, resume, pause for manual testing, cancel, crash recovery, run lock, input validation, downtime estimate | `50c9d4d` |
| **M2** | Mostly covered by the §3.5 work. Per-file progress counts were dropped on purpose (robocopy runs with `/NFL` and the safety checks parse its logs), so progress is per phase plus elapsed time | `0128b7b` |
| **M5** (Q2) | Automatic rollback after a failure past the point of no return, health-check regressions included (pre-ticked on page 9), then a health recheck against the baseline; `recover_with` ("Put my old XAMPP back" / "Recover" on page 10), which decides from the disk whether to roll back or only restart the services; page 11 **Finished** with **Finalize** and an opt-in delete of the old install (refused unless it looks like XAMPP and is clear of the XAMPP and work folders); IPC `autopilot_recover`, `autopilot_finalize`; 11 more orchestrator tests, Playwright for each path | the `M5:` commit |
| **M4** | `src/autopilot/cutover.rs`: cutover orchestrator over the remaining wizard steps, with rehearsal (no authorization, everything dry-runs) and live modes; pages 9 (Ready to upgrade: summary, administrator check + Restart as administrator, reviewed checkbox, typed confirmation, Rehearse first) and 10 (Upgrading: progress, point-of-no-return marker, outcome); IPC `autopilot_upgrade`, `autopilot_rehearse_cutover`, `autopilot_list_cutover_tasks`; 13 orchestrator unit tests, 2 real-executor rehearsal tests, Playwright for pages 9–10 | the `M4:` commit |
| **M3** | Mode chooser on launch; installer pages 1–8 plus a Resume page (`ui/src/autopilot.ts`); IPC in `src-tauri/src/autopilot_commands.rs`; pre-flight checks (`autopilot::run_preflight`: folders, ports, services, admin rights, audit, disk space per §6.4); Playwright click-through, cancel/resume, and resume-on-launch tests | the `M3:` commit |

Also fixed during M3:

- **The automatic run's Audit and Migration-plan tasks ignored the password typed into the GUI.** They called `discover()`, which only reads `XAMPP_TOOLBOX_DB_PASSWORD`, so on any root with a password the audit blocked with "Database discovery failed". `discover_with_password` / `run_audit_with_password` now take it explicitly; the env-var versions are unchanged.
- **`validate_inputs` now rejects a rollback folder on a different drive from XAMPP.** Promote renames production to the rollback path, and a rename can't cross drives. Before, that only failed inside the maintenance window (safely: the rename is all-or-nothing).

Decisions taken: **Q1** yes (GUI only; the CLI keeps the env var), **Q2** yes, auto-rollback by default (2026-10-16), **Q3** relaunch elevated on request, **Q4** vhosts carry-over + differences report + required review, **Q5** pause for manual testing on by default, **Q6** every WordPress site with a catalog entry ticked (sites without one are listed but can't be chosen, since rehearsal needs the catalog's database and account names), **Q7** no CLI `auto` for now, **Q8** no code signing for now (all 2026-10-16). Nothing is open.

**Fixed with Q5: the pause page's test site wasn't running.** The Apache smoke test stops the test web server as soon as its check passes, and the pause comes after it, so the addresses the page listed didn't load. Now `apache_smoke::start_test_apache` starts it for the pause (tracked in `isolated-apache/httpd.pid`, like the test database), Continue stops it, a new run's first task stops a leftover one, and pre-flight lets our own leftover hold 8080. The pause page also starts it again if it isn't running (after a reboot, say), and offers Try again if it can't start. A site that won't start fails the pause task (resumable), since pausing without one would be pointless.

### How the automatic upgrade works now (after M5)

- **Pages 1–8** prepare, as in M3. Page 8 now leads on to page 9; **Use the cutover wizard instead** still hands off to Advanced mode, which continues the same session.
- **Page 9, Ready to upgrade** summarises what changes, the estimated downtime, and where the old install goes. It needs the **reviewed** checkbox (the Review config differences acknowledgement) and the XAMPP folder typed exactly. If the app isn't elevated, it offers **Restart as administrator** instead. The elevated instance finds the run through the saved work folder and opens page 9 again. No run ID is passed, and the typed path is asked for again. **Rehearse first** runs the whole cutover with every production step as a dry run, and needs neither.
- **Page 10, Upgrading** shows each task. When "Swap in the new version" starts, Cancel is disabled and a notice says the upgrade can't be cancelled from here. The backend ignores cancel past the rename anyway.
- **The authorization** is created inside `autopilot_upgrade` from the typed path and dropped when that call returns. It isn't stored in the app state (unlike the Advanced wizard's) or on disk, so every attempt confirms again.
- **Live runs never report a dry run as success.** If a production step comes back as a dry run (the authorization didn't cover the session), the cutover stops and treats it as a failure.
- **Failure before the swap** (including Promote's own pre-rename checks, which act as the final gate): if stopping the services had started, they're started again before the error is shown (§6.1). The run is `Failed` or `Cancelled`, production is as it was, and page 9 can try again.
- **Failure after the swap** (Q2): with **put it back automatically** ticked on page 9 (the default), the orchestrator runs the wizard's Rollback production straight away, using the same authorization, and checks the sites against the baseline again. The run ends `RolledBack`, and page 9 can try again. This includes the post-cutover health check finding regressions: §3.6 counts that as a failure, so a working new install with one broken site is rolled back too.
- **Without auto-rollback, or if the rollback itself fails**, the run is `NeedsRollback`. Page 10 offers **Put my old XAMPP back**, which needs the typed path and administrator rights again. The cutover wizard's Rollback production still works too. A new attempt is refused until it's put back.
- **A crash mid-cutover** loads as `Interrupted`, and page 10 offers **Recover**. `recover_with` decides from the disk, not the run file: if production was renamed (session flag or promote marker), it rolls back; if not, it only starts the services again.
- **Page 11, Finished**: the health check result, a note when the new XAMPP's PHP or MariaDB is out of security support (naming the component mode that fixes it), then **Finalize**. Until then the old install stays put and rollback works. **Also delete my old install** is off by default, asks again, and is refused unless the folder looks like XAMPP and doesn't overlap the XAMPP or work folders.
- **The pause-for-testing page** lists the test URLs as text to copy rather than links: the app has no opener plugin, so links wouldn't open the system browser.

### Next: M6, a real rehearsal on a Windows VM

Nothing in M4 or M5 has run against a real XAMPP yet. M6 is the only real proof:

1. A disposable Windows VM with an older XAMPP, a few sample WordPress sites, and a snapshot taken first. Leave its antivirus **on**: builds are unsigned (Q8), so expect a detection; note what flags what, then exclude only the app's folder.
2. Two clean runs end to end in automatic mode, including **Restart as administrator** (the UAC prompt) and the elevated app reopening page 9.
3. Forced failures: one before the swap (stop MariaDB by hand after Stop so the snapshot's checks fail, or similar) to check the services come back; one after it (break `httpd.conf` in the preview) to check auto-rollback, and the same with auto-rollback off, then **Put my old XAMPP back**.
4. A crash: kill the app during "Copy the database files", relaunch, **Recover**; and again during "Swap in the new version" if it can be timed.
5. Record the measured downtime against the estimate, and anything surprising, in this file.


### Not yet exercised for real

- The UAC relaunch (`relaunch_elevated`) and the elevated instance reopening page 9: it needs a person to approve the prompt.
- Any live production step, and `RealExecutor`/`RealCutoverExecutor` end to end: the tests deliberately never touch the dev machine's real XAMPP. The live cutover is tested only with a fake executor; the real executor only as a rehearsal against fake trees.
- The health baseline/check against real sites.

M6 on a disposable VM is the only real proof of these.

### Working conventions

- Before committing, run `.\scripts\check.ps1 -IncludeUiSmoke`: cargo test + clippy `-D warnings` + UI build + Playwright. Don't pipe it through `2>&1` (or `*>`) in Windows PowerShell 5.1, which turns cargo's stderr into errors.
- Tests must never perform live production actions on the dev machine. Use dry-run mode, fake trees, a fake executor, or closed local ports.
- ESET quarantines one of the test binaries as an "ML/Augur" trojan (a false positive). If cargo reports a test binary it "could not execute" or "Access is denied" on an `.exe` under `target\`, exclude `target\` as the README's "Antivirus false positives" section describes.
- Wizard step order lives in `WizardStepId::all_in_order()` (`src/cutover_wizard/session.rs`). The preparation task order lives in `PrepareTask::all_in_order()` (`src/autopilot/prepare.rs`).

---

## 1. Short answer

**Yes, this is feasible.** Most of the engine is already built. Every phase the automated mode needs (discover, backup, verify, stage, isolate, test DB, smoke test, gates, service backup, assembly, stop, cold snapshot, promote, validate, start, rollback) already exists as a library function or wizard step, and the riskiest part, the production swap, already has strong guards.

What's missing:

1. **An orchestrator** that runs the phases in order, records progress, can resume after a crash, and knows which points are safe to cancel.
2. **An installer-style UI**: a Welcome → Next → … → Finish page flow with progress pages.
3. **Fixes for a few correctness problems** that the current manual flow hides because a person sits between each step. One of them is serious (§3.1). Automating without fixing it would bring production up on the wrong ports and paths.
4. **A replacement for the env-var opt-in.** An installer can't ask users to set `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` before launching.

The experience you describe (Next, Next, Next, fill in a few fields, Finish) fits the problem well. Windows installers already work this way: they collect all input first, run a long automated stretch, then pause for one final confirmation before the irreversible part. That pause is where this tool's existing "point of no return" safety model naturally sits, so the automated mode doesn't need to weaken it.

---

## 2. Target experience

### 2.1 Mode selection

On launch, the app offers two modes:

- **Automatic upgrade (recommended)**: the new installer-style flow.
- **Advanced (step by step)**: today's guided flow, unchanged.

If an automatic run is already in progress (its run file exists), the app opens straight to a **Resume** page instead.

### 2.2 Page flow

| # | Page | User input | What the app does |
|---|------|-----------|-------------------|
| 1 | **Welcome** | none | Explains what will happen, roughly how long it takes, and that production stays untouched until page 9. |
| 2 | **Locations** | XAMPP folder (auto-detected, editable), work folder, rollback folder | Validates paths, checks free disk space (see §6.4), warns if the work folder is on a different drive from XAMPP (cutover is slower in that case). |
| 3 | **Target version** | Version dropdown (pinned list, plus "Check online") | Pins a new version if needed (with the existing confirmation dialog). |
| 4 | **Database** | Root password, plus a **Test connection** button | Holds the password in memory only, as today. Lists the databases it found. |
| 5 | **Options** | Read-only list of databases included in the full backup, WordPress sites to rehearse, preserve NTFS permissions, keep the test stack running for manual checks (on/off) | All databases are required; corrupt-database exclusions are confirmed only after an export fails. Advanced backup selections are independent. |
| 6 | **Pre-flight checks** | none (re-run button) | Runs audit, port check, disk space, admin rights, and service detection. Shows a green/amber/red list. Red blocks Next. Amber needs a checkbox acknowledgement. |
| 7 | **Preparing** (progress) | **Cancel** (always safe) | Runs the whole preparation phase automatically (§4.2). **Production is not touched.** If database exports failed, the stopped page (and the Resume page) lists each one with its error: a database with damaged tables can be repaired (the one thing here that changes production: it needs administrator rights and the typed folder) or left out of the backup after a confirmation; other failures name their cause. Applying exports again and carries on, without going to Advanced mode. |
| 8 | **Test results** | Optional: "Open test site" links to `http://127.0.0.1:8080/...` | Shows smoke-test and WordPress readiness results. If "keep the test stack running" was chosen, the user can click through sites before continuing; Next stops the test stack. |
| 9 | **Ready to upgrade** | Type the production path to confirm. **Upgrade now** (approves elevation) | Summary of exactly what will change, the estimated downtime (from measured copy speeds), and the rollback location. This is the only page that authorizes production writes. |
| 10 | **Upgrading** (progress) | Cancel only until the point of no return, then disabled | Runs the cutover phase (§4.3). Shows a clear "point of no return passed" marker. The progress line shows the elapsed time and, for the real upgrade, the time left from the downtime estimate ("about N min left", "under a minute left"; once the estimate is used up, "taking longer than estimated, still running", never zero or a negative time). A rehearsal shows no countdown. |
| 11 | **Finish** | **Finish** / **Roll back** | On success: health-check results, report links, and rollback stays available until the user clicks **Finalize** (or deletes the rollback folder later). On failure: the result of the automatic rollback (§6.2) and next steps. |

**Back** works freely on pages 1–6. Page 7 onward is forward-only, matching how installers behave once work has started.

---

## 3. Blockers to fix first

These were found while researching this plan. **§3.1 and §3.2 are worth fixing even if the automated mode is never built**, because they affect the existing wizard too.

> **Status (2026-10-15): all of §3 is fixed in the existing wizard and GUI.** Q1 and Q3 in §8 were decided as recommended: in-app authorization replaces the env var in the GUI only (the CLI keeps it), and the app relaunches elevated on request rather than always running as admin.
>
> | Item | Commit | Notes |
> |---|---|---|
> | 3.1 configs | `05fcbe8`, `0d1c964` | Plus semantic checks in Validate production |
> | 3.2 gates | `30b504e` | Pre-flight scope; wizard gates step now blocks on `NO_GO`. The "final gate" is Promote's existing pre-rename checks |
> | 3.4 admin rights | `912830e` | Fail fast when not elevated; Restart as administrator in the GUI |
> | 3.3 authorization | `ef4162e` | `ProductionAuthorization`: typed path + elevated, bound to one session, memory only |
> | 3.5 progress/cancel | `0128b7b` | Per-phase progress plus elapsed time, not per-file counts (robocopy runs with `/NFL`, and the safety checks depend on its logs). Also fixed: Promote didn't require a completed Assembly preview, accepted a snapshot whose last attempt failed, and the robocopy log parser read the first (oldest) summary of an appended log |
> | 3.6 health check | `085106a` | Two new wizard steps around the maintenance window |
>
> Also done since: §6.3 marker-before-rename, the §7 resolved service names and PHP version check (`9d54cd1`), and M0b / Q4 as recommended: vhosts carry-over, a differences report, and a required review step before Promote. Still open: restarting the original services when the run fails before the point of no return (§6.1, part of the orchestrator), and the optional same-volume rename optimization (§7).

### 3.1 Critical: isolated test configs get promoted to production

> **Fixed (2026-10-15):** `src/production_config.rs`. Assembly preview now writes production configs and refuses isolate leftovers, Promote re-checks before the rename, and the isolate backup is version-scoped and cleared on `stage`. Still open from this section: semantic checks in Validate production, and production config carry-over (Q4).

**What happened before the fix:**

1. `test isolate` ([src/isolate.rs:31](../src/isolate.rs#L31)) edits the **staged tree's own config files in place**:
   - `httpd.conf`: `Listen 127.0.0.1:8080`, `ServerName localhost:8080`, `SRVROOT`/`ServerRoot` → the staged folder
   - `my.ini`: `port=3307`, `bind-address` forced to loopback
   - every file in `CONFIG_FILES` (httpd, ssl, xampp, vhosts, `my.ini`, `php.ini`): production-root paths rewritten to the **staged** path
   It saves the originals to `work-root/isolation-original-config/`, but nothing ever copies them back.
2. Wizard **Assembly preview** ([steps.rs:202](../src/cutover_wizard/steps.rs#L202)) robocopies the staged tree, isolated configs included, into the promotion preview.
3. **Promote** mirrors that preview into the production path.
4. **Validate production** runs `httpd -t`. That checks **syntax only**, so it passes.
5. **Start production** brings Apache up on `127.0.0.1:8080`, with paths pointing at the work folder's staged copy. MariaDB's `my.ini` says port 3307, with paths rewritten toward the staged tree.

The config package ([src/config_pack.rs](../src/config_pack.rs)) produces production-correct configs (it reverts the test ports and rewrites paths to the target root), but it writes only to `reports/ConfigPackage-*`. The cutover plan only tells the operator to "review" it. In the manual flow, someone has to copy those files in by hand. An automated flow has no human there to do it.

**Fix (milestone M0):**

- Assembly preview builds production configs explicitly: start from the **pristine** vendor configs (`isolation-original-config/`, or the original ZIP), then apply the same production-root path rewrite and port revert that `config_pack` uses. Better still, have both share one function.
- Add a **hard guard** in Assembly preview *and* Promote: refuse if any config file in the preview contains `8080`/`8443`/`3307` as a listen/port directive, or references the work root or staged path. Error out; don't warn.
- Strengthen **Validate production**: beyond `httpd -t`, parse `Listen`, `ServerRoot`, `DocumentRoot`, and `my.ini` `port`/`datadir`/`basedir`, and require them to point at the production root and production ports.
- Add a test: isolate → assembly preview → assert the preview configs are production-correct.

**Related open question (§8, Q4):** production's *own* customizations (virtual hosts, `php.ini` tweaks, `my.ini` tuning) aren't carried over at all today. The promoted tree gets vendor defaults rewritten to production paths. That may be acceptable for stock installs, but any site that relies on a custom vhost will break. The automated mode needs a defined policy here (see M0b).

### 3.2 High: the gates step can't pass at the point where it runs

`run_gates` ([src/cutover.rs:200](../src/cutover.rs#L200)) treats a missing cold DB snapshot (`mysql-data-recovery/ibdata1`) as a **Blocker**. But the wizard runs gates as step 2, while the cold snapshot is step 8 (it requires production already stopped). On a first run, gates always report `NO_GO`. The wizard step just records the decision and moves on, so the gate is advisory in practice.

**Fix:** split gates into two:

- **Pre-flight gates**: everything except the snapshot. Run before any production action. `NO_GO` stops the run.
- **Final gate**: snapshot present and fresh, port 3306 free, no `mysqld.exe`, preview configs valid (§3.1). Runs inside the maintenance window, right before Promote. `NO_GO` aborts and restarts the old services.

The automated mode **must** treat gate decisions as blocking, not advisory.

### 3.3 High: the env-var opt-in doesn't fit an installer

Writes currently need a setting **and** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` in the process environment. That's a good speed bump for a CLI, but it can't work for an app launched from the Start menu.

**Proposed replacement (GUI automated mode only; the CLI keeps the env var):** an explicit, per-run, in-memory **production authorization**:

- It can only be created by the page-9 confirmation (typed production path + an elevated process; see §3.4).
- It's never persisted. A restart or resume after a crash requires re-confirming.
- It's bound to the specific production root, rollback root, and run ID, so it can't authorize a different target.
- In the library: replace the `bool` flags in `WizardContext` with an `Authorization` value that the safety functions check. The env var stays as one way to create that value (CLI); the confirmation flow becomes the other (GUI).

This keeps the two-factor intent (deliberate setting + separate deliberate act) without asking users to edit environment variables. **This is a policy change to the project's safety model, so it's listed as a decision for you (§8, Q1).**

### 3.4 High: admin rights

`sc.exe stop/start` needs admin rights, and so does `--preserve-acls`. The GUI doesn't request elevation today.

**Recommended:** on page 9, relaunch the app elevated (UAC prompt via `ShellExecuteW` with `runas`), passing the run ID. The elevated instance resumes the run from its run file. Pages 1–8 stay unelevated. That's least privilege, and it means the UAC prompt appears exactly when the user is approving the risky part, which reinforces the confirmation.

Alternative: mark the whole app `requireAdministrator` in its manifest. Simpler to build, but every launch gets a UAC prompt and the read-only work runs elevated for no reason.

### 3.5 Medium: no progress reporting or cancellation

Long operations (backup robocopy, stage extract, promote) run as single blocking calls. On this machine's `htdocs` (566k files), audit's WordPress scan alone takes about 19s, and a full backup copy far longer. An installer UI needs:

- progress events (current task, files copied or bytes where knowable, otherwise indeterminate plus elapsed time)
- a cancellation token checked between tasks and inside robocopy (kill the child process)

### 3.6 Medium: no real production health check

After Start production, the only verification is `sc query` (service running) plus the earlier `httpd -t`. That isn't the same as "the sites work."

**Add:**

- **Baseline capture** during preparation (production still live): HTTP status and title for `http://localhost/` and each detected site, plus a DB connect check on 3306.
- **Post-cutover check**: the same requests against new production, compared to the baseline. Any regression (2xx to 5xx or connection refused, a changed redirect, or a page that now shows a PHP fatal or parse error behind HTTP 200; see [HEALTH_CHECKS.md](HEALTH_CHECKS.md)) marks the cutover **failed**, which triggers the rollback policy (§6.2).

---

## 4. Architecture

> **Status (2026-10-15): M1 done** (`src/autopilot/`). Differences from the design below, decided while building it:
> - No separate `ProgressSink`/`CancelToken`: the orchestrator reuses `jobs::JobControl` from §3.5.
> - Tasks run behind a `PrepareExecutor` trait. `RealExecutor` calls the existing library functions; the integration tests (`tests/autopilot_prepare_integration.rs`) drive the orchestrator with a fake one, since the real tasks need a real XAMPP, MariaDB, and Apache.
> - The preparation phase ends at Assembly preview + downtime estimate. Review config differences and the health baseline are wizard steps that run at the start of the cutover phase (M4), closest to the maintenance window.
> - A new run clears the tool's own test database folder and re-stages with `--force`, so every run starts clean; a resumed run skips tasks that already finished and whose outputs still exist.


### 4.1 Where the code goes

```
src/autopilot/            (new library module; GUI and, later, CLI both use it)
  mod.rs                  public API
  run.rs                  AutopilotRun state, persisted to work-root/autopilot-run.json
  tasks.rs                task list: id, title, phase, run fn, skip/idempotency check, cancel safety
  progress.rs             ProgressSink trait (GUI: Tauri events; CLI: stderr lines)
  cancel.rs               CancelToken (Arc<AtomicBool>), plus robocopy child-kill hook
  health.rs               baseline capture and post-cutover comparison (§3.6)
  authorization.rs        Authorization value (§3.3)
src-tauri/src/autopilot_commands.rs   thin IPC layer
ui/src/autopilot/         installer pages (separate from the existing guide)
```

**Key principle:** the orchestrator **calls existing functions and wizard steps; it doesn't reimplement them.** For the cutover phase it drives `cutover_wizard::run_step` for each step, so every existing guard keeps applying unchanged: session lock, `step_completed` ordering, snapshot staleness, the port/process checks, `require_robocopy_integrity`, the `promote-incomplete.json` marker, and `ensure_not_promote_incomplete`.

### 4.2 Preparation phase (page 7): production untouched, always safe to cancel

| Order | Task | Existing code |
|------:|------|---------------|
| 1 | Discover + audit (fail on blockers) | `discover`, `audit` |
| 2 | Write migration plan | `plan` |
| 3 | Capture production health baseline | **new** (§3.6) |
| 4 | Backup (DB exports + files) | `backup` (fail on any failed export unless the user allowed partial on page 5) |
| 5 | Verify backup | `verify` |
| 6 | Stage target version | `stage` |
| 7 | Prepare comparison report | `prepare` |
| 8 | Config package for production root | `config_pack` |
| 9 | Isolate + validate staged tree | `isolate`, `run_validate` |
| 10 | Test DB init → start → import | `test_db` |
| 11 | Apache smoke test on 8080 | `apache_smoke` |
| 12 | WordPress readiness / configure-db / prepare-http (selected sites) | `wordpress_rollout` |
| 13 | *(Pause on page 8 if "keep test stack running")* | — |
| 14 | Stop test DB | `test_db::stop_test_database` |
| 15 | Rehearse checklist | `rehearse` |
| 16 | Backup Windows service configs | `run_backup_services` (use **resolved** service names; see §7) |
| 17 | Start wizard session + write assembly profile | `start_session`, `write_default_profile` |
| 18 | Assembly preview **with production-correct configs** | wizard `AssemblyPreview` + fix §3.1 |
| 19 | Pre-flight gates (must be GO) | split gates, §3.2 |
| 20 | Measure copy throughput, estimate downtime | **new** (time a sample during step 18) |

Each task records `started_at`/`finished_at`/`outcome` in `autopilot-run.json`. On resume, completed tasks whose outputs still exist are skipped (for example, a verified backup and an extracted staged tree).

### 4.3 Cutover phase (page 10): needs the page-9 authorization

| Order | Task | Cancel? | Existing code |
|------:|------|:------:|---------------|
| 1 | Stop production services | yes (restarts them) | wizard `StopProductionServices` |
| 2 | Cold DB snapshot | yes (restarts services) | wizard `ColdDbSnapshot` |
| 3 | **Final gate** (§3.2) | yes (restarts services) | new |
| — | **Point of no return**: `rename(prod, rollback)` | **no** | inside `PromoteTree` |
| 4 | Promote tree + restore datadir | no | wizard `PromoteTree` |
| 5 | Validate production (syntax **and** semantic checks, §3.1) | no | wizard `ValidateProduction` (strengthened) |
| 6 | Start production services | no | wizard `StartProductionServices` |
| 7 | Post-cutover health check vs baseline | no | new (§3.6) |
| 8 | Mark complete | — | wizard `Complete` |

If anything fails at step 4 or later, the failure policy in §6.2 applies.

### 4.4 IPC surface (Tauri)

```
autopilot_get_run()                    -> current run state or null (drives Resume)
autopilot_preflight(inputs)            -> checks list
autopilot_start_prepare(inputs)        -> run id; progress via event "autopilot://progress"
autopilot_continue_after_tests()       -> stops test stack, finishes prepare
autopilot_request_authorization(typed_production_path)  -> relaunch elevated (§3.4)
autopilot_start_cutover(run_id)        -> only valid in the elevated, authorized instance
autopilot_cancel()                     -> honored only before the point of no return
autopilot_rollback()                   -> explicit rollback (wraps RollbackProduction)
autopilot_finalize()                   -> marks done; offers to delete the rollback folder
```

Progress event payload:

```json
{ "run_id": "…", "phase": "prepare|cutover", "task": "backup", "status": "running|done|failed|skipped",
  "message": "Copying htdocs…", "files_done": 120400, "files_total": 566000, "elapsed_ms": 81234,
  "point_of_no_return_passed": false }
```

### 4.5 Progress from robocopy

`jobs.rs` already parses robocopy logs. For live progress:

- Pre-count files for the source tree (a walk is cheap compared to copying; reuse the count for the downtime estimate).
- Run robocopy with `/NP` (no percentage spam) and `/TEE` off. Tail the log file every ~500ms and count copied-file lines.
- When counts aren't available, show an indeterminate bar with elapsed time. That's still better than a frozen window.

---

## 5. Safety model: what changes and what doesn't

| Safeguard today | In automated mode |
|---|---|
| Dry-run by default | Preparation never touches production. Cutover needs the page-9 authorization. |
| Setting + env var for writes | Setting + env var (CLI) **or** typed confirmation + elevation (GUI), §3.3 |
| Dangerous flags not persisted | Authorization is never persisted. Resume requires re-confirming. |
| Session lock | Unchanged: the orchestrator holds it via `run_step`. |
| Step ordering (`step_completed`) | Unchanged. |
| Port 3306 + `mysqld.exe` checks | Unchanged, plus the final gate. |
| Snapshot staleness check | Unchanged. |
| `require_robocopy_integrity` | Unchanged. |
| `promote-incomplete.json` marker | Unchanged. The Resume page also reads it and goes straight to the rollback screen. |
| Rollback only on explicit request | **Decision needed (§8, Q2):** auto-rollback on *failure* after the point of no return. It never runs after *success*. |
| `cutover execute` blocked | Stays blocked. The automated mode is a separate, gated path, and the legacy command isn't revived. |

---

## 6. Failure handling

### 6.1 Before the point of no return

Any failure or cancel leaves production either untouched (preparation) or merely stopped (cutover steps 1–3). In the second case, the orchestrator **restarts the original services** and confirms they're running (`wait_for_service_state`) before showing the error. The page explains what failed and offers **Retry** from the failed task.

### 6.2 After the point of no return

**Recommended default:** automatic rollback, with the option shown and pre-ticked on page 9.

1. Write or keep `promote-incomplete.json` (existing behavior).
2. Run `RollbackProduction`, which already moves the half-promoted tree aside, restores the rollback tree, and restarts services while collecting warnings.
3. Run the health check against the restored production and compare it to the baseline.
4. Finish page: "Upgrade failed and your previous installation was restored," with the reason and a log link. Or, if rollback itself had warnings: clear manual instructions, without hiding the failure.

### 6.3 Crash or power loss

`autopilot-run.json` and the wizard session record exactly where the run was. On next launch:

- Before the point of no return: Resume offers **Continue** or **Abandon** (Abandon restarts the original services if they were stopped).
- After the point of no return (`promote_live_completed == true` or the marker exists): Resume goes straight to a rollback-or-continue screen. It never silently starts services.

**Gap to close:** a crash *between* `rename(prod, rollback)` and the first mirror call leaves no marker today (the marker is written only on a mirror *error*). Fix: write the marker **before** the rename, and delete it only after both mirrors succeed.

### 6.4 Disk space

Pre-flight must check free space up front. Rough need on the work drive: backup files (≈ htdocs size) + SQL dumps + staged tree (≈ 1 GB) + promotion preview (≈ htdocs + 1 GB) + cold snapshot (≈ datadir size) + test datadir. The rollback folder is a rename, so it costs no extra space if it's on the same drive. Fail pre-flight if available space is under the estimate plus a 20% margin.

---

## 7. Smaller issues found along the way

**Resolved in code (kept here for history):**

- Wizard **Backup services** passes an empty name list with `production_root` set; `run_backup_services` resolves Apache/MariaDB by image path (renamed services are fine).
- **Staged PHP** gate uses `expected_php_prefix(staged_version)` (not a hardcoded 8.2).

**Still open (optional / later):**

- `missing_htdocs_entries` compares only **top-level** entries. That's fine as a sanity check, but don't present it as full content verification.
- **Downtime optimization (optional):** promote currently *copies* the whole preview into the production path. If the work folder is on the **same volume** as production, the preview could be **renamed** into place instead. Keep copy as the fallback for different drives.

---

## 8. Decisions needed from you

| # | Question | Recommendation |
|---|----------|----------------|
| Q1 | Replace the env-var requirement in the GUI's automated mode with typed confirmation + elevation (§3.3)? | **Yes.** The CLI keeps the env var. |
| Q2 | Roll back automatically on failure after the point of no return? | **Decided 2026-10-16: yes**, as a pre-ticked option on page 9. Health-check regressions count as a failure (§3.6). Built in M5. |
| Q3 | Elevation: relaunch elevated only for cutover, or run the whole app as admin? | **Relaunch for cutover only.** |
| Q4 | Production config customizations (vhosts, `php.ini`, `my.ini` tuning): carry over, and how? | **Start narrow:** carry over `httpd-vhosts.conf` as-is (paths rewritten) and show a **diff report** for `php.ini`/`my.ini`/`httpd.conf` on page 8 that the user must acknowledge. Automatic merge of directive-level changes is a separate, later project. |
| Q5 | Pause on page 8 so the user can click through sites on the test stack? | **Decided 2026-10-16: yes, on by default** (changed from the original "opt-in, off"). The automated checks prove the test server answers and WordPress reaches its database, not that the sites work on the new PHP version, and the post-cutover check compares status codes only. A few minutes of clicking through is the cheapest place to catch that, before anything changes. |
| Q6 | WordPress rollout steps in automated mode: all detected sites, selected sites, or skip? | **Decided 2026-10-16: selected sites**, defaulting to all with a catalog entry (as built in M3). |
| Q7 | Add `xampp-toolbox auto` to the CLI too? | **Decided 2026-10-16: not now.** The GUI's protection for the cutover is a person typing the XAMPP folder in an elevated window; a scriptable cutover would bypass it (the CLI's gate is an env var a script sets once), and it would add a second way in before M6 proves the first. If a headless machine ever needs it: `auto prepare` and `auto status` only, which never touch production; the cutover stays GUI-only. |
| Q8 | Code-sign the release binaries before anyone else runs them? Unsigned builds already trigger ESET's "ML/Augur" detection on the dev machine. **Decided 2026-10-16: not for now.** Recommended was yes, before M6. Costs checked then: Microsoft's Azure Artifact Signing is US$9.99/month but only for individuals in the US/Canada (organisations: US, Canada, EU, UK); an OV certificate is about US$200–400/year and needs a hardware token or cloud HSM. Neither removes SmartScreen warnings straight away. **Confirmed 2026-11-06: releases ship unsigned; no certificate will be bought, and the signing hook was removed.** Releases publish SHA-256 hashes instead. |

---

## 9. Implementation milestones

Effort figures are rough working-day estimates for one developer familiar with the codebase. Treat them as relative sizing.

| Milestone | Scope | Done when | Est. |
|---|---|---|---|
| **M0. Correctness fixes** (worth doing regardless) — **done** | §3.1 production-correct configs in the preview + hard guard + semantic validate; §3.2 gate split; §6.3 marker-before-rename; §7 resolved service names in backup | New tests: isolate → preview yields production configs; guard rejects 8080/3307/staged paths; gates split; marker present after a simulated crash post-rename | 3–4 |
| **M0b. Config carry-over (Q4)** — **done** | vhosts carry-over + diff report | Diff report generated in prepare; vhosts present in preview with production paths | 2–3 |
| **M1. Orchestrator core** — **done** | `autopilot` module, run file, task list, resume/skip logic, ProgressSink, CancelToken; preparation phase end to end | Integration test: preparation phase against a fake XAMPP tree + fake ZIP (reuse `tests/` fixtures), resumes correctly after an injected failure | 4–5 |
| **M2. Progress + cancellation** — mostly done (no per-file counts) | robocopy log tailing, file pre-count, child kill on cancel, downtime estimate | Cancel mid-backup leaves no half-state that blocks a retry; progress events observed in a test sink | 2–3 |
| **M3. Installer UI, pages 1–8** — **done** | mode selector, pages, Back/Next rules, pre-flight list, progress page, test results page | Playwright: full click-through against a mocked IPC bridge, including cancel and resume | 4–5 |
| **M4. Authorization + elevation + cutover phase** — **done** | `Authorization` type, page 9, elevated relaunch and handoff, cutover tasks, final gate, health baseline + post-check | Dry-run integration test of the full cutover phase. Unit tests: authorization can't be created without confirmation, isn't persisted, and is bound to its run/paths | 4–6 |
| **M5. Failure handling** — **done** | restart-on-early-failure, auto-rollback policy, Resume page paths, finish/finalize | Injected-failure tests at each cutover task (dry-run plus fake trees) | 3–4 |
| **M6. Real-world rehearsal** — **next** | end-to-end on a **Windows VM** with a real older XAMPP, sample WordPress sites, and a renamed-services variant. Run it with the VM's antivirus **on**, so a quarantine shows up here rather than on a user's machine. Builds are unsigned (Q8), so expect a detection: record which product flags what, then exclude only the app's folder for the run | Two clean runs, one forced-failure run that rolls back cleanly, measured downtime recorded in docs | 2–3 |

**Total:** roughly 24–33 days.

**Order:** M0 first. It fixes a real bug in the current wizard and unblocks everything else. M1–M3 can then proceed without touching production at all. M4–M5 are where the production risk lives, and M6 is the only real proof.

### Testing rule (unchanged from today)

Automated tests must never perform live production actions on the dev machine, which runs real XAMPP services. Every live-path test runs either in dry-run mode or against fake trees with fake service names. The **only** live end-to-end run is M6, on a disposable VM with a snapshot taken first.

---

## 10. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Automation removes the human who used to notice "this looks wrong" between steps | Severe | Blocking gates (§3.2), semantic config validation (§3.1), health baseline/compare (§3.6), page-8 diff review (Q4) |
| Long downtime on large `htdocs` | High on big installs | Measured estimate shown on page 9; same-volume rename optimization (§7) |
| UAC/elevation handoff bugs (state lost between instances) | Medium | Single source of truth is the run file; the elevated instance only reads it; covered in M4 tests |
| Custom configs silently lost | High for sites with vhosts | Q4 carry-over + mandatory diff acknowledgement |
| Rollback itself fails (locked files, services refuse to start) | Severe | Existing warning collection; Finish page gives explicit manual instructions and log paths; the rollback folder is never auto-deleted |
| Users treat "Finish" as "safe to delete the rollback folder" | Medium | Rollback stays available until an explicit **Finalize**, which states plainly what it removes |
| Antivirus quarantines the unsigned app (already seen: ESET "ML/Augur" on a dev build). Mid-cutover, a quarantined binary could stop the upgrade past the point of no return | High | No code signing (Q8: releases ship unsigned, so this risk stays open); M6 with antivirus on; report false positives to vendors; warn anyone given a build. The run file and `promote-incomplete.json` marker already let a restarted app find a half-finished promote and offer rollback |
