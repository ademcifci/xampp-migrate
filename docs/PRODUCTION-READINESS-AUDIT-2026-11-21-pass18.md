# Production readiness audit, pass 18: XAMPP Toolbox 2.0.17 (unbuilt source)

Date: 2026-11-21. Source: HEAD `79c3b78` plus the uncommitted pass 17 fixes (version 2.0.17 in every manifest). Nothing has been built from this source yet. `release\` still holds 2.0.16.

Written for the app's owner. The use case is one person with unrestricted access to their own machine, updating part or all of their own XAMPP stack. A hostile local administrator, or malware already running as that person, is out of scope.

| Level | Meaning |
| --- | --- |
| CRITICAL | Data loss or a wrong-target change in normal use, or compromise from an unverified download. |
| HIGH | Stack left broken or unrecoverable in plausible conditions, a safeguard that fails silently in a common case, a common setup the app can't serve (or misdirects), or a release-blocking gap. |
| MEDIUM | Bounded impact, an unlikely trigger, a safeguard weaker than it claims, or a compliance gap for public release. |
| LOW | Hardening, hygiene or polish. |

## Verdict

**No CRITICAL or HIGH issue found. Fix M1 before building 2.0.17.** It was introduced by the pass 17 L1 fix, which isn't committed yet, so no built or published binary has it.

| Level | Count | IDs |
| --- | --- | --- |
| CRITICAL | 0 | none |
| HIGH | 0 | none |
| MEDIUM | 1 | M1 |
| LOW | 1 | L1 |

- **M1:** after an interrupted tablespace repair, recovery can throw away recent writes to a table with an accented name. A single failed name lookup lets it skip the check meant to stop exactly that.
- **L1:** pass 16 made backups private, but other full copies of the databases in the work folder still take the work folder's permissions. `OPERATOR.md` reads as if all of them are private.

## Scope

**Left out on purpose:**
- testing on a disposable VM, which you've said is your job
- the items in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md): AR-1 first-pin trust, AR-2 the hidden update check tied to one repository, AR-3 manual-only CI
- unsigned releases, and the planned `chrono` replacement
- the deferred panic guards for the phpMyAdmin switch and finalize, tablespace repair and storage repair (recorded in `NEXT_SESSION.md`)
- full custom-port support in the full upgrade, and the requirement that Apache and MariaDB be Windows services

**Checked by running things.** I used a scratch `CARGO_TARGET_DIR` in the session scratchpad. Neither the repo's `target\` nor any real XAMPP was touched.
- `cargo test --workspace` on the uncommitted 2.0.17 source: **1,101 passed, 0 failed, 19 ignored**. That is 2.0.16's 1,099 plus the two new pass 17 tests. The extra ignored test is `a_real_server_decodes_accented_names`, which needs a running disposable server.
- `npm audit`: 0 vulnerabilities.
- `cargo audit --target-os windows --target-arch x86_64`: 0 vulnerabilities, and the same 7 allowed warnings as pass 17 (`chrono`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib`, `rustix`).

**Checked by reading:**
- **The uncommitted pass 17 fixes:**
  - `tablespaces.rs`: `server_decoded_names`, `parse_server_names`, `names_of`, `plan_with_names`, and the `repair` and `recover` call sites. See M1.
  - `build-gui-release.ps1`: the alias removal and the unrecorded-file warning.
  - README "Release trust model".
- **What pass 17 didn't read closely:**
  - `phpmyadmin_update/storage_repair.rs` in full: `repair`, `recover_stopped`, `recover_with`, `offline_repair`, `stop_and_back_up`, `restart_if_untouched`, and the whole `RealRuntime` (stop, backup, `aria_chk` run, start, health, repair-tool detection, `validate_layout`, `reject_links`).
  - `local_sites/hosts.rs` (encoding detection, marker checks, owned blocks, atomic write) and the write path in `local_sites/mod.rs`.
  - `mariadb_update/prepare.rs` `rehearse`.
  - `php_update/test_instance.rs` listener isolation.
  - `autopilot/executor.rs` tasks up to `InitTestDb`.
- **Tauri surface:**
  - capabilities (`core:default`, `dialog:default`, `opener:default`)
  - the CSP
  - every `open_path` call, which opens only the notices file, the diagnostics folder, a verified backup folder or a recovery copy
- **Test servers:** the rehearsal (`ini::retarget`) and the isolated test MariaDB (`test_db.rs`) both pin `bind-address=127.0.0.1`.

**Not read closely.** I didn't reread the MariaDB, PHP and phpMyAdmin switches, carry-forward, the wizard steps or `local_https`. Passes 13 to 17 covered them, and 2.0.17 changes none of them. A clean result here doesn't mean they're sound.

## MEDIUM

### M1. Tablespace recovery can re-import over a table that was already fine, losing writes made since

- **Where:** `src/mariadb_update/tablespaces.rs`, `recover`, lines 862 to 899 (`table_of`, `retry`, `probe`), used by `recover_with` at lines 973 to 999. Introduced by the uncommitted pass 17 L1 fix.
- **What the guard is for.** After a crash during the re-import step, `recover_with` first runs `probe` on each pending re-import:
  - `Usable`: CHECK TABLE passes, so the import had finished. The table is left alone, because a retry starts with `DISCARD TABLESPACE`, which deletes the live file and anything written to it since.
  - `Unknown`: the state can't be told. Nothing is changed.
  - `Unusable`: the table is discarded or broken. `retry` re-imports it.
- **What changed.** `probe` maps "name can't be read" to `Unusable`. The comment there says "`retry` says why it can't be imported". That was safe while name reading was a pure function of the file name: if `probe` couldn't read it, `retry` couldn't either, and returned "import it by hand". Since L1, `table_of` asks the server to decode the name each time it's called, with a new `mysql.exe` connection. `server_decoded_names` turns any error into "not decoded", so the result can now differ between two calls a moment apart.
- **How it goes wrong:**
  1. A tablespace repair re-imports `shop.café`. IMPORT and CHECK TABLE succeed. The app is killed, or the machine loses power, before the journal drops the file from `pending_reimports` (line 690).
  2. The sites keep writing to `shop.café`.
  3. You run recover. `probe`'s decode query fails once, for example a connection refused while the server is busy, a `max_connections` hit, or a timeout. The name is "unread", so the table is classed `Unusable`.
  4. `retry` decodes again. This time it works, and `reimport` runs `ALTER TABLE shop.café DISCARD TABLESPACE`. That deletes the live `.ibd` with the new writes, then imports the pre-repair copy.

  Before L1, the same transient failure would have reached CHECK TABLE as an error and been classed `Unknown`, with nothing changed.
- **Why MEDIUM, not higher:** it needs four things together:
  - a tablespace-ID clash
  - on a table whose name needs the server to decode it
  - a crash in a narrow window after the import
  - a one-off connection failure on exactly the `probe` lookup

  The loss is limited to one table's writes since the repair, and the pre-repair copy stays in the repair folder. But it bypasses a safeguard written for exactly this case, and the code isn't built yet, so it costs almost nothing to fix now.
- **Fix:** decode each name once and use the same answer for both steps. Ideally, record it at repair time.
  1. Best: when `repair` pushes a file to `pending_reimports`, record the quoted SQL table it used (it already has it from `quoted_table_of(&f.file, &names)`). `recover` then re-imports under exactly that name, with no second decode. Keep reading old journals by falling back to decoding when the field is absent.
  2. At minimum: in `recover`, decode all `pending_reimports` once before the loop and pass that map to both `probe` and `retry`. In `probe`, map "the name needs the server and it couldn't decode it" to `TableState::Unknown(..)`, not `Unusable`. Keep `Unusable` only for names that can never be read, such as `#sql-` leftovers and partitions.
  3. Add a `recover_with` test where `probe`'s name lookup fails and `retry`'s would succeed. It should end with the table untouched and the repair still open.

  This changes `src/`. It's still 2.0.17, since that hasn't been built.

## LOW

### L1. Other full copies of your databases in the work folder aren't private

- **Where:** pass 16 L1 restricted only `backup::new_backup_dir` (`backup.rs:85`) and the Cold DB snapshot (`cutover_wizard/steps.rs:2037`). These also hold production data in the work folder, and only inherit its permissions:
  - `phpmyadmin-storage-backups\<id>\data`: a raw copy of the **whole** `mysql\data` folder, including `mysql.user`'s password hashes (`storage_repair.rs`, `RealRuntime::backup`). It's kept after every repair.
  - `mariadb-rehearsal\mariadb-<ver>`: a `mariabackup` copy of every database. It's deleted after a passing rehearsal, but kept "for inspection" when the rehearsal fails or is cancelled (`prepare.rs:1303`), and kept on purpose with `--keep-rehearsal`.
  - `mariadb-tablespace-repairs\<time>\files`: the `.ibd` files the repair moved aside (`tablespaces.rs:633`).
  - `isolated-mariadb\data`: Automatic mode's test MariaDB, loaded from the backup's SQL export.
- **What:** [OPERATOR.md "Who can read your backups"](OPERATOR.md#who-can-read-your-backups) explains the risk well, then says backups and the Cold DB snapshot are private from 2.0.16. A reader will reasonably take "the work folder's copies of my data are private now". That holds for the default work folder (`%LOCALAPPDATA%`), but not for one at a drive root such as `D:\xampp-toolbox-work`, which is the case pass 16 was fixing.
- **Why LOW:** this matches pass 16 L1's rating. It matters only with a custom work folder on a shared computer, and the reader is another signed-in account, not a remote attacker.
- **Fix:** call `safety_io::restrict_dir_to_owner_and_admins` when each of the four folders is first created, as `new_backup_dir` does. Like pass 16, refuse if it fails on NTFS, and skip FAT32/exFAT. Then list them in OPERATOR.md, or simply say "everything the app copies your data into". A simpler alternative is to restrict the work folder itself when the app creates it, which covers everything at once, including anything added later.

## Checked and found sound

- **Pass 17 L1 fix, apart from M1:**
  - Only `[A-Za-z0-9_@]` names reach the SQL, so nothing can be injected.
  - The `HEX()` output avoids console code-page problems.
  - The exact round-trip check means the server's `?` for an unknown code is never taken as a name.
  - `#sql-` leftovers and partitions are never sent.
  - In `repair`, the names come from the same `plan_with_names` call whose plan is compared with the one you approved.
  - A failed decode in `plan` only falls back to "repair it by hand".
- **Pass 17 L3 fix:** the alias is removed only after the versioned CLI's hash is checked against `target\release`. The unrecorded-file warning compares against the same `$artifactNames` list that's hashed. `tests/packaging_regression.ps1` tests `installer\build-release.ps1` on its own, so it still passes.
- **Storage repair:**
  - It refuses on a non-ASCII path, a non-service MariaDB, option includes, extra option groups, a non-standard `datadir` or any reparse point.
  - It backs up the whole stopped data folder and verifies it against an inventory before `aria_chk` runs.
  - It ties `aria_chk` to the app's lifetime and refuses to restore, repair or start while one is running.
  - Recovery refuses if any file outside `mysql.db` changed, keeps the first displaced live file, and checks the result against the inventory.
  - Service state comes from CIM's `State`, which isn't translated.
- **Hosts file:** it refuses ANSI files, damaged marker pairs and read-only files before writing anything. Each install owns its block, the original encoding and line endings are kept, and the write is atomic.
- **Rehearsal and test servers:** loopback only, on a port checked to be free and not production's. The `mariabackup` password goes in a temporary options file outside the work folder.
- **Tauri:** no shell or file-system plugin, a strict CSP, `withGlobalTauri: false`, and every Explorer open goes to a folder the app checked.
- **Dependencies:** no known vulnerabilities in either lockfile.

## Suggested order of work

1. **M1:** before building 2.0.17. Add the test described above.
2. **L1:** with M1 if you like. It's small, and the pattern is already in `backup.rs`.
3. Then commit and build 2.0.17 with `scripts\build-gui-release.ps1`.

## Remediation status

Both findings are fixed in source, still as **2.0.17**, since nothing has been built from it. No new dependency, so `THIRD-PARTY-NOTICES.txt` is unchanged.

| ID | Status | Change |
| --- | --- | --- |
| M1 | Fixed | `src/mariadb_update/tablespaces.rs`: `repair` records the decoded names of each re-import in the journal (`RepairJournal::pending_names`, `serde(default)` so older journals still load). `recover` goes through `PendingTables`, which takes the recorded name, or else decodes once and keeps that answer for both the check and the retry. In `probe`, a name only the server can decode, which it didn't, is now `Unknown` (nothing changed, repair stays open). Only names that can never be read (`#sql-`, partitions; `server_decodable`) are `Unusable`. New tests: `a_name_lookup_that_fails_once_never_lets_recovery_discard_the_table` (first lookup fails, later ones would work: no CHECK, no re-import, one lookup, live file untouched, repair open; then a recorded name closes it with no lookup), `only_a_name_that_can_never_be_read_counts_as_unusable`, `a_journal_without_recorded_names_still_loads`. |
| L1 | Fixed | New `safety_io::create_private_dir` (create, then `restrict_dir_to_owner_and_admins`; refuses on failure, skips FAT32/exFAT as before), called before any data is copied in for `phpmyadmin-storage-backups\<id>` (`RealRuntime::backup`), `mariadb-rehearsal\mariadb-<ver>` (`rehearse`), `mariadb-tablespace-repairs\<time>` (`repair`) and `isolated-mariadb` (`test_db::init_test_database`). Writing back to production uses `fs::copy`, so restored files take the data folder's permissions. `docs/OPERATOR.md` "Who can read your backups" lists the four folders and when each became private. New test: `a_new_private_copy_folder_is_private_with_its_contents`. Restricting the work folder itself was not chosen: a folder the person picked may hold other things. |

VM check added: with the work folder at `D:\xampp-toolbox-work`, run a MariaDB rehearsal with `--keep-rehearsal` (or cancel one) and run `icacls` on `mariadb-rehearsal\mariadb-<ver>\data`. It should list only SYSTEM, Administrators and your account. Then run Automatic mode up to the test database and check `isolated-mariadb` the same way.
