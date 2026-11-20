**Resolved 2026-11-10 (version 1.0.0):** the wizard now has a `HandleCorruptDatabases`
step (repair via `mariadb-check`/`mysqlcheck --auto-repair`, or exclude with an
explicit confirmation that still counts as a full backup —
`BackupScope::FullExceptConfirmedCorrupt`) and a `ReviewServiceRegistrations`
step, both running before the pre-flight gates. See
[docs/CUTOVER_WIZARD.md § Corrupt databases and service registrations](../CUTOVER_WIZARD.md#corrupt-databases-and-service-registrations)
for how to use them, including from a session Automatic upgrade already
advanced past them (CLI `--step <name> --force-step`, or the GUI's "View/run
a step out of sequence" under Advanced → Cutover wizard → More tools). This
doc is kept for the original incident context below; the decision it asked
for is made — repair/exclude is implemented, not a gate-semantics change.

# Next session: cutover blocked on "Backup verify"

## What happened

Preparation finished and the cutover wizard's pre-flight gates ran, but stopped
with a **NO_GO**:

```
Run the pre-flight gates: phase gate blocked: pre-flight gates NO_GO
(Backup verify: one or more database exports failed verification);
see C:\Users\Adem\AppData\Local\xampp-toolbox-work\reports\CutoverGates-20261109-210425\gates-report.json
```

Full gates report pasted into the conversation on 2026-11-09 — the only
`BLOCKER` is **Backup verify**. Everything else passed or is just a REVIEW/INFO
note (service backup not yet run, Apache `Include` nesting to eyeball, 2
Windows service registrations referencing the production path, cold DB
snapshot not taken yet — none of those block by themselves).

## Root cause (confirmed in code, not a bug)

The backup's database exports are genuinely, permanently broken for **16
databases** (same ones seen in earlier runs): `mysqldump` fails with

```
Couldn't execute 'show create table `<table>`': Table '<db>.<table>' doesn't
exist in engine (1932)
```

This is real MyISAM/InnoDB-level table corruption in the production MariaDB
data files — not something this tool caused, and not fixable by rerunning the
backup.

**`allow_partial_backup` does not help here, by design.** Preparation's own
`VerifyBackup` task does respect `allow_partial_backup` (that's the cache bug
fixed in 0.13.17 — see the `backup_still_verified` fix in `src/verify.rs`), so
preparation can complete and reach manual testing / rehearsal despite the 16
failed exports. But the **pre-flight gates** (`src/cutover.rs:281-316`,
`"Backup verify"` check) and **Promote** (`src/cutover_wizard/steps.rs:1224`,
`:2374`) both call `usable_for_full_upgrade(false)` — the `false` is
hard-coded, ignoring the run's `allow_partial_backup` setting. The comment at
`cutover.rs:281` says why: *"Same rule as promote, so the gates can't pass a
backup promote refuses."* Production cutover intentionally always requires a
full, complete backup, regardless of what was accepted to get through
rehearsal.

So: this is not a regression from the 0.13.17 changes, and not a bug to fix —
it's the tool correctly refusing to cut over to production without a backup
that actually covers every database.

## Decision needed next session

To get past this gate, pick one:

1. **Repair the 16 corrupted databases in production** (e.g. `CHECK TABLE` /
   `REPAIR TABLE`, or dump-and-reimport the affected tables) so `mysqldump`
   succeeds for all of them, then re-run the backup + verify.
2. **Exclude those 16 databases** from the backup via `exclude_databases` in
   the autopilot inputs, if an upgrade without them is acceptable — but check
   first whether `BackupManifest::scope`/`is_full_install_scope()` still
   counts an exclusion-based backup as "full install" for the gate (haven't
   verified this — may still block for a different reason: the "scope" would
   likely read `SelectedDatabases`/`Unrecorded` rather than `AllDatabases`,
   which `usable_for_full_upgrade` also requires via `full_install`).
3. **Accept the risk and look for a way to override the gate for just those
   databases** — not currently supported; would be a real feature/behavior
   change to `cutover.rs`'s gate, not a quick fix, and changes what "safe
   cutover" means for this tool. Needs explicit discussion before touching it.

The 16 affected databases (from the latest verify report):
`a11ybytes2017`, `a11ycamp2018`, `a11ymelb`, `agov`, `anchor`,
`blindspe_wp37`, `cake_timesheet`, `cmsbox_projectpier`, `cmsbox_wp`,
`magento`, `rcw_noac`, `rcw_wsd`, `scljefcc_joomla25`, `scljefcc_wordpress`,
`statusnet`, `usability_db`.

## Also worth a look next session

- **Service backup** is still just a REVIEW note ("run:
  `xampp-toolbox cutover backup-services`") — needs to be run before promote
  will accept it, independent of the blocker above.
- **Cold DB snapshot** hasn't been taken yet; required by Promote, taken after
  production stops.
- Two Windows service registrations still reference the production path
  (REVIEW, not blocking) — worth eyeballing before cutover.
