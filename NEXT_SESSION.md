# Pick-up notes

Short on purpose. The full log up to 2026-11-20 is in [docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md](docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md). Current documents are listed in [docs/README.md](docs/README.md).

## Where things stand (2026-11-20)

- Version **2.0.12** has the [pass 12](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass12.md) fixes in the working tree (see its "Remediation status"). It is **not yet committed or built**: commit, then run `scripts\build-gui-release.ps1` so `release-hashes.json` records the commit with `dirty: false`. Until then `release\` still holds 2.0.11.
- Version **2.0.11** was built (commit `0836c38`) with the [pass 11](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass11.md) fixes (see its "Remediation status"): service state from the Windows API instead of translated `sc.exe` text, carried `htdocs` workspace links, and the larger `htdocs` limits. `release-hashes.json` matches the files in `release\`, records `dirty: false` and `"msi_payload_matches_exe": true`. It ships the MSI, the Inno Setup exe, the desktop exe, the CLI exe and `THIRD-PARTY-NOTICES.txt`. The 2.0.10 files moved to `release archive\`.
- Pass 10's fixes are in 2.0.10, pass 9's in 2.0.9, pass 8's in 2.0.8, pass 7's in 2.0.7, and pass 6's in 2.0.6 (listed below). Any further code change needs a version bump and a rebuild with `scripts\build-gui-release.ps1` before the next test or publish.
- Accepted and deferred items are in [docs/ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md). Do not report them as findings.

## Open

- **Release qualification on a disposable VM** (owner's task): see the checklist in [docs/PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md). That includes scanning the Inno exe with Defender, and clicking through every screen of the built app with the dev tools console open (it now runs under a stricter CSP: `base-uri 'none'`, `form-action 'none'`).
- **Replace `chrono`** in a later version: [docs/CHRONO_REPLACEMENT_PLAN.md](docs/CHRONO_REPLACEMENT_PLAN.md).
- **Pass 7 to 12 fixes need the VM run.** Use the 2.0.12 MSI once it's built.
  - Pass 12 (in 2.0.12):
    - **PHP extensions:** turn Xdebug on, then run a same-line PHP update (8.2.x to 8.2.y). Prepare should list `php_xdebug.dll` as copied, and the test server should load it. Then try a line change (8.2 to 8.3) with Xdebug on: it should block, with the turn-off/update/re-add steps.
    - **Links:** in `htdocs`, make a workspace under a folder named `R&D` (and one under `100%PATH%`), and run the full upgrade. The junctions should be made again in the new install, with no rollback.
    - **Local domains:** add a `<VirtualHost 127.0.0.1:80>` to `httpd-vhosts.conf`, then add a local domain. The check should fail and name that kind of host. Remove it and add `shop.test` for `htdocs\shop` as this computer only: from a second machine, `http://<vm-ip>/shop/` should give 403, while the VM itself still opens it. Make a junction `htdocs\proj` to a folder outside `htdocs`: the network box should start unticked.
    - **Advanced mode:** start an automatic run with a different work folder, open Advanced while it's paused, click **Check ports**, and confirm Settings still shows the automatic run's folders. Double-click **Run current step** on Health check: the second click should be ignored, or refused with "nothing was run".
    - **WordPress test copy:** put `if (!defined('WP_CONTENT_DIR')) define('WP_CONTENT_DIR', '<live path>');` in a test site's `wp-config.php`. Configure DB should refuse.
  - Pass 11 (in 2.0.11): add a German (or French/Spanish) display language to the VM, sign in with it, and run `sc query mysql` to see the translated labels; then run a MariaDB switch, a PHP switch and a full upgrade. Each stop and start should finish in seconds, not after a timeout, and the services-backup gate should pass. In the VM's `htdocs`, make an npm workspace (two packages, `npm install`, so `node_modules\@scope\pkg` is a junction) and a junction to a folder outside `htdocs`. Pre-flight should refuse only the outside one. Remove it, back up (the `HOW-TO-RESTORE.txt` should list the workspace link with a `mklink /J` line), run the full upgrade, and check the workspace junction exists in the new install and the site loads. Roll back once and check the junction is there in the restored install too.
  - Pass 10 (in 2.0.10): load Xdebug 3 in the VM's XAMPP, break a plain PHP page with a removed function, run a same-line PHP update (8.2.x to 8.2.y) and confirm it rolls back with "shows a PHP fatal error"; the PHP check should note "Xdebug is loaded". Save a real Xdebug fatal-error page and compare it with the fixture in `health.rs` (`XDEBUG_FATAL`). Make a backup, open it with **Open backup folder**, and restore one database into a fresh same-version XAMPP following only `HOW-TO-RESTORE.txt` (this is also the launch gate's restore proof). After a full upgrade to 8.2.12, **Finished** should name MariaDB 10.4 as end of life, and the delete-old-install confirmation should name the backup folder.
  - Pass 9 (in 2.0.9): install XAMPP with its default installer (no services); pre-flight and the PHP update should name the missing service and give the Control Panel steps. Add a call to a removed function (`each()`, `create_function()`) to a plain PHP page that loaded before, run a PHP update, and confirm it rolls back with "shows a PHP fatal error". Leave a terminal open in `htdocs` during a switch and read the refusal. Start the Inno setup exe while a job runs: it should ask you to close XAMPP Toolbox first.
  - Pass 7 (in 2.0.7): the full upgrade is panic-guarded, it refuses kept `*-previous-*` / `*-failed-*` component copies, the old-install delete lists "Leave" items, and unreadable files are reported in the config review.
  - Pass 8 (in 2.0.8): try a VM install with MariaDB on 3307 and Apache on 8080. The full-upgrade pre-flight should refuse at once, naming the ports. The MariaDB rehearsal should move to 3308, and PHP's test web server to 8081. Check that "Open-source licenses" in the footer opens the installed notices. Start a long job and try a Windows restart: the shutdown screen should list XAMPP Toolbox with its reason.
- Still unguarded against panics: the phpMyAdmin switch and finalize, tablespace repair and storage repair. Each keeps a journal its recover screen reads, and none stops both services. Extend `uncancellable_guarded` to them if a panic ever shows up there.
- CI is manual-only (AR-3). Restore the `push` and `pull_request` triggers in `.github/workflows/ci.yml` before tagging a public release or taking outside changes.

## Rules for working on it

- **Never change the user's real XAMPP (`D:\xampp`).** Reading it is fine. No writes, no stopping its services, nothing on its ports. Test on copies or a test instance, and never connect to or back up its MariaDB.
- **No machine-specific paths in code.** Everything comes from `--xampp-root`, `--work-root` or the app's settings.
- **Build releases only with `scripts\build-gui-release.ps1`**, from the repo root with `CARGO_TARGET_DIR` set to `<repo>\target` (see [CLAUDE.md](CLAUDE.md)). Do not pass `-SkipTests` for a build you will ship.
- **Test locally:** `scripts\check.ps1` (tests, clippy, UI build, audits). `npm run test:ui` must be run from an uppercase drive path (`D:\...`, not `d:\...`).
- **Edit Rust or Markdown containing backslashes with the Edit and Write tools,** not Python or sed through Bash. The shell has halved `\\` and turned `\n` into real newlines.
- **Test databases:** MariaDB programs and a tiny data folder only. Never the whole XAMPP folder or real data.

## Changes made after pass 6 (shipped in 2.0.6)

- Panic guard around the point-of-no-return sections of the MariaDB and PHP switches (`jobs::uncancellable_guarded`), so a panic rolls back instead of leaving the service stopped.
- CSP: added `base-uri 'none'; form-action 'none'`.
- `docs/OPERATOR.md`: permissions on edited files, and what to remove before uninstalling.
- `CLAUDE.md` and `README.md`: the Inno exe is a supported installer.
- Removed the archived `Cargo.toml` and `Cargo.lock` from `docs/archive/audit-2026-11-14/`; moved the old `NEXT_SESSION.md` into `docs/archive/`.
