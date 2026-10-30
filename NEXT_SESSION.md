# Pick-up notes: PHP-only update mode

Last updated 2026-10-30, after commit `60a1cd1` on `main`. The full design and findings are in [docs/PHP_ONLY_MODE_PLAN.md](docs/PHP_ONLY_MODE_PLAN.md). This file is the short version: where things stand, the rules to work by, and what to do next.

## What this is

A third mode for xampp-migrate, **Update PHP only**. It replaces an XAMPP install's `php` folder with a newer official build from windows.php.net (8.2, 8.3, 8.4 or 8.5; the newest build of each line only) and leaves Apache, MariaDB and the sites alone. The user is building it to upgrade PHP later, on their own schedule and on other machines. **They are not upgrading anything now.**

## Rules for working on it

- **Never change the user's real XAMPP (`D:\xampp`).** Reading it is fine. No writes, no stopping its services, nothing on its ports. Try switches on a **test instance** (below). Fingerprint `D:\xampp` before and after any real run and compare.
- **No machine-specific paths in code.** Everything comes from `--xampp-root`, `--work-root` or the app's settings.
- **GitHub CI is manual-only until release prep.** Test locally before committing:
  `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `npm run build`, `npm run test:ui` (or `scripts\check.ps1`).
- **Commands that start a test Apache:** wrap them in `timeout` when piping output, as a safeguard. (The inherited-handle hang is fixed in `60a1cd1`, but the guard costs nothing.)
- **Edit Rust or Markdown containing backslashes with the Edit/Write tools,** not Python or sed through Bash. The shell halved `\\` and turned `\n` into real newlines several times.

## Done

| Milestone | What | Commits |
|---|---|---|
| Plan and decisions | `docs/PHP_ONLY_MODE_PLAN.md`; decisions Q1–Q6 in its §9 | `3b4d952` |
| P0 research | windows.php.net hashes, XAMPP's PHP wiring, Apache build (§0) | `3d30e26` |
| P1 check | `php check`; GUI mode **Update PHP only** with a check page; mode-chooser warning; audit and pre-flight warnings | `287fb0f`, `16a0090` |
| P2 releases | `php release list [--online]`, `php release pin <line> --approve`, `php download <version>` | `927458f` |
| P3 prepare | `php prepare <version>`: carry-over, `php.ini`, extension checks, test Apache on 8080 (§0.1) | `5ab6bad` |
| P4 switch | `php switch`, `php rollback`, `php finalize`, `php status`, `php test-instance create/start/stop` (§0.2) | `60a1cd1` |

Code: `src/php_update/` (`inventory.rs`, `support.rs`, `release.rs`, `prepare.rs`, `switch.rs`, `test_instance.rs`), `src-tauri/src/php_update_commands.rs`, `ui/src/php-update.ts`, the CLI in `src/main.rs` (`PhpCommands`).

Things a new session would otherwise rediscover (details in the plan's §0.1 and §0.2):

- **XAMPP's Apache ships older `libssh2.dll` and `nghttp2.dll` than PHP 8.2.35+ needs**, and Windows loads Apache's first, so curl fails. Prepare detects this by comparing DLL versions and preloads PHP's copies with `LoadFile`; the switch adds the same lines to `httpd-xampp.conf` and restores it on rollback. PHP's copy is preloaded only when it's newer: never OpenSSL, where Apache's is newer.
- **The machine `PATH` contains `D:\xampp\php`;** that's how Apache finds PHP's supporting DLLs. Tests swap that entry for the folder being tested.
- **XAMPP's `extras\browscap.ini` has to be carried over,** or PHP won't start.
- **PHP 8.4 deprecates `session.sid_length` and `session.sid_bits_per_character`,** which XAMPP's `php.ini` sets. Prepare comments out deprecated settings in the new `php.ini` only.
- **Only the current build of each line can be pinned:** archived builds only publish SHA-1.

## Reproducing the test setup

The scratch folders from the last session are gone. To set them up again, from `xampp-migrate`, with any empty folders for `<work>` and `<instance>`:

```text
cargo build
target\debug\xampp-migrate --xampp-root D:\xampp --work-root <work> php test-instance create --to <instance> --port 8181
set X=target\debug\xampp-migrate --xampp-root <instance> --work-root <work>
%X% php test-instance start
%X% php release pin 8.2 --approve
%X% php prepare 8.2
%X% php switch 8.2 --approve
%X% php rollback --approve
%X% php finalize --delete-old
%X% php test-instance stop
```

Prepare's test Apache needs port 8080 free; the test instance uses 8181. On the instance, `php switch` needs no production opt-in. On a real install it also needs `XAMPP_MIGRATE_ALLOW_PRODUCTION_WRITES=1` and administrator rights.

## What's left

### P5: GUI pages (next)

The check page (page 1) exists. Still to build, from the plan's §4.1:

1. **Choose version.** Like the XAMPP version picker: an online list of current builds per line (`fetch_available_builds`), end-of-life lines marked and not selectable, and pinning with confirmation (`pin_php_release`). Defaults to the newest patch on the current line; a line change needs a second confirmation and shows the line-change warnings.
2. **Prepare.** Run `run_php_prepare` as a background job (`run_job`, with progress and cancel) and show the findings: blockers, warnings, commented-out settings, preloaded DLLs, carried-over files.
3. **Ready to switch.** Summary, expected downtime (one Apache restart), where the old PHP goes, administrator check with Restart as administrator, a reviewed checkbox, and the XAMPP folder typed exactly. Reuse the automatic upgrade's page 9 pattern (in-app authorization in place of the CLI's environment variable).
4. **Switching.** Progress, the outcome, auto-rollback on by default (Q5).
5. **Finished.** Website PHP before and after, **Put my old PHP back**, and **Finalize** with an opt-in delete.

Also: Tauri commands for all of these in `php_update_commands.rs`, Playwright tests in `ui-tests/smoke.mjs` (pattern: `testPhpCheck`), and the IPC list in `docs/GUI.md`.

### P6: real rehearsal on a Windows VM

The switch has only run against a test instance, whose Apache is a process, not a Windows service. P6 is the first run against a real service: a VM with XAMPP installed by the official installer, a patch update, a line change, a forced failure, a crash during the switch (then `php rollback`), and a check that Windows services and `PATH` behave as on the user's machine.

### Open items

- **Backups copy the kept `php-previous-*` folder** (about 190 MB) until finalize. Excluding it needs `jobs::run_robocopy` to take more than one excluded folder; it currently takes one, `mysql\data`.
- **The prepared folder isn't re-verified before the switch** beyond its key files existing. Record file hashes at prepare and check them before stopping Apache.
- **Prepare's test port 8080 is fixed.** Add a `--port` option, as the test instance has.
- **A crash-recovery prompt in the GUI** (as the automatic upgrade's Recover). The CLI's `php rollback` already recovers from any journal step.

### Unrelated items noted along the way

- **Production config leftover (not fixed, user's call):** `D:\xampp\apache\conf\extra\httpd-autoindex.conf` aliases `/icons/` to `D:/xampp-upgrade/staged/xampp-8.2.12/xampp/apache/icons/`, which no longer exists. It's probably a staging path that leaked in during an earlier full-upgrade run, so the full upgrade's config carry-over is worth checking.
- **WordPress review items the user chose to skip (2026-10-30):** the test URL of sites in a subfolder (e.g. `site/public` is served at `/site/`); the Options step's Scan button replacing the automatic scan; and the length of generated `wp_*` MySQL usernames.
