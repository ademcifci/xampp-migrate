# Put the old XAMPP back after Finalize: plan

> **Status:** not started. A plan written on 2026-11-21 against 2.0.35, to pick up later. Line numbers below are from that version, so check them again before starting.

## 1. Short answer

Today, a finalized full upgrade shows:

> Finalized. Your old install is still in `<rollback folder>`, but it can't be switched back to any more; delete it when you no longer need it.

This feature lets the operator put that old install back for as long as the folder still exists. It's a **downgrade of the stack, not a time machine**. The old Apache, PHP, MariaDB and phpMyAdmin come back. By default the operator's **current** sites and databases come with them, so nothing they did since the upgrade is lost.

That default is the whole point. Before Finalize, rollback is quick and the data loss is small, because the operator is still in the maintenance window. Weeks after Finalize, the old folder's `htdocs` and `mysql\data` are weeks out of date. A plain swap back would silently throw away everything since. Rollback refuses after acceptance today for exactly this reason ([steps.rs:2260-2268](../src/cutover_wizard/steps.rs#L2260-L2268)).

So the new flow is:
1. Back up the current install.
2. Export every database from the current server.
3. Swap the folders, reusing the journalled rename and service code the existing rollback uses.
4. Bring `htdocs` and the databases forward into the restored install.
5. Check the sites.
6. Keep the displaced newer install, so the operator can go back to it by hand.

## 2. What exists today

| Piece | Where | Reuse |
| --- | --- | --- |
| The Finalized message and Finished page | [ui/src/autopilot.ts:1566-1596](../ui/src/autopilot.ts#L1566-L1596) (`renderFinish`) | Replace the note with an entry point to the new flow. |
| Finalize | [src/autopilot/cutover.rs:660-804](../src/autopilot/cutover.rs#L660-L804) (`finalize_with`) | Sets `finalized_at`, calls `accept_promoted_install`, and optionally deletes the old install. Unchanged, apart from recording the old folder's identity (§5.1). |
| The acceptance gate | `CutoverWizardSession::accepted_at` ([session.rs:222-225](../src/cutover_wizard/session.rs#L222-L225)). Set by `accept_promoted_install` ([steps.rs:381](../src/cutover_wizard/steps.rs#L381)). Refused by `run_rollback_with` ([steps.rs:2260](../src/cutover_wizard/steps.rs#L2260)) and by `run_step_locked` for Stop and Promote ([steps.rs:184](../src/cutover_wizard/steps.rs#L184)). | Keep it. The new flow is a separate, explicit path, not a way around this gate. |
| Production rollback | `run_rollback_with`, `restore_rollback_files` and `RestoreJournal` ([steps.rs:2232-2560](../src/cutover_wizard/steps.rs#L2232-L2560)) | The core swap: stop services, check quiescence, rename production to a unique sibling, rename the old folder into place, journal, start services. Its directory-identity checks (`original_directory_id`) are exactly what's needed. |
| Folder identity | `safety_io::directory_id`. The maintenance record stores production's ID at the stop ([maintenance.rs:105](../src/cutover_wizard/maintenance.rs#L105)), and a same-volume rename keeps it. | Use it to prove the old folder is still the one that was set aside (§5.1). |
| Dump before rollback, with a copy for an older MariaDB | `rollback_dump_plan` and the dump code in [mariadb_update/switch.rs:1159-1200](../src/mariadb_update/switch.rs#L1159-L1200). It removes the sandbox-mode first line and rewrites `utf8mb4_uca1400_*` to `*_unicode_520_ci` (see [MARIADB_ONLY_MODE_PLAN.md §5.6](MARIADB_ONLY_MODE_PLAN.md)). | Exporting from the current server and importing into the restored, older one. |
| Backups | `backup::run_backup`. Free-space checks, bounded writer, `HOW-TO-RESTORE.txt`. | A required fresh backup before anything stops. |
| Recovery copy | `recovery_copy.rs`. Starts a stopped MariaDB folder on a test port to export from it. | The fallback route for data in the displaced install (§5.6). |
| Retained component copies | `component_swap::retained_component_dirs` ([component_swap.rs:478](../src/component_swap.rs#L478)) | Blocks the flow while the current install holds `php-previous-*` and similar (§4). |
| Install registry and locks | `install_registry::claim`, `safety_io::operation_lock`, the run lock | As for every production change. |
| Local domains and HTTPS regeneration | `local_sites` and `local_https` ("Regenerating Local domains configuration") | Re-applies them to the restored install (§5.5). |
| Run history | `component_swap::archive_history` moves `autopilot-run.json` into `reports\` when a new preparation starts ([prepare.rs:285](../src/autopilot/prepare.rs#L285)). | Decides how long the offer lasts (§4). |

## 3. Scope

**In scope (first version):**
- The **full upgrade** only (Automatic mode, and the same session in Advanced mode).
- Only the **most recent** finalized run in the work folder, while its old folder exists and is provably the same folder.
- Bringing forward: `htdocs` (default on), all databases (default on, or the operator picks which), and local domains and HTTPS (re-applied).

**Out of scope (later, if wanted):**
- The component modes (PHP only, MariaDB only, phpMyAdmin only). Their Finalize also keeps `*-previous-*` folders. The same idea applies, with a smaller blast radius. See §9.
- Going back to the newer install again. The displaced tree is kept and named, but switching to it is by hand (or another run of this flow in reverse, later).
- Downgrading to a version that wasn't kept: a fresh install of an older XAMPP. That's a different feature: a full upgrade whose target is older. Preflight refuses that today on purpose (old MariaDB programs on newer data).
- An upgrade whose old install was deleted at Finalize. There's nothing to put back, and the backup is the route (`HOW-TO-RESTORE.txt`).

## 4. When it's offered

The **Finished** page offers **Put my old XAMPP back** after Finalize only when **all** of the following hold. Each failure gets its own sentence on the page, not just a hidden button.

1. The run is finalized, not a rehearsal, and `old_install_deleted` is false.
2. The run is still the current `autopilot-run.json`. Starting a new preparation archives it, and that ends the offer. This keeps the chain to one generation: never three installs deep.
3. The old folder exists at `rollback_root`, its directory ID matches the one recorded at Finalize (§5.1), `discover::is_probable_xampp` holds, and the versions read from it match what the run recorded as the old stack.
4. Nothing else is open on the install. No component journal is open, and no component switch is waiting to be finalized (`component_swap::ensure_no_full_upgrade_open_for` and its siblings). No other work folder holds state for it (`install_registry`, `Scope::Upgrade`).
5. The **current** install holds no retained component copies (`retained_component_dirs`). They would leave with the displaced tree, and the operator would lose track of them. That's the same reason the full upgrade refuses them today ([OPERATOR.md:78](OPERATOR.md)).
6. Enough free space for the backup and the exports. The swap itself is two renames on one volume.

If a component update was **finalized after** the full upgrade, for example PHP 8.2 to 8.4 last week, it's allowed. The review must say plainly that the restored install has the *old* PHP, MariaDB or phpMyAdmin, not the one updated since. Find these from the component history files with timestamps after `finalized_at`.

## 5. Design

### 5.1 Recording the old folder at Finalize

`finalize_with` records `old_install_directory_id` (from `safety_io::directory_id(&rollback_root)`) and `old_install_versions` (Apache, PHP, MariaDB, phpMyAdmin) on the run's cutover record. Both are `#[serde(default)]`.

Older runs have neither:
- The ID can come from the maintenance record's `directory_id`, if it's still on disk. That's production's ID at the stop, and the rename kept it.
- Otherwise the offer is refused for that run, with "this upgrade was finalized by an older version of XAMPP Toolbox, so its old install can't be confirmed; restore from the backup instead". Don't guess.

### 5.2 Review (read-only)

A `restore_previous_plan(work_root)` command returns:
- the versions now, and the versions it would go back to
- what comes forward, and what doesn't:
  - **comes forward:** `htdocs`, the chosen databases, local domains and HTTPS
  - **doesn't:** Apache, PHP and MariaDB settings changed since the upgrade (`httpd.conf`, `php.ini`, `my.ini`, extensions), component updates made since (named, with dates), and phpMyAdmin settings
- a **compatibility check** for each database, against the *older* MariaDB:
  - collations or features newer than the old server (`uca1400`, and new column types), using the same rewrite and refusal rules as the MariaDB-only rollback dump
  - the size of each database, and an import-time estimate
- the `htdocs` size, and whether any links inside it would need to be made again (reuse the promote's link handling)
- the backup that will be taken, its size and where it goes

The page shows this, with three choices:
- **Bring my sites (htdocs) forward:** on by default.
- **Bring my databases forward:** All (default), Choose, or None. "None" says in one sentence that every database goes back to how it was at the upgrade, and that the export is kept in the backup.
- **Re-apply my local domains and HTTPS:** on by default. Shown only when there are any.

### 5.3 Authorisation

This uses the same pattern as **Ready to upgrade**:
- administrator rights
- a "reviewed what comes forward and what doesn't" checkbox
- the XAMPP folder typed exactly

It's used for that one attempt and never saved. CLI: `xampp-toolbox upgrade restore-previous --work-root … [--databases all|none|<list>] [--no-htdocs] [--no-local-config] --approve`, behind `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES` as the CLI's other production changes are.

### 5.4 The restore (a task list with a journal)

Steps 1 to 3 run with services up and can be cancelled. Step 4 is the point of no return.

1. **Fresh backup** of the current install: `run_backup` with the files and every database. Required, even if a recent one exists, because it's the only copy of "now" that the old server can read. If the export fails, stop here, as the MariaDB switch's backup-first does.
2. **Export for the old server.** For each chosen database, make a second copy of its dump from step 1 for the older MariaDB, using the MariaDB-only rollback's rewrite. A database the review flagged as unrewritable blocks here, unless the operator chose to leave it behind.
3. **Pre-stop checks.** These are the existing rollback gates: no program running from either tree, the identity check (§5.1), and the free-space check again.
4. **Journal `Started`.** Stop Apache, then MariaDB (`MARIADB_STOP_TIMEOUT`). Check quiescence (`rollback_mysqld_block_reason`). Rename production to a unique sibling `<name>-displaced-<time>`, then the old folder into place. This is `restore_rollback_files` with its own journal file, so a crash is recovered the same way.
5. **Bring `htdocs` forward.** Rename the restored install's own `htdocs` to `htdocs-at-upgrade-<time>` *inside* the restored install. Then robocopy the displaced install's `htdocs` into place (`/XJ`, then re-create recorded junctions, as the promote does). Journal it. A failure here puts the restored install's own `htdocs` back and carries on with the old sites, telling the operator.
6. **Start MariaDB** (the old version, on its old data). For each chosen database: drop it, then import the step-2 copy with `--max-allowed-packet=1G` after `SET GLOBAL max_allowed_packet` (as in the manual restore guide). Import into the old server only. Never point the old server at the newer data files. Record each database's result. A failed import leaves *that* database as it was at the upgrade, and the report names it with the dump file to retry by hand.
7. **Accounts.** Don't import the `mysql` system database across versions ([OPERATOR.md § Restoring](OPERATOR.md#restoring-a-standalone-backup-by-hand), step 3). The old server keeps its accounts from the upgrade time. Compare the WordPress sites' `DB_USER` logins (as `mariadb_update` prepare does) and list any account that exists now but not in the restored server, with a "recreate it" note. Don't recreate accounts automatically in the first version.
8. **Local domains and HTTPS.** If chosen, regenerate them against the restored install. The work folder's local config is the source of truth, and the hosts block and the trusted certificate are machine-level and unchanged. If not chosen, remove the app's include lines from the restored `httpd.conf`, if the old install had none.
9. **Start Apache. Health check** against the baseline the run recorded, plus a fresh probe of each local domain. A failure doesn't roll anything back automatically, because going "back" again means another swap. Say exactly what failed, and offer the same Keep/Undo choice the upgrade's site check offers (§6).
10. **Finish.** Mark the run `RestoredAfterFinalize` with the time, the displaced path and each database's result. Clear the offer. The Finished page then names the displaced install and offers to delete it, with a typed confirmation, as Finalize does for the old install.

### 5.5 Local domains and HTTPS

Nothing machine-level needs undoing:
- The hosts file block is per install and points at 127.0.0.1.
- The trusted local authority is the same.

What changes is the Apache side. The restored install's `httpd.conf` and `httpd-ssl.conf` are as they were at the upgrade. Step 8 runs the existing "regenerate" path, so the restored Apache serves the same names. If regeneration refuses (for example, the old Apache lacks a module the generated config needs), step 8 fails cleanly before Apache starts. The report then says to remove the domains or keep the newer install.

### 5.6 The displaced install

Keep it as `<xampp>-displaced-<time>`, next to the restored install on the same drive:
- It isn't in any backup, and the step-1 backup is what holds its data. Say both on the Finished page.
- It sits next to the XAMPP folder, not inside it, so a later full upgrade won't move it into its rollback folder. The later upgrade's preflight should still mention it, as "an earlier install is still kept at …", so it isn't forgotten.
- If the operator wants rows from it later, **recovery copy** already accepts a stopped install folder. Name that on the page.

## 6. Failure handling

| Where it fails | State | What the app does |
| --- | --- | --- |
| Steps 1–3 | Nothing stopped | Report, change nothing, offer to try again. |
| Step 4, before the first rename | Services stopped | Start them again, as the rollback does today. |
| Step 4, between the renames | Journal says which rename happened | `restore_rollback_files` recovery: finish or undo the renames from the journal, then start the services. |
| Step 5 | Restored install, own `htdocs` set aside | Put its own `htdocs` back, carry on, and report that the sites are from the upgrade time. |
| Step 6, one database | Old server running | That database stays as at the upgrade. Report it with its dump file. Carry on with the others. |
| Step 8 | Apache not started | Report it, leave Apache stopped, and offer **Keep the old install without local domains** or **Go back to the newer install**. |
| Step 9 | Sites unhealthy | Offer **Keep anyway** (records the acceptance) or **Go back to the newer install**. That's the same swap in reverse, using the displaced folder's recorded identity, and journalled too. If it's left out of the first version (§10 question 4), offer only **Keep anyway**, and say how to rename the folders back by hand. |
| Crash anywhere after step 4 | Journal | The app's existing **Recover** screen picks it up: one journal per step, as in the component modes. |

## 7. UI and docs

- **Finished page:** replace the Finalized note with "Your old install (XAMPP *x.y.z*) is still in `<folder>`. **Put my old XAMPP back** returns to it and brings your sites and databases forward." Or one sentence saying why it can't be offered (§4).
- **New pages:** Review (§5.2), then Ready (§5.3), then Restoring (task list with `Step n of 10`, Cancel disabled from step 4), then Finished (results per database, the displaced install, delete it).
- **Accessibility:** follow the existing patterns. Focus moves to the page title and to the error summary, the task list uses `aria-current="step"`, `<progress>` has a name, and the choices are real form controls with hints.
- **Docs to change when it ships:**
  - [GUI.md](GUI.md): Automatic mode and the command table
  - [OPERATOR.md](OPERATOR.md): line 61, "Rollback production refuses from then on"
  - [CUTOVER_WIZARD.md](CUTOVER_WIZARD.md)
  - [AUTOMATED_MODE_PLAN.md](AUTOMATED_MODE_PLAN.md)
  - [FEATURE_MATRIX.md](FEATURE_MATRIX.md)
  - the Finalize confirmation text: it can say the old install can still be put back
- **Advanced mode:** `RollbackProduction` keeps refusing after acceptance, and its message points to the new flow.

## 8. Milestones

Each one ends with clippy, the full test suite and the UI smoke passing. Use the lean DB testing rule: MariaDB programs plus a tiny data folder, never a whole XAMPP or real data, and never `D:\xampp`.

| Milestone | Work | Done when |
| --- | --- | --- |
| **M0. Prove the data path** | Off-tree experiment. Take a tiny 10.4 install upgraded to the current XAMPP's MariaDB, and write rows, a new table and a new database on the newer one. Dump them, rewrite them for 10.4, and import them into the old one. Include a `uca1400` table, a view with a `DEFINER`, a trigger, a routine and an event. | Every case either imports or is named by the review as needing attention. Write up the rules that come out of it in this file. |
| **M1. Record and offer** | §5.1 fields at Finalize, the fallback to the maintenance record, `restore_previous_plan` (read-only), and the §4 gates, each with a test. | The Finished page shows the offer, or the precise reason, for each gate. |
| **M2. Swap and `htdocs`** | Steps 3–5 and 9–10, with journals. Reuse `run_rollback_with` and `restore_rollback_files` with a new journal path and the acceptance gate left in place. | Unit tests with fake services cover each crash point in §6. A dry-run report lists the planned commands. |
| **M3. Databases** | Steps 1, 2, 6 and 7. | Imports report per database. Unrewritable cases block in the review, not mid-restore. |
| **M4. Local config and UI** | Step 8, the pages in §7, and the CLI command. | UI smoke covers the review choices, the typed confirmation, Cancel turning off at step 4, a per-database failure, and the "go back to the newer install" offer. |
| **M5. Docs and audit** | §7 docs, a readiness audit pass on the feature, and a VM rehearsal added to [PRODUCTION-LAUNCH-GATE.md](PRODUCTION-LAUNCH-GATE.md): upgrade, finalize, change sites and data, restore. | Audit findings are fixed or recorded. The VM rehearsal passes. |

## 9. Later: the component modes

PHP-only, MariaDB-only and phpMyAdmin-only Finalize also keep the old folder (`php-previous-*` and similar). The same offer would work there:
- **PHP and phpMyAdmin:** no data moves. It's a swap with `php.ini` or `config.inc.php` carried forward, close to what each mode's rollback already does. Probably the cheapest win.
- **MariaDB:** the same data problem as §5.4 steps 1, 2 and 6, but per folder. The MariaDB-only rollback already has `--dump-first`, so mostly the gate after Finalize needs relaxing behind the same review.

Do these after the full upgrade version has shipped, reusing its review and data code.

## 10. Questions for the owner before starting

1. Should `htdocs` and the databases come forward by default? The plan assumes yes, because the operator wants the old stack back, not their sites rewound. "None" is still offered.
2. How long should the offer last? The plan ends it when a new preparation starts. An alternative is a time limit, for example 30 days, after which the old folder is more likely to surprise people.
3. Should the first version create missing database accounts automatically (§5.4 step 7), or only list them?
4. Should **Go back to the newer install** be in the first version, or left to a manual rename plus a later version?
5. Component modes (§9): together with the full upgrade, or after it?
