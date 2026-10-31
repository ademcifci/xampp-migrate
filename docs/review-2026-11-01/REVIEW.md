# Source review — 1 November 2026

Reviewer: Claude (two passes in one session, no subagents). Static reading only: nothing was built, run, or pointed at an install.

## Scope

The 17 October review covered the full-migration pipeline. This review covers the code written since then:

| Area | Files | Status |
| --- | --- | --- |
| MariaDB-only update (M1–M5) and tablespace repair | `src/mariadb_update/{mod,switch,control,prepare,support,tablespaces}.rs`, parts of `ini.rs`, `inventory.rs`, `release.rs` | Read in full or in the relevant parts |
| Shared swap helpers | `src/component_swap.rs`, `src/file_inventory.rs` (verify paths), `src/backup.rs` (database selection) | Relevant parts |
| PHP update switch | `src/php_update/switch.rs` | Read in full |
| phpMyAdmin update switch and storage repair | `src/phpmyadmin_update/switch.rs` (switch, restore), `storage_repair.php` | Read in full or in the relevant parts |
| Local domains and local HTTPS | `src/local_sites/{mod,hosts}.rs`, `src/local_https/{mod,cert,store}.rs` | `mod.rs` files in the relevant parts, others in full |
| Tauri shell | `mariadb_update_commands.rs`, `state.rs`, `settings_store.rs`, `elevated_launch.rs`, `run_job` in `commands.rs`, `tauri.conf.json` | Read in full or in the relevant parts |
| UI | `ui/src/*.ts`: searched for HTML injection; `mariadb-update.ts` cancel mapping | Targeted checks only |
| Not reviewed | `php_update/{prepare,test_instance,preload,release,inventory}.rs`, `phpmyadmin_update/{prepare,validate,storage,artifact,config,login,web_check}.rs`, `storage_repair.rs`, `local_sites/conf.rs`, `local_https/apache_conf.rs`, `autopilot/`, `cutover_wizard/`, the other Tauri command files, and the test suites | — |

**What held up well**
- Switch journaling before and after each rename, plus recovery of a rename that completed before its journal write. This holds in all three component switches.
- The phpMyAdmin switch is the most careful of the three: it validates journal paths, rejects reparse points, makes the critical section uncancellable, and checks inventories during recovery.
- Each component refuses to start while another component's journal is open.
- `retarget` refuses any `my.ini` line that still points at the install. Test instances are built only from `mysql\backup`, never from live data.
- `storage_repair.php`:
  - checks the server's identity before it does anything;
  - refuses to `GRANT` to an account that doesn't already exist;
  - sets `NO_AUTO_CREATE_USER`;
  - quotes and escapes wildcards correctly.
- Local HTTPS:
  - the authority's private key is never stored;
  - the authority is name-constrained to the chosen names;
  - names are validated before they reach the certificate or the hosts file.
- The GUI:
  - allows one job at a time;
  - requires a typed-folder confirmation on every destructive IPC command;
  - keeps production opt-ins out of the settings file.
- The UI never builds HTML from strings. This matters because `withGlobalTauri` is on.

---

## 1. P1 — Adding or removing a local domain can wipe the hosts file

`local_sites/mod.rs:443` reads the hosts file with `std::fs::read_to_string(hosts_file).unwrap_or_default()`. Any read error turns into an empty string, and line 445 then writes back only the toolbox's block. `read_to_string` fails on any file that isn't valid UTF-8, and Windows hosts files often aren't:
- UTF-16LE is what Windows PowerShell 5.1's `Out-File` and `>` write.
- ANSI/cp1252 files have accented comments.
- Some tools leave other encodings behind.

**Failure scenario:** someone once ran `"127.0.0.1 foo" | Out-File -Append C:\Windows\System32\drivers\etc\hosts`. Adding `mysite.test` from Local domains then replaces the whole hosts file with the toolbox's block, and the old entries are gone. If the rest of the add succeeds, nothing is restored: the original bytes existed only in the in-memory `Backup`. `remove` uses the same path. `check` (line 227) hides the problem too, because it silently skips the "already has an entry" warning.

A related trap: `Backup::take` (line 318) also records an *unreadable* file as "didn't exist". If the hosts file is briefly locked, by Defender for example, a later failure makes `restore` (line 328) **delete** it.

**Fix:**
- Read the hosts file as bytes and refuse unless it decodes cleanly (or handle UTF-16 with a BOM explicitly). Never fall back to empty.
- In `Backup::take`, return an error for any read failure other than `NotFound`, instead of recording `None`.
- Write with `safety_io::atomic_write` instead of `std::fs::write`.
- Keep an on-disk copy of the original hosts file in the work folder before the first change.

The same `Backup` pattern is in `local_https/mod.rs:366-380`. There a transient read failure followed by a failed apply would delete `httpd-ssl.conf` or `httpd-vhosts.conf`, so apply the same fix there.

## 2. P2 — The MariaDB switch can reuse a backup that leaves some databases out

`mariadb_update/switch.rs:231-239` (`ensure_backup`) reuses the newest backup under `backups\` if it is for the same install, complete, and less than an hour old. "Complete" (`inventory.rs:446`, `manifest.rs:102`) only means every database *in that backup* exported successfully. Backups made from the main backup page can be limited to selected databases (`BackupOptions.databases`) or skip some (`exclude_databases`, `backup.rs:251-257`).

**Failure scenario:** the person backs up two of their ten databases, then runs the MariaDB switch within the hour. The switch makes no new backup and reports the two-database one as its pre-switch backup. The `mysql-previous-*` folder is still a full copy, so this only bites if that folder is lost or deleted later.

**Fix:** reuse a backup only if its manifest has no exclusions and its database set covers everything `SHOW DATABASES` returns now (minus the server schemas).

## 3. P2 — Tablespace repair doesn't take the install's operation lock

`mariadb_update/tablespaces.rs:293-300` (`repair`) takes the work-folder guard and checks for an open MariaDB journal. Unlike `run_switch` (`switch.rs:269`) and every other production-changing path reviewed here, it never takes `safety_io::operation_lock(&root)` and doesn't call `component_swap::ensure_no_other_update`. It can still stop and restart the production MariaDB service and delete files from `mysql\data`.

**Failure scenario:** the CLI, or a second app process using a different work folder, starts a MariaDB switch or a full-migration step on the same install while a repair is mid-restart. The production lock exists to make those mutually exclusive, and this path skips it.

**Fix:** take `operation_lock(&root)` right after `separate`, and call `ensure_no_other_update(&work, Component::MariaDb)`.

## 4. P3 — A late Cancel in the MariaDB switch causes an unneeded rollback

The UI disables Cancel after step 3 (`mariadb-update.ts:661`), but the library section after step 3 isn't wrapped in `jobs::uncancellable` the way the phpMyAdmin switch is (`phpmyadmin_update/switch.rs:302`). A Cancel clicked just before the "Step 4" message arrives sets the flag after the last check (`switch.rs:324`). MariaDB is then stopped, and the next `check_cancelled` is inside `capture_for_cold_snapshot` or `copy_tree` during the data copy. That aborts the copy and triggers a rollback.

The result is safe (the original data is untouched), but the person gets a stop, a rollback and a restart they didn't ask for, with downtime and a "rolled back" outcome.

**Fix:** run steps 4–8 inside `crate::jobs::uncancellable(...)`.

## 5. P3 — Slow shutdown isn't confirmed before copying data to a new major version

`switch.rs:348` runs `SET GLOBAL innodb_fast_shutdown = 0` and discards the result. The check that follows (`switch.rs:354`) only looks for `Shutdown complete`, which a normal fast shutdown also writes. If the statement fails (a transient connection error, a privilege change), the data is copied after a fast shutdown and nothing records that. The rehearsal (`prepare.rs:365`) has the same gap.

**Fix:** read back `SELECT @@innodb_fast_shutdown` and refuse to stop unless it is `0`, in both paths.

## 6. P3 — Version checks accept the wrong patch release

`switch.rs:392` and `prepare.rs:579` use `starts_with(to_version)`. With a target of `10.11.1`, a server reporting `10.11.10-MariaDB` or `10.11.19` passes.

**Fix:** compare the part before the first `-` for equality.

## 7. P3 — The PHP switch is less robust than the other two switches

Compared with the MariaDB and phpMyAdmin switches, `php_update/switch.rs` has three gaps:
- **No rename retry.** Lines 246, 248, 509 and 514 use plain `std::fs::rename`. `component_swap::rename_with_retry` exists because "folder renames can briefly fail while Apache holds a PHP file open". Antivirus scanning the freshly copied `php-incoming-*`, or a PHP CLI process, can hold the folder in the same way. Today a transient sharing violation becomes a failed switch and a rollback. If the rename fails *during* the rollback, Apache is left stopped with `NeedsRollback`.
- **Pre-swap failures aren't always undone.** When auto-rollback is off, a failure before `OldMovedAside` (for example `control.stop()` timing out) leaves Apache stopped with `NeedsRollback`. The MariaDB switch always undoes pre-swap failures (`mariadb_update/switch.rs:436`). Make the two consistent.
- **The root isn't made absolute.** `resolve_xampp_root` isn't followed by `std::path::absolute` (the MariaDB switch does that). With a relative `--xampp-root`, the journal records a relative `xampp_root`, `previous_dir` and `incoming_dir`, and a later `php rollback` from another directory resolves them against the wrong folder.

## 8. P3 — Some MariaDB switch failures skip their rollback

In `run_switch`'s error branch, `journal.save(&work)?` (`switch.rs:434`) returns early if the save fails. That skips the rollback even before `OldMovedAside`, where the code otherwise always undoes the stop. The phpMyAdmin switch handles this correctly (`let _ = journal.save(work)`, `phpmyadmin_update/switch.rs:345`).

In the success branch, a failed `journal.set(Switched)?` (`switch.rs:428`) turns a working switch into an error, with the journal left at `Upgraded`.

## 9. P3 — Adding a site with HTTPS isn't all-or-nothing

`local_sites::add` calls `local_https::apply` first (`local_sites/mod.rs:382`). That reissues the certificate, rewrites the SSL virtual hosts, restarts Apache, and may remove the previous authority from Windows' store. Only then does `write_and_restart` run, under its own locks. If that second step fails, it restores the sites file, `httpd.conf` and the hosts file, but not the certificate change. The outcome is mostly harmless (the new certificate covers the old names plus the new one), but the error message says "the previous settings are back", which isn't fully true.

## 10. P3 — Smaller notes

- **`switched_at` is written one step late** (`mariadb_update/switch.rs:370-371`). Set it before `journal.set(..., NewInPlace)`.
- **The MariaDB status runs `mysqld` from the current directory when no install is found** (`switch.rs:628` falls back to an empty path). Return `installed_version: None` with an error instead.
- **The pre-switch SQL backup leaves out `mysql`** (`switch.rs:245`), so after `finalize --delete-old` no backup holds the users and grants. Consider including it, or say so in the finalize confirmation.
- **The work folder's free space isn't checked before the switch's backup.** Only the install's drive is checked (`switch.rs:296`).
- **Live sites can cause a false "missing tables" result.** The switch takes its table baseline while sites are still running (`switch.rs:320`). A table a plugin drops before the stop is then reported as missing and triggers a rollback.
- **Lock usage is inconsistent across the component updates.** `rollback` and `finalize` use different work-folder guards from `run_switch`, and `finalize` takes no production lock. This is probably harmless, but one helper would be easier to audit.
- **An absolute `log_error` outside the install** is left unchanged by `retarget`, so the rehearsal server would append to the same log file as production. XAMPP's default is a relative path.

---

## Suggested order

1. #1 (hosts file). Smallest fix, worst outcome, and it hits a system file outside XAMPP.
2. #3 and #4. One-line changes that close real gaps in the MariaDB code.
3. #2, then the P3s as convenient.
