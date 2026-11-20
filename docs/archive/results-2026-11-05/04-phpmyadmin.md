# 04 phpMyAdmin update (not storage repair): reviewer report

Read-only review against `97baaa9`. No tests were run; findings come from tracing the code. Line numbers are at `97baaa9`.

## Findings

- **F1. MEDIUM, CONFIRMED: in the app, Finalize without "Delete the retained copy" always fails.**
  - `ui/src/phpmyadmin-update.ts:484` sends `typedPath=""` when the delete box is unticked.
  - `phpmyadmin_update_commands.rs:203` always calls `component_allow_production_writes_typed`, which calls `confirm_typed_root("")` (`commands.rs:1157`, `component_swap.rs:180-189`). `normalized` refuses an empty path (`safety_io.rs:20-21`), so the call fails with "typed folder doesn't match".
  - The library only needs authorization to delete (`switch.rs:502-504`).
  - A journal at `switched` counts as open (`component_swap.rs:34-39`), so it blocks the PHP and MariaDB updates and the full upgrade. In the app, the only way out is to delete the rollback copy. The CLI (`main.rs:1591-1594`) works.
  - Missed because the smoke mock accepts any `typedPath` (`smoke.mjs:2194`; the check at `:2405-2406` passes only against the mock).
  - Fix: call the typed check only when `delete_old` is set.
- **F2. LOW, CONFIRMED: a change to the live folder during the copy wedges the journal, and Recover can never close it.**
  - Where: `switch.rs:303`, `:350-356`, `:400-427`.
  - A live edit outside `tmp/` makes `verify` fail at `IncomingReady`. `restore` finds no previous folder, and `matches_inventory(old_files, live)` fails, so the result is `needs_recovery`. Every Recover hits the same check.
  - The journal is stuck at `rolling_back`. Finalize, prepare and switch are refused, PHP and MariaDB updates are blocked, and `phpMyAdmin-incoming-*` stays in the XAMPP folder.
  - Fix: when the step is before the move and `installed_version == from_version`, accept the folder, report the drift, and close as `RolledBack`.
- **F3. LOW, CONFIRMED:** `switch.rs:363` `Err(_) =>` drops the restore error. The reason says only "Run Recover", and the elevation hint (`phpmyadmin-update.ts:132`, `:474`) can't fire.
- **F4. LOW: the live login check before the switch is stricter than validation.**
  - Where: `switch.rs:176-202`, `login.rs:22-67`, compared with `web_check.rs:297-334`.
  - Validation clears `PmaAbsoluteUri`, `pmadb` and `controluser` and forces `Lang=en`. The live check uses `127.0.0.1:<first Listen port>` and ignores the `Listen` host.
  - These pass validation but always fail the switch: `PmaAbsoluteUri` pointing at another host or https; `Listen` bound to a LAN IP or only `Listen 443`; an HTTP→HTTPS redirect; 2FA (plausible). The error is generic.
- **F5. LOW, CONFIRMED:** the old config uses config auth and the new one cookie auth (`fix_cookie_auth`, `prepare.rs:502-507`). The password isn't checked before the swap (`switch.rs:194-199`, `:228-241`), so a typo causes swap, four failed logins and rollback.
- **F6. LOW, CONFIRMED:** `config.rs:87-89` skips `//` and `#` comments to the end of the line, but PHP ends them at `?>`. Inserted settings (`:386-389`, `:418-421`) can then land after the real closing tag, and `// x ?> <?php require` passes as literal-only.
- **F7. LOW, PLAUSIBLE:** user files under `phpMyAdmin/tmp/` (a `SaveDir` or `UploadDir` there) are never inventoried and are deleted at finalize (`prepare.rs:223-234`, `:375`; `switch.rs:381-390`).
- **F8. LOW, PLAUSIBLE:** with `opcache.revalidate_freq` greater than about 2, the 4×1 s post-switch window (`switch.rs:316-335`) sees old code and rolls back. Validation only refuses `validate_timestamps=0` (`validate.rs:181-186`).
- **F9. LOW, CONFIRMED:**
  - (a) The GUI hard-codes port 8189 for the web check and validation (`phpmyadmin_update_commands.rs:127`, `:172`).
  - (b) `status` drops `validate::verify` errors (`switch.rs:585`), so the Install button disappears with no reason.
  - (c) The CLI prints `journal.message`, not `report.reason` (`main.rs:1583`), and `rollback` exits 0 when health was unverified (`:1585-1589`, `switch.rs:481-490`).
  - (d) After `needs_recovery` at `NewInPlace`, the only action offered is rollback.

## Coverage rows

| Path | A | B | C | D | E | F | G | H |
|---|---|---|---|---|---|---|---|---|
| Pin/download/extract | OK: `.part` file then rename (`artifact.rs:373-423`, `739-763`) | OK: size and entry limits (`artifact.rs:14`, `557-588`) | OK: two SHA-256 sources (`:142-161`) | OK: traversal, device names, case, symlinks refused (`:573-614`) | OK | n/a: work folder only (`:225-241`) | n/a | OK |
| Prepare (staging) | OK: scratch then rename, marker last (`prepare.rs:566-589`) | OK: cleanup (`:592-594`) | OK: missing baseline is a Blocker (`:469-471`) | ISSUE F6, F7; non-UTF-8 is an IO error, fail-safe (`:334`) | OK | n/a | OK: span edits keep BOM and CRLF (`config.rs:383-390`, `416-421`); backup (`prepare.rs:481-487`) | OK |
| Validate + web check | OK: child reaped (`web_check.rs:212-218`) | ISSUE F9a; port check (`:225-240`) | n/a | ISSUE F4, F8 | OK (`:482`) | n/a: scratch only (`:150-166`) | OK: scratch copy (`:110-120`, `297-334`) | OK |
| Switch | OK: journal before the copy and each rename (`switch.rs:294`, `310-314`); crash test `recovery_reconciles_a_crash_after_each_rename_before_its_journal_write`; ISSUE F2 | OK: rename retry (`component_swap.rs:302-327`) | OK: live check before the switch (`:280`, `:321`); ISSUE F4, F5 | ISSUE F4; parser refuses multiple servers and includes (`config.rs:308-319`) | ISSUE F3; `:349` OK | OK: typed folder and approval in the library (`:141-149`, `:208`) | OK: renames only | ISSUE F3, F9d |
| Rollback/Recover | OK: lock before load (`:471-477`); idempotent (`:400-427`); ISSUE F2 | OK | n/a | OK: user edits go to `failed_dir` (`:417`) | OK (`:481-490`) | OK (`:470`); CLI `main.rs:1588` | OK | ISSUE F9c |
| Finalize | OK: archive before delete (`:533-537`, `543-557`) | NOT CHECKED: shared set-aside code | OK: version check (`:523-527`) | OK: reparse points refused (`:435-447`) | OK | ISSUE F1 | n/a | ISSUE F1 |
| Test instance | NOT CHECKED: partial destination left on failure (the destination must be new) | OK: ports (`test_instance.rs:25-35`) | n/a | n/a | OK | NOT CHECKED: marker shortcut, see Step 3 | OK | n/a |

## Step 3

- Library authorization (`switch.rs:141-149`): test `drift_corrupt_journals_wrong_root_and_unsafe_identifiers_fail_closed`.
  - Other cause found: F1.
  - Residual: `require_genuine` (`php_update/test_instance.rs:49-59`) checks Windows services only. A real XAMPP run from the Control Panel (no services) with a stray marker skips approval; the typed folder is still required.
- Journal before the copy (`:294`): test `cancelled_copy_and_incoming_corruption_never_rename_the_live_tree`. Other cause: F2.
- `ensure_no_full_upgrade_open` (`:215`): no test.
- Password registration (`phpmyadmin_update_commands.rs:139`, `168`, `179`, `211`): no test.
- ZIP safety: test `unsafe_zip_entries_and_wrong_package_versions_preserve_existing_raw_tree`. No other cause found.

## Acceptable fallbacks

| Location | Reason |
|---|---|
| `switch.rs:197`, `:233-234` | Cookie is phpMyAdmin's default. |
| `:186` → `production_endpoints.rs:55` | Port 80; the live check fails before any change. |
| `:349` | Journal save after the step was already saved. |
| `:358`, `:481-486` | Errors become messages. |
| `:451` | `NotFound` is not a reparse point. |
| `prepare.rs:179` | Becomes a Blocker. |
| `prepare.rs:288-301` | Theme warning. |
| `prepare.rs:341`, `:535` | Only reached when the baseline is already a Blocker. |
| `prepare.rs:579`, `:593`; `artifact.rs:420`, `:746`, `:762`; `web_check.rs:246`, `:266` | Scratch cleanup. |
| `web_check.rs:431-435`, `:482` | Fail closed or behave as expected. |
| `login.rs:154` | The token still requires a value. |
| `validate.rs:172`, `:182-183` | Fail closed. |
| `switch.rs:585` | Fails closed, but the reason is hidden (F9b). |
| `schema.rs:70` | An empty password is a valid input. |

## Untested failure branches

- The `switch()` wrapper guards: covered only by the ignored qualification test.
- `RealMonitor::capture`: endpoint, `Listen` host, https.
- `restore` failures: ambiguous folders (`:410-416`), previous-folder hash mismatch (`:408`), live mismatch, incoming removal (`:425`), restore inside execute (`:363`).
- A journal save failing at each step.
- A rename failing for more than 10 s.
- Finalize: `delete_old=false`, version mismatch, set-aside failure.
- The rollback "health unverified" message.
- Typed-folder handling in the command layer.
- The opcache refusal.
- `?>` inside a comment.
- `comment_retired` against the real `config.default.php`.
- The stock XAMPP `config.inc.php`.
- A partial `test_instance::create`.

## Files

- Read in full: `switch.rs`, `config.rs`, `prepare.rs`, `artifact.rs`, `validate.rs`, `web_check.rs`, `login.rs`, `inventory.rs`, `release.rs`, `schema.rs`, `test_instance.rs`, `mod.rs`, `phpmyadmin_update_commands.rs`, `phpmyadmin-update.ts`, `switch_tests.rs`, `qualification_tests.rs`.
- Read in part:
  - `main.rs` 440-525 and 1505-1613
  - other tests: names only
  - `storage.rs` 120-359

## VM checks

1. GUI finalize, keeping the copy (F1), then a PHP update.
2. Touch `config.inc.php` during the copy, then Recover (F2).
3. Stock XAMPP 8.2.12 `config.inc.php`: run the full cycle.
4. Live-check variants (F4).
5. opcache with `revalidate_freq=60` (F8).
6. Locks during the switch (an import in progress, Explorer open on the folder, `desktop.ini`/`Thumbs.db` in the previous folder).
7. Old releases 4.9.x and 5.0/5.1 against the live check, and the 4-part version.
8. The baseline download page stays under 4 MiB and has `data-sha256`.
9. Wrong password with the cookie fix (F5).
