# Production readiness audit, pass 16: XAMPP Toolbox 2.0.15

Date: 2026-11-21. Source: HEAD `c328cba` (clean working tree). The release files were built from `8d02489`. Since then only `release-hashes.json` and `NEXT_SESSION.md` have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL, HIGH or MEDIUM issue found.** On the code side, 2.0.15 is fit for the VM qualification run and, once that passes, for release. None of the three findings can damage an install or lose data.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 0 | none |
| LOW | 3 | L1 to L3 |

- **L1:** the backup's copy of the Local HTTPS private key loses the private permissions the app gives the live key. This matters only when the work folder isn't the default one.
- **L2:** the work folder grows with every backup, and nothing tells the user which backups are still needed. A user cleaning up by hand can delete the only copy of their database users and grants.
- **L3:** one accessibility best-practice item. The automated scan found nothing else.

This pass went to the parts no recent pass covered in depth, and it added the first automated accessibility scan of the GUI.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor any real XAMPP was touched.
- `cargo test --workspace`: **1,096 passed, 0 failed, 18 ignored**. This matches the 2.0.15 build record.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as before (`chrono`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib`, `rustix`). Its yanked-crate check timed out against the registry. That check is informational only.
- I recomputed the SHA-256 of every file in `release\`:
  - All five match `release-hashes.json` (`commit 8d02489`, `dirty: false`, `msi_payload_matches_exe: true`).
  - `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.15.exe`.
- **Accessibility scan (new).** I ran axe-core 4.10.2 against the real frontend in headless Chromium. It was served by `vite`, with the Tauri bridge mocked the same way `ui-tests/smoke.mjs` does it. The scan used the WCAG 2.0, 2.1 and 2.2 A/AA rules plus axe's best-practice rules. It covered 11 screens, reached through their real buttons:
  - the menu
  - Automatic, Advanced, Update part of XAMPP
  - Local HTTPS, Local domains, Settings
  - Run a step out of sequence
  - PHP only, MariaDB only, phpMyAdmin only

  The only result was L3, on every screen. The script and its results are in the session scratchpad, not the repo.

**Checked by reading:**
- **Promote** (`cutover_wizard/steps.rs`, `run_promote` through `promote_after_rename`, plus the marker and recovery helpers):
  - the order of the gates
  - the htdocs resync and its reconciliation
  - the free-space check
  - the incomplete marker written before the rename
  - the panic-guarded copy section
- **Robocopy wrapper** (`jobs.rs`):
  - `/MIR` with `/XJ`
  - the shallow link scan
  - the exclusions for component remnants
  - the summary parser, including translated logs and appended `/LOG+`
  - `require_robocopy_integrity`
- **PHP switch** (`php_update/switch.rs`, `run_php_switch`):
  - the checks before the copy, and the running-program check
  - the journal steps
  - the panic-guarded swap
  - the website version and regression checks
  - automatic rollback
- **SQL export** (`jobs.rs`, `mysqldump_database_from`):
  - the flags: `--single-transaction --routines --triggers --events --hex-blob --default-character-set=utf8mb4`
  - the guard against names that start with `-`
  - the `.partial` file and the completion-trailer check
- **Database credentials** (`production_endpoints.rs`, `configure_client_for`):
  - the password goes through a `--defaults-extra-file`, never `argv`
  - `MYSQL_PWD` is removed
  - GUI passwords are registered for log redaction
- **ZIP extraction** (`stage.rs`):
  - entry-name rules, including device names, ADS colons and trailing dots
  - normalized-path containment
  - the declared size, and the actual bytes written checked against it
- **Local HTTPS authority** (`local_https/cert.rs`, `apply` in `local_https/mod.rs`):
  - `pathlen:0`
  - name constraints for every kind of name
  - the authority key is never serialized
  - the server key is written with `atomic_write_private`
- **Hosts file** (`local_sites/hosts.rs`): encoding detection and round trip, the read-only refusal, and the marker-block integrity checks.
- **Downgrade blockers** for MariaDB (`mariadb_update/mod.rs`, `prepare.rs`).
- **Tauri surface:**
  - CSP
  - capabilities (`core:default`, `dialog:default`, `opener:default` only)
  - `withGlobalTauri: false`
- **Work-folder defaults** (`lib.rs::default_work_root`, `autopilot_commands.rs::suggest_inputs`) and the folder warnings in pre-flight.
- **Retention:** diagnostics log pruning, snapshot pruning, and the backup and uninstall guidance in `docs/OPERATOR.md`.

**Not read closely.** I didn't reread the MariaDB and phpMyAdmin switches, tablespace and storage repair, Automatic mode's executor, or `carry_forward.rs` line by line. Passes 9 to 15 covered them, and 2.0.15 didn't change them. A clean result here doesn't mean they're sound.

## LOW

### L1. The backup's copy of the Local HTTPS private key takes the work folder's permissions

- **Where:**
  - `src/jobs.rs:588`, `robocopy_backup_files`, which copies with `/COPY:DAT` (no `S`)
  - `src/backup.rs:627`, which calls it for the whole install apart from `mysql/data` and `tmp`
  - for contrast, `src/local_https/mod.rs:914` writes the live key with `safety_io::atomic_write_private`, and `carry_forward.rs` and `production_backup.rs` restrict their copies the same way
- **What:**
  1. The app goes out of its way to keep `apache\conf\ssl.key\server.key` readable only by SYSTEM, Administrators and the current account. The comment at `safety_io.rs:210` gives the reason: "XAMPP's folder often lets every signed-in user modify it".
  2. The file backup then copies that key into `backups\<timestamp>\files\...` with robocopy `/COPY:DAT`. Without the `S` flag the copy doesn't keep its ACL. It takes the backup folder's inherited permissions instead.
  3. With the default work folder (`%LOCALAPPDATA%\xampp-toolbox-work`), the inherited permissions are private to the account, so nothing changes.
  4. With a work folder the user picked at a drive root, such as `D:\xampp-toolbox-work`, Windows' default root ACL usually gives the local Users group read access. The key copy is then readable by every account on the machine. The same holds for the full SQL dumps, which include the `mysql` system database and its password hashes, and for the cold database snapshot.
  5. The GUI nudges users that way. When the work folder is on a different drive from XAMPP, pre-flight and `autopilot_validate_inputs` warn about it. A user with XAMPP on `D:` then moves the work folder to `D:`, often at the root.
- **Why LOW and not MEDIUM:**
  - It needs a non-default work folder and a second account on the machine.
  - For the dumps and snapshot it adds little exposure: the live `mysql\data` and `wp-config.php` files usually sit under XAMPP's own folder with the same broad permissions.
  - Only the key gets weaker protection than the app gives it elsewhere. The rest is consistent with how XAMPP itself is installed.
  - I inferred the drive-root permissions from Windows defaults. I didn't check them on a real machine.
- **Fix:** pick one of these.
  1. **(Preferred)** When a backup folder (`backups\<timestamp>`) or the wizard's snapshot folder is created, call `safety_io::restrict_to_owner_and_admins` on it. Anything copied in afterwards then inherits the private ACL. This needs one helper where `backup.rs` creates the folder, and the same in `cutover_wizard/steps.rs` for `mysql-data-recovery`. Add a test that reads the SDDL back, as `production_backup.rs` already does.
  2. Or restrict the whole work folder when the app first creates it. This is broader, and it changes things for users who share a work folder between accounts on purpose.

  Either way this changes `src/`, so it needs a version bump and a rebuild with `scripts\build-gui-release.ps1`.

### L2. The work folder only grows, and nothing says which backups are still needed

- **Where:**
  - `src/backup.rs`: every run makes a new `backups\<timestamp>` holding a full copy of the install (everything but `mysql\data`) plus SQL dumps of every database
  - nothing in `src/` or the GUI ever deletes, lists or sizes old backups
  - `docs/OPERATOR.md:119` says only that the work folder "can be many gigabytes and is never removed automatically"
  - `docs/OPERATOR.md:134` says that after `finalize --delete-old`, "Users and grants remain in the SQL backup under `backups/`"
- **What:**
  1. Each full upgrade and each manual Backup makes a full backup. A MariaDB update needs an SQL backup of every database less than an hour old (`OPERATOR.md:125`), so in practice it makes a new one too. A user who keeps their stack current adds several GB to `%LOCALAPPDATA%`, which is on `C:`, each time. I didn't measure the per-run size; it is roughly the install minus `mysql\data`, plus the dumps.
  2. The free-space checks then refuse the next backup, so this fails safe, but the refusal is the first time the user hears about it.
  3. At that point the obvious step is to delete old folders under `backups\` by hand. Nothing tells the user that:
     - the folder `latest-backup.json` points to is the one Promote verifies before it changes anything (`steps.rs:1498`). If it's deleted, Promote refuses, which is safe, but the user won't know why.
     - after a finalize with `--delete-old`, the newest SQL backup is the only remaining copy of the old server's users and grants. `OPERATOR.md:134` says so, but only in the CLI section.
- **Why LOW:** nothing is lost unless the user deletes by hand, and every gate refuses rather than proceeds without its backup. The cost is disk usage, plus a confusing manual cleanup.
- **Fix:**
  1. **Docs, before release:** add a short "Freeing space in the work folder" section to `OPERATOR.md` and the GUI guide. Cover:
     - which folders are safe to delete: `backups\` older than the one `latest-backup.json` names; the downloads and staged copies once no update is open
     - which to keep: the newest backup while any update is unfinalized, and after a finalize that deleted the old folder
  2. **Later (optional):** show the work folder's size and the backup count in Settings. A "Delete older backups" action that keeps the pointed-to backup and any backup an open journal names would remove the guesswork. This is new behaviour, so treat it as a feature, not a release blocker.

### L3. The visually hidden page heading sits outside every landmark

- **Where:** `ui/index.html:10`: `<h1 class="visually-hidden" id="app-title">XAMPP Toolbox</h1>`. It comes before the skip link and the first `<header>`/`<main>`.
- **What:** axe reports `region` ("All page content should be contained by landmarks", moderate, best-practice) on all 11 screens, and only for this element. Screen-reader users navigating by landmark skip the app's name. That does little harm, since the window title says the same. It is not a WCAG 2.2 A/AA failure.
- **Fix:** move the `h1` inside each screen's `<header class="app-header">`, or wrap it in a `<header>` of its own. Re-run the axe scan afterwards to confirm the result is clean.
- **Coverage note:** the scan saw each screen in its initial state with empty data, because the mock returns nothing for each call. It didn't see results tables, progress, errors, confirmation dialogs or mid-run Automatic mode states. A clean scan here doesn't replace a keyboard and screen-reader pass on the VM. If you want automated coverage of those states, the existing `ui-tests/smoke.mjs` scenarios already reach them: inject `axe.min.js` (as a dev dependency) at their checkpoints and fail on any WCAG A/AA violation.

## Checked and found sound

- **Promote:**
  - Every gate runs before the rename: the snapshot, the backup verification, both services stopped, free space for both copies, uncarried htdocs links and the htdocs reconciliation.
  - The incomplete marker is written atomically before the rename, and the swap is refused if it can't be written.
  - After the rename, the copies are uncancellable and panic-guarded, and any failure writes the marker with a "run Rollback production" instruction.
  - `marker_is_stale` only clears a marker when no rename can have happened.
- **Robocopy:**
  - The summary parser takes the last summary in an appended log and falls back to position for translated labels.
  - A summary it can't read blocks, and so does any failed file.
  - The exclusions for component remnants are full top-level paths, so a site folder named `php-previous-x` isn't excluded.
- **PHP switch:**
  - Before anything is stopped, it checks the Apache config, that the service is running, programs running from `php\`, and free space.
  - Until the journal is saved, the only change is the incoming copy, and it's removed on failure.
  - It checks the website both before and after the switch. That covers the PHP version it reports and any page that loaded before and fails after.
  - A failure after the old folder is moved aside rolls back when automatic rollback is on, and otherwise says plainly whether the sites are down.
- **SQL exports:** routines, triggers and events are included, binary data is hex-encoded, and the character set is explicit. A dump without mysqldump's closing line is refused, and a failed re-dump never replaces a good earlier export.
- **Credentials:** the password is never on a command line or in the environment, and the GUI registers it for log redaction.
- **ZIP extraction:** device names, alternate data streams, trailing dots and spaces, absolute paths and `..` are all refused. Containment is checked after normalization. Both the declared total and the bytes actually written are capped.
- **Local HTTPS:** the authority is limited to `pathlen:0`, name-constrained in DNS, IPv4 and IPv6, and its private key is dropped without ever being serialized. The server key is written with a private ACL.
- **Hosts file:** UTF-8, UTF-16LE/BE and BOM-less UTF-16LE round-trip exactly. An ANSI file is refused instead of being misread. A damaged marker block is refused rather than rewritten.
- **MariaDB:** downgrades and moves to an older line are refused at prepare time and by the full upgrade's blocker. `mariadb-upgrade` runs on the rehearsal copy and after the switch.
- **Tauri:**
  - The CSP is tight: `'self'` only, with `base-uri 'none'` and `form-action 'none'`.
  - The capabilities are `core`, `dialog` and `opener` defaults, with no filesystem or shell plugin.
  - `withGlobalTauri` is off.
- **GUI accessibility:**
  - No WCAG A/AA violations on any top-level screen.
  - The skip link is retargeted to the current screen's `<main>` (`main.ts:1613`).
  - Focus moves to the page title on screen changes in the shared `showPage` helpers.
  - The colour tokens are dark-on-light with strong contrast, and forced-colours mode is handled.
- **Release files:** all five hashes match the record, and the recorded commit is clean.

## Suggested order of work

1. **L2 docs:** before a public release. Documentation only, no rebuild needed.
2. **L1:** with the next code change. It's a small helper call plus a test, then a version bump and a rebuild.
3. **L3:** with the next UI change. Consider adding the axe check to `smoke.mjs` at the same time.

Nothing here adds to the VM checklist in `NEXT_SESSION.md`. If L1 is fixed, add one check to it: with the work folder at a drive root, back up an install that has Local HTTPS set up, then confirm `icacls` on the backup's `server.key` lists only SYSTEM, Administrators and your account.

## Remediation status

All three findings are fixed in source for **2.0.16**. The version is bumped in both Cargo manifests, both lockfile app entries, `package.json`, `package-lock.json` and `tauri.conf.json`. `THIRD-PARTY-NOTICES.txt` was regenerated and is unchanged. Committed and pushed as **`2f84870`**, then built through `scripts\build-gui-release.ps1` with its full gate (1,099 tests passed, 18 ignored; all UI smoke checks passed). `release-hashes.json` records that commit, `dirty: false` and `msi_payload_matches_exe: true`, and all five artifact hashes were recomputed and match.

| ID | Status | Change |
| --- | --- | --- |
| L1 | Fixed | New `safety_io::restrict_dir_to_owner_and_admins`: a protected DACL for SYSTEM, Administrators and the current account, with `OICI` inheritance, so anything created or copied in afterwards (robocopy `/COPY:DAT` included) inherits it. It also applies to anything already inside. `backup::new_backup_dir` calls it on each new backup folder; if that fails, the backup is refused and its empty folder removed. The Cold DB snapshot step calls it on `mysql-data-recovery` before copying. Promote copies the snapshot back with `/COPY:DAT`, so production's own permissions apply there. On a volume without ACLs (`FILE_PERSISTENT_ACLS` unset: FAT32, exFAT), the helper does nothing rather than refusing every backup. Only the backup folder is restricted, not `backups\` or the work folder. |
| L2 | Fixed (docs and hints) | `docs/OPERATOR.md` has two new sections. **Who can read your backups** covers what a backup holds, what 2.0.16 changes, FAT/exFAT drives, and a tested `icacls` line for making older backups private. **Freeing space in the work folder** covers what makes a backup, finishing open updates first, keeping the backup `latest-backup.json` names and the last backup before a finalize that deleted `mysql-previous-*`, and what's safe to delete. The uninstall section links to it. Both work-folder hints in the app (Automatic mode and Settings) now say nothing is deleted automatically, that each backup is a few gigabytes, and to use an NTFS drive if others sign in. `docs/GUI.md` points to the new section. An in-app size view or cleanup action was not added; it stays an optional feature. |
| L3 | Fixed | Each screen's visible `<p class="brand-title">XAMPP Toolbox</p>` is now an `<h1>` inside its `<header>` (12 screens; one is shown at a time). The visually hidden `h1` before the skip link is removed. Nothing referenced its id. The CSS sets size, weight and margin on `.brand-title`, so it looks the same. |

**Tests added:**
- `safety_io::tests::a_private_folder_keeps_new_and_existing_contents_private`
- `backup::tests::what_robocopy_copies_into_a_new_backup_is_private`
- `safety_io::tests::the_volume_of_a_temp_folder_is_known_to_keep_permissions`

The first two start by giving the local Users group inheritable read access with `icacls`, as a drive root does, and check that the setup took. Then they check the result has no `AU`, `BU`, `WD` or `IU` entries. The backup test copies a `server.key` with real robocopy.

**Before and after:** with the `new_backup_dir` call taken out, the backup test **fails**: the copied key shows `(A;OICIID;FR;;;BU)`. With it in, the test passes.

**Verification:** `scripts\check.ps1 -IncludeUiSmoke`, run from `D:\` with a scratch `CARGO_TARGET_DIR`. Nothing in the real XAMPP was touched.
- Workspace tests: **1,099 passed, 0 failed, 18 ignored**. That's three more than 2.0.15: the new tests.
- Clippy with warnings denied, UI typecheck and build, third-party notices, and the packaging, provenance, MSI-payload and Inno regressions: passed.
- npm audit: 0 vulnerabilities. Cargo audit: 0 vulnerabilities, and the same 7 allowed warnings.
- Playwright: **all UI smoke checks passed**.
- The axe scan from this pass, rerun on the changed UI: **0 violations on all 11 screens**.

**Known limit, not fixed:** if the app is elevated with *another* administrator's password (a standard account at a UAC prompt), a backup made in that state belongs to that administrator. The account signed in to the desktop can then open it only through an elevated program, such as the app itself. The app already treats that way of elevating as unsupported for per-account changes (`elevation::require_desktop_account`). Ordinary elevation of the same account is unaffected.

**VM check added** (also in `NEXT_SESSION.md`):
1. Put the work folder at a drive root, on an install with Local HTTPS set up, and back up.
2. Run `icacls` on the backup's `server.key`: it should list only SYSTEM, Administrators and your account.
3. **Open backup folder** should open in Explorer without a permission prompt.
