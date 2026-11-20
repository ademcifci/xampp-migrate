# Production readiness audit, pass 17: XAMPP Toolbox 2.0.16

Date: 2026-11-21. Source: HEAD `79c3b78` (clean working tree). The release files were built from `2f84870`. Since then only `release-hashes.json` and `NEXT_SESSION.md` have changed.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL, HIGH or MEDIUM issue found.** On the code side, 2.0.16 is fit for the VM qualification run and, once that passes, for release. None of the three findings can damage an install or lose data.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 0 | none |
| LOW | 3 | L1 to L3 |

- **L1:** the tablespace-clash repair can't read MariaDB's short codes for accented letters in table names. Such a table gets "repair it by hand" instead of a repair. It fails safe. (Corrected after testing on a server: see the note in L1.)
- **L2:** the README tells users to check a new XAMPP `.zip` in a way that isn't possible.
- **L3:** two release-day details. The `release\` folder holds a file with no recorded hash. Turning on **Check for updates** would ship a binary the VM run didn't test.

This pass reread what pass 16 marked as "not read closely", and checked the pass 16 fixes themselves.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor any real XAMPP was touched.
- `cargo test --workspace`: **1,099 passed, 0 failed, 18 ignored**. This matches the 2.0.16 build record.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as pass 16 (`chrono`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib`, `rustix`).
- I recomputed the SHA-256 of every file in `release\`:
  - All five recorded artifacts match `release-hashes.json` (`commit 2f84870`, `dirty: false`, `msi_payload_matches_exe: true`).
  - `xampp-toolbox.exe` is identical to `xampp-toolbox-2.0.16.exe` (see L3).

**Checked by reading:**
- **The pass 16 fixes** (`2f84870`):
  - `safety_io::restrict_dir_to_owner_and_admins` uses an `OICI` private DACL, and skips FAT32/exFAT volumes.
  - `backup::new_backup_dir` removes the folder and refuses if it can't make it private.
  - The Cold DB snapshot folder is restricted before the copy. Promote mirrors the snapshot back with `/COPY:DAT` (`run_promote_tree`), so live `mysql\data` keeps production's own permissions, not the snapshot's. Nothing renames the snapshot into place.
- **MariaDB switch** (`mariadb_update/switch.rs`, `run_switch`, `first_start`, `rollback_with`, `verify_rollback_source`):
  - every check happens before the stop
  - the incoming copy is removed on any failure before the journal is saved
  - the panic-guarded section
  - "may have run" is recorded before the first start
  - rollback verifies its source folder and version before it stops anything
  - with auto-rollback off, the message says whether sites are down
- **phpMyAdmin switch** (`phpmyadmin_update/switch.rs`): `execute`, `restore`, `finalize`, `ensure_tmp_holds_only_cache`, and the reparse-point and containment checks before each delete.
- **Tablespace-clash repair** (`mariadb_update/tablespaces.rs`): `decide`, `sql_names`, `quoted_table_of`, `reimport`, `check_passed`. See L1.
- **Carry forward** (`carry_forward.rs`):
  - `apply_choices`, `apply_planned`, `copy_tree`, `safe_relative`
  - how a partly applied carry is shown as "not applied" and counted as unsettled
- **Every recursive delete outside tests.** That covers the Automatic executor's test-DB reset, test-site copy and preview reset, carry-forward cleanup, and the old-install delete in `autopilot/cutover.rs::finalize_with`. The old-install delete is guarded by the typed path, both nesting directions, work-folder overlap, an XAMPP-shape check and the retained-component refusal, and it renames the folder before deleting.
- **Operation lock** (`safety_io::operation_lock`): a `Global\` named mutex. An abandoned mutex counts as acquired, so a crashed process never leaves a stale lock.
- **GUI job runner** (`src-tauri/src/commands.rs::run_job_after`): it reserves the job before the prelude, and the slot is cleared even if the worker panics. Close is refused while a job runs (`lib.rs`). `WM_QUERYENDSESSION` is refused with a shutdown reason (`power.rs`).
- **Installers:**
  - the Inno wrapper waits on `XAMPPToolbox.OperationRunning` (`AppMutex`) and maps msiexec exit codes
  - a direct MSI install during a job meets the same end-session refusal, so Restart Manager can't close the app mid-switch without force
- **Elevated relaunch** (`elevated_launch.rs`): the environment variables it can set are allowlisted at both ends, and the DB password never goes on a command line.
- **Downloads** (`jobs.rs::download`, `phpmyadmin_update/artifact.rs`):
  - HTTPS only, including redirects
  - a 1 GB cap on both the declared and the actual size
  - a per-read timeout
  - written to `.part` and renamed only when complete
  - cancellable
  - phpMyAdmin refuses redirects
- **Frontend:** no `innerHTML` or other HTML sink receives data (the one use is a static template). The "Put my old XAMPP back" confirmation says plainly that writes since the upgrade are not brought back, and where they're kept.
- **PHP runtime check:** `php_update/prepare.rs` checks the system `vcruntime140.dll` against the build type (vs16 / vs17) before switching.
- **Repository hygiene:** no credentials, keys or personal paths are tracked. `vm-logs/`, `.local-work/`, `release/` and the old catalog seed are ignored. The only personal identifier in tracked files is the public GitHub handle.

**Not read closely.** `phpmyadmin_update/storage_repair.rs`, the Automatic executor beyond its deletes, `local_sites`, `mariadb_update/prepare.rs` and `php_update/test_instance.rs`. Earlier passes covered them, and 2.0.16 didn't change them. A clean result here doesn't mean they're sound.

## LOW

### L1. The tablespace-clash repair doesn't read MariaDB's two-character name codes

- **Where:** `src/mariadb_update/tablespaces.rs:290`, `sql_names`, used by `decide` (line 248) and `quoted_table_of` (line 316). Its result is the table name that `reimport` passes to `ALTER TABLE ... DISCARD/IMPORT TABLESPACE`.
- **What:**
  1. MariaDB stores a table's files under a "filename-safe" form of its name. The decoder here handles letters, digits, `_` and `@` followed by four hex digits (`my@002dsite` for `my-site`).
  2. MariaDB also has a shorter form. Many common non-ASCII letters, including the accented Latin ones in French, German, Spanish and Turkish names, are written as `@` plus **two** characters. The server tries that form first, and falls back to four hex digits only for characters it doesn't cover.
  3. For a two-character code, `sql_names` takes the next four characters as hex. Usually they aren't all hex digits, so it returns `None`. A clashing file for such a table then gets `Action::Manual`, "its name can't be read safely. Repair it by hand", when it could have been reimported. That is the common outcome, and it is safe.
  4. **Correction (checked on a server after this report was first written).** The first version of this report said a two-character code followed by hex-looking letters could be misread as a different name. That doesn't happen. On a disposable MariaDB 10.11 server, none of the 1,510 two-character codes consists of two hex digits, so the decoder always returns `None` for them and never a wrong name. The server wrote `café` as `caf@0p`, `straße` as `stra@1je`, `Über` as `@1ober` and `şık_ğı` as `@4g@2wk_@2n@2w`. That confirms point 2.
- **Why LOW:** a tablespace-ID clash is already rare. It needs a clash on a table whose name contains such a letter. The result is "repair it by hand", with nothing changed.
- **Fix:** let the server decode instead of reimplementing its tables. MariaDB exposes this encoding as the `filename` character set. Something like `SELECT CONVERT(_filename 'schema' USING utf8mb4), CONVERT(_filename 'table' USING utf8mb4)` returns the real names, and the repair already has a SQL connection at that point. Check the exact syntax on a test server.

  Failing that, have `sql_names` return `None` whenever an `@` is followed by two characters in `0x30`–`0x7F` that aren't followed by two more hex digits. Also return `None` whenever the decoded name doesn't re-encode to the same file name. Add a test with `caf@0j`-style input (whatever the server actually writes for `café`).

  This changes `src/`, so it needs a version bump and a rebuild with `scripts\build-gui-release.ps1`.

### L2. The README's advice for checking a new XAMPP `.zip` can't be followed

- **Where:** `README.md:346`, "Release trust model": "For a build shared outside your machine, compare the SHA256 with apachefriends.org's published SHA1/MD5 by hand before `--approve`."
- **What:**
  - A SHA-256 can't be compared with an SHA1 or MD5.
  - [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) AR-1 records that Apache Friends publishes MD5/SHA1 only for the installer `.exe`, not for the `.zip` the app downloads, and only for the newest versions.

  So a reader who tries to follow the sentence finds nothing to compare against. They may conclude they did something wrong, or that the check passed.
- **Not a finding about AR-1 itself.** The trust-on-first-use decision stands. This is only about the README describing a check that doesn't exist.
- **Fix (docs only, no rebuild):** replace the sentence with what is actually possible. For example: "No independent SHA-256 or signature exists for XAMPP's `.zip`, so the first pin trusts what SourceForge served (see ACCEPTED-RISKS AR-1). If you have a SHA-256 from a source you trust, give it with `--expected-sha256` (or the GUI's Expected SHA-256 field) and the pin is refused if it differs."

### L3. Two release-day details: an unrecorded file in `release\`, and the update check switch

- **Where:**
  - `installer/build-release.ps1:21` writes `release\xampp-toolbox.exe` (the unversioned CLI). `scripts/build-gui-release.ps1` records five artifacts in `release-hashes.json`, and this file isn't one of them.
  - `ui/src/diagnostics.ts:168`: `const UPDATE_CHECK_ENABLED = false;`. `README.md:301` lists turning it on as a step before the first release.
- **What:**
  1. `release\` holds six files, and the hash record covers five. The unversioned `xampp-toolbox.exe` is byte-identical to `xampp-toolbox-2.0.16.exe`, and both the build log and `NEXT_SESSION.md` say so. But if the whole folder is uploaded to a GitHub release, one download has no SHA-256 in the release notes or in `release-hashes.json`. That undercuts the "publish each file's hash" approach that replaces code signing.
  2. Turning on **Check for updates** is a source change, so it means a new version and a new build. If it's flipped after the VM qualification of 2.0.16, the first public binary is one the VM never ran. The change is tiny and the feature only reads the GitHub API (AR-2), so the risk is low. It is still a gap in "ship exactly what was tested".
- **Fix:**
  1. Either keep the unversioned alias out of the published set (say so in the README's publish checklist), or add it to `release-hashes.json` in `build-gui-release.ps1`.
  2. Decide on the update check before the build you take to the VM: flip it to `true` once the first GitHub release page exists (or will exist at publish time), rebuild, and qualify that build. If the decision is to ship with it hidden, note that in the README's "Before the first release" list instead.

## Checked and found sound

- **Pass 16 fixes:** backups and the Cold DB snapshot are private from the moment they are created. Production's data folder is never given the snapshot's ACL, because Promote copies rather than moves.
- **MariaDB switch:**
  - It runs every check and the backup before the stop.
  - It copies the data folder while stopped and verifies the copy against an inventory.
  - It records "may have run" before the first start.
  - After the upgrade it checks the reported version, missing tables, new log errors, site logins and website pages.
  - Rollback checks its source folder's version before stopping anything. It keeps the new copy as `mysql-failed-*` and confirms the restored version.
- **phpMyAdmin switch:** before the rename it checks the cookie-login password against MariaDB, storage permissions, the Apache alias and free space. Restore verifies inventories before and after, and refuses ambiguous folders. Finalize refuses to delete a retained copy whose `tmp` holds files that aren't cache.
- **Deletes:** every production-side recursive delete is containment-checked, reparse-checked, or done on a folder renamed to a scrap name first. Rust's `remove_dir_all` doesn't follow junctions.
- **Locks and jobs:** kernel mutexes can't go stale. The GUI allows one job at a time, keeps its reservation until the job ends, and clears it even after a worker panic.
- **Shutdown, close and install during a job:** all three are refused or deferred while a job runs, and every path says why.
- **Downloads:** HTTPS only, size-capped, stall-timed, atomic and cancellable.
- **Frontend:** no injection sinks, and the destructive confirmations describe exactly what is lost and where it's kept.
- **Release files:** all five recorded hashes match, and the recorded commit is clean.

## Suggested order of work

1. **L2:** before publishing. A README edit, no rebuild.
2. **L3:** decide both points before the build you take to the VM, so the qualified binary is the published one.
3. **L1:** with the next code change. It's small, but check the server's actual encoding first.

If L1 is fixed, add one item to the VM checklist in `NEXT_SESSION.md`. On a test server, make a tablespace clash on a table named with an accented letter (e.g. `café`). The repair plan should name it correctly and offer Reimport, not "repair it by hand".

## Remediation status

All three findings are fixed in source. The version is bumped to **2.0.17** in both Cargo manifests, both lockfile app entries, `package.json`, `package-lock.json` and `tauri.conf.json`. `THIRD-PARTY-NOTICES.txt` is current (`--check` passed, no change). Not yet committed or built: build 2.0.17 with `scripts\build-gui-release.ps1` before the VM run.

| ID | Status | Change |
| --- | --- | --- |
| L1 | Fixed | `src/mariadb_update/tablespaces.rs`: names the local decoder can't read are decoded by the server (`server_decoded_names`, `CONVERT(_filename'…' USING utf8mb4)`). A name is kept only if it encodes back to exactly the same text and decodes to non-empty UTF-8. Only `[A-Za-z0-9_@]` names are sent, so `#sql-` leftovers and partitions stay unread. `plan`, `repair` and `recover` use the decoded names. New tests: `server_decoded_names_need_utf8_and_an_exact_round_trip`, `an_accented_table_decoded_by_the_server_is_reimported_not_left_to_a_person`, and the ignored `a_real_server_decodes_accented_names` (needs `XAMPP_TOOLBOX_TEST_MARIADB_ROOT`). The ignored test passed against a disposable MariaDB 10.11 with a tiny data folder. |
| L2 | Fixed | `README.md` "Release trust model": says no independent hash exists for the `.zip` (AR-1), and points to `--expected-sha256` and the GUI's **Expected SHA-256 for a new release** field. |
| L3 | Fixed | `scripts/build-gui-release.ps1` removes the unversioned `release\xampp-toolbox.exe` after checking the versioned CLI, and warns about any file in `release\` that `release-hashes.json` doesn't record. Update check: the owner decided (2026-11-21) there won't be an updater until much later. It ships hidden, and this is recorded in `README.md` ("Before the first release") and `ACCEPTED-RISKS.md` AR-2. |

VM check added by L1: in the VM's XAMPP, make a database table named `café`, give it a tablespace clash (copy another table's `.ibd` over a second table's file, as in the 2026-11-01 reproduction), then open the tablespace repair. The plan should show `<db>.café` with **Reimport**, and the repair should finish with CHECK TABLE OK.
