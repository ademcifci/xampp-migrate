# Pick-up notes

Short on purpose. The full log up to 2026-11-20 is in [docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md](docs/archive/NEXT-SESSION-HISTORY-2026-11-20.md). Current documents are listed in [docs/README.md](docs/README.md).

## Where things stand (2026-11-20)

- Version 2.0.6 is built (commit `c647d53`), and `release-hashes.json` matches the files in `release\`. It ships the MSI, the Inno Setup exe (kept by the owner's decision; the MSI is still the primary installer), the desktop exe and the CLI exe.
- The latest audit is [pass 7](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass7.md); its fixes are in the working tree, not in a build yet. Pass 6's fixes are in 2.0.6 (listed below). Any further code change needs a version bump and a rebuild with `scripts\build-gui-release.ps1` before the next test or publish.
- Accepted and deferred items are in [docs/ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md). Do not report them as findings.

## Open

- **Release qualification on a disposable VM** (owner's task): see the checklist in [docs/PRODUCTION-LAUNCH-GATE.md](docs/PRODUCTION-LAUNCH-GATE.md). That includes scanning the Inno exe with Defender, and clicking through every screen of the built app with the dev tools console open (it now runs under a stricter CSP: `base-uri 'none'`, `form-action 'none'`).
- **Replace `chrono`** in a later version: [docs/CHRONO_REPLACEMENT_PLAN.md](docs/CHRONO_REPLACEMENT_PLAN.md).
- **Pass 7 fixes are uncommitted and unbuilt** (see [pass 7](docs/PRODUCTION-READINESS-AUDIT-2026-11-20-pass7.md), "Remediation status"): the full upgrade is panic-guarded, it refuses kept `*-previous-*` / `*-failed-*` component copies, the old-install delete lists "Leave" items, and unreadable files are reported in the config review. Bump the version and rebuild with `scripts\build-gui-release.ps1` before the VM run.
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
