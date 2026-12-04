# Production readiness audit, pass 44: 3.2.1 to 3.5.0

**Status: 0 critical, 0 high, 1 medium, 4 low. M1 and L1–L3 fixed in source on 2026-12-05 (next commit); L4 done on 2026-12-05: `main` fast-forwarded to the release branch and every recorded release tagged. Not yet in a release build.**

- **Date:** 2026-12-05
- **Application:** XAMPP Toolbox 3.5.0, branch `ui/desktop-shell`. HEAD is `e788ef2`; the release artifacts were built from `19154a7`.
- **Scope:** all source changed since pass 43 (`7a064a1`, 3.2.1): 59 commits and about 9,000 non-test lines. The new areas are:
  - PHP settings and Xdebug (3.3)
  - kept PHP versions (3.4)
  - the cutover hashing work and four parallel readers (3.3.1, 3.4.1)
  - carry review bulk choices (3.4.2, 3.4.3)
  - patch notices (3.4.4)
  - refusing relative rollback folders (3.4.5)
  - the UI/UX fixes and Install as services (3.5.0)
- **Use case applied:** one person, administrator of their own machine, updating part or all of their own XAMPP stack. In scope: losing data, acting on the wrong install, recovery that doesn't work, and failures the person can't understand. Out of scope: hostile local users and multi-user permission models.
- **Excluded:**
  - everything in [ACCEPTED-RISKS.md](ACCEPTED-RISKS.md) (AR-1 to AR-7; AR-3 is closed, so CI does run on pushes to `main` and on pull requests);
  - unsigned releases, decided by the owner and published with SHA-256 hashes;
  - Windows VM qualification, which the owner already knows is outstanding.
- No writes were made to `D:\xampp`, no services were started or stopped, and no source files were changed.

## How deep each area was read

| Area | Files | Depth |
| --- | --- | --- |
| PHP settings apply and recover | `src/php_update/settings_apply.rs` | Change, rollback and recovery paths read in full |
| php.ini editing | `src/ini_edit.rs` | Parser and `put` read in full |
| Kept PHP versions | `src/php_update/kept.rs` | Path checks, list, install, remove and the full-upgrade preflight read in full |
| Parallel site-file hashing | `src/file_inventory/hash_batch.rs` | Read in full |
| Carry review choices | `src/carry_forward.rs` | How choices are applied and checked |
| Install as services | `src/service_setup.rs` | Read in full, after the two fixes from review |
| Rollback folder refusal | `src/path_defaults.rs`, `src/autopilot/prepare.rs` | Read in full when it was built |
| Patch notices | `ui/src/current-stack.ts`, `src/mariadb_update/release.rs` | The online path and what it writes |
| UI trust boundary | `ui/src/*.ts`, `src-tauri/tauri.conf.json` | Every `innerHTML`, and the CSP |
| UI error handling | `ui/src/diagnostics.ts` and its seven callers | Read in full |
| 3.3 and 3.4 features | — | Already audited in [PHP_SETTINGS_3_3_AUDIT.md](PHP_SETTINGS_3_3_AUDIT.md), [PHP_VERSIONS_3_4_AUDIT.md](PHP_VERSIONS_3_4_AUDIT.md) and [CUTOVER_HASHING_3_3_1_AUDIT.md](CUTOVER_HASHING_3_3_1_AUDIT.md). Their open items are VM-only. |

The release gate for 3.5.0 passed on its first run: 1,725 library tests (0 failed, 24 ignored), Clippy, audits, the full browser suite and the packaging regressions.

## Summary

| Severity | Count | IDs |
| --- | ---: | --- |
| CRITICAL | 0 | |
| HIGH | 0 | |
| MEDIUM | 1 | M1 real failure reasons hidden behind a generic message |
| LOW | 4 | L1 stray entry in `php-versions` · L2 after removing services · L3 Remove depends on the work folder · L4 release source not on `main` |

The code that changes the live install is still in good shape:
- Every change checks before it acts, writes its journal and snapshot first, and rolls back based on what is on disk.
- Install as services refuses before any change, records each service as soon as it creates it, removes what a failed run made, and deletes only what it recorded.
- The UI inserts no data as HTML, and the CSP is strict.

The one MEDIUM finding is a regression from today's UI work.

## M1. Real failure reasons are hidden behind a generic message (MEDIUM)

**Where:** `ui/src/diagnostics.ts:76`, `scriptError`, added in `8de600a`. It is used by the error boxes for:
- PHP update (`php-update.ts:278`)
- PHP versions (`php-versions.ts:17`)
- MariaDB (`mariadb-update.ts:260`)
- phpMyAdmin (`phpmyadmin-update.ts:233`)
- other components (`other-components.ts:342`)
- Local HTTPS (`https.ts:176`)
- Local domains (`sites.ts:138`)

**What happens:** any message containing `TypeError: `, `ReferenceError: `, `RangeError: ` or `SyntaxError: ` anywhere is swapped for "Something went wrong in the app. The details are in the session log." That's meant to catch frontend script bugs. But backend failure messages append the last lines of the server logs (`failure_logs::append` and `append_error`, used by the PHP switch at `src/php_update/switch.rs:549` and `:1109`, and by service setup). PHP 8 writes errors such as `PHP Fatal error:  Uncaught TypeError: count(): Argument #1 …` to its log.

**Failure scenario:** someone moves from PHP 7-era code to PHP 8.2, and a site throws a `TypeError`. The switch rolls back correctly, but the error box shows only the generic sentence. The rollback reason and the log lines that explain it are hidden at the moment they matter most. The data is safe, because the rollback still happens, but the person can't tell why their update failed without digging out the session log.

**Fix:** decide at the catch site, not from the text. Use the generic sentence only when the caught value is a JavaScript `Error` object (`e instanceof Error`). Backend errors arrive as strings, so they keep showing in full. Add a test: a backend string containing "Uncaught TypeError:" must be shown in full.

## L1. One stray entry in `php-versions` blocks the Versions screen (LOW)

**Where:** `src/php_update/kept.rs:318-321` (`list`) and `:119-121` (`preflight`, when carrying kept versions is on).

Every entry in `<xampp>\php-versions` must parse as an exact PHP 8 version, or the whole call fails with "use an exact PHP 8 version, such as 8.3.36". The message doesn't name the entry. A `desktop.ini`, a `Thumbs.db` or a folder the person renamed (such as `8.2.12-old`) makes the Versions screen show only that error. With carry on, it also stops the full upgrade's pre-flight. That's safe, because it refuses before any change, but it's confusing.

**Fix:** in `list`, skip entries that aren't a version and show them as "not a kept version, ignored". In `preflight`, name the entry in the refusal.

## L2. After Remove services, the person isn't told that both servers are stopped (LOW)

**Where:** `src/service_setup.rs`, `remove_with`.

Remove stops Apache and MariaDB, then deletes their services. The message lists what was removed, but doesn't say that both servers are now stopped. It also doesn't say how to run them again (the XAMPP Control Panel, or Install as services), or that the upgrade features need services. Someone who removes them to test will find their sites down with no explanation on screen.

**Fix:** add one sentence to the success message. Optionally, have the confirm dialog say the same.

## L3. Remove services depends on the current work folder (LOW)

**Where:** `src/service_setup.rs`, `RECORD_FILE` in `<work>\service-setup.json`.

The record of which services Toolbox created lives in the work folder. If the person later changes the work folder in Settings, the Remove button turns disabled with no explanation. The services are still there, and the person can only remove them with `sc delete` or the Control Panel. That's safe, because nothing is deleted wrongly, but it's a dead end.

**Fix:** when the button would be disabled but a service from this install exists, explain why next to it. That could be "Created from another work folder" or "Not created by XAMPP Toolbox". Another option is to keep the record per install rather than per work folder.

## L4. The release source still isn't on `main` (LOW, carried over from pass 43 M3)

The branch `ui/desktop-shell` is pushed, so the source of 3.4.x and 3.5.0 is backed up. But it is 165 commits ahead of `main`, whose last commit is from 2026-11-29. Anyone who clones `main` gets a 3.2-era app. CI runs on pushes to `main` and on pull requests, so none of the 3.3–3.5 commits on this branch have run in CI unless a pull request is open; merging also gets them tested there. Pass 43 rated this MEDIUM before the branch was pushed. Pushing removed the risk of losing the source, so it is now LOW.

**Fix:** merge `ui/desktop-shell` into `main` before the next public release, and tag each release commit (e.g. `v3.5.0` on `19154a7`).

## Checked and found sound

- **Parallel hashing:** any read error, panic or cancellation fails the whole batch, and no partial hashes are published. A result count check catches an early stop, and a test compares the parallel output byte for byte with the serial one.
- **PHP settings:**
  - It refuses if `php.ini` changed since the page loaded, rechecked after any download.
  - It snapshots before writing, and restores only files from the journal's allowed list.
  - It checks PHP startup and `httpd -t` before restarting Apache.
  - A health regression rolls back, and a failed rollback keeps the journal open.
- **php.ini editing:**
  - It refuses `[PATH=]`/`[HOST=]` sections and `${…}` interpolation.
  - It edits the assignment that actually takes effect, and keeps quoting, comments and line endings.
- **Kept PHP versions:** junctions are refused. Installs copy, verify, then rename. Removal uses the existing typed-root guarded delete, and refuses while any update is open.
- **Carry choices:** IDs are checked against the saved plan, non-carryable items are refused, and choices are refused once the upgrade has started.
- **Install as services:**
  - Every refusal comes before any command runs. These cover administrator rights, operation and open-work locks, missing programs, servers running from the Control Panel, name clashes, duplicates and `httpd -t`.
  - A failed create or start removes only this run's services.
  - Remove deletes only recorded services that still point at this install.
  - It is refused while a full upgrade in any work folder isn't finished.
- **Rollback folder:** relative paths are refused for new operations only. Saved runs still roll back.
- **Patch notices:** opt-in, text only, and they reuse the existing online lists. The support-data file write refuses a damaged file rather than overwriting it.
- **UI:** no data is inserted as HTML. The CSP allows only `self` and the IPC origin, with `base-uri 'none'` and `form-action 'none'`.
