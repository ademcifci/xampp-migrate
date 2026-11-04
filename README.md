# xampp-toolbox

Windows CLI for **discovering** a XAMPP install, **auditing**, **planning**, **backing up**, **verifying**, **staging** a new official XAMPP build, **preparing** a read-only cutover report, and building a **config package** with path rewrites.

It generalizes the PowerShell archive in the parent folder: manifests, SHA256 checks, Robocopy with `mysql\data` excluded, verified SourceForge ZIP staging, and explicit phases instead of hard-coded `D:\` paths.

## Requirements

- **Windows only** — the CLI and desktop app do not build on Linux/macOS.
- Windows 10/11
- [Rust](https://rustup.rs/) 1.75+ (to build)
- A **standard Windows XAMPP** install (`apache`, `mysql`, `php`, `htdocs`) with **Apache and MariaDB registered as Windows services** for that folder (stock or renamed service names are fine). **Portable XAMPP is not supported.**
- For database listing/backup: MariaDB/MySQL running and credentials via the `XAMPP_TOOLBOX_DB_PASSWORD` env var (no `--db-password` CLI flag, so the password never sits in plaintext in this process's own command line)
- Network access for `stage` download (or supply `--archive-path`)

## Build

### CLI

```powershell
cd D:\dev\XAMPP-Upgrade\xampp-migrate
cargo build --release -p xampp-toolbox
.\installer\build-release.ps1   # optional: copy to dist\
```

Binary: `target\release\xampp-toolbox.exe`

### Desktop app (Tauri)

```powershell
npm install
npm run tauri:dev      # development
npm run tauri:build    # release installer
```

See [docs/GUI.md](docs/GUI.md).

For operation failures, the app footer shows the persistent diagnostic log and
an **Open logs folder** button (0.10.1+). See [diagnostics](docs/DIAGNOSTICS.md)
for locations, retention, redaction and what to collect for troubleshooting.

### Antivirus false positives

The binaries this project builds aren't code-signed, and they do things that heuristic scanners treat as suspicious: they download files, run `robocopy`, `sc.exe`, and `mysqldump`, stop and start Windows services, and can restart themselves as administrator. On the development machine, ESET's machine-learning detection reported the CLI's test binary (`target\debug\deps\xampp_toolbox-*.exe`) as an **ML/Augur trojan** and quarantined it as soon as cargo built it. The same happened with the source as it was before that day's changes, so it isn't tied to a particular change. Only ESET has been seen doing this so far, but other antivirus products may do the same.

**What it looks like:**

- `cargo test`: `could not execute process ... (never executed)`, with `The system cannot find the file specified. (os error 2)` or `Access is denied. (os error 5)`.
- `cargo build` or `cargo clippy`: `failed to link or copy ... build-script-build.exe ... Access is denied. (os error 5)`.

**What to do:**

1. Check your antivirus's quarantine or detection history first, and confirm that what it caught is a file under this repo's `target\` folder.
2. Exclude **only** `target\`, not the whole repo or your dev folder. In ESET: Advanced setup (F5) → Exclusions → Performance exclusions, add `D:\dev\XAMPP-Upgrade\xampp-migrate\target\*` (the menu sits under Detection engine or Protections, depending on the version). In Microsoft Defender, from an administrator PowerShell: `Add-MpPreference -ExclusionPath "D:\dev\XAMPP-Upgrade\xampp-migrate\target"`.
3. Report the false positive to the vendor (for ESET, from the quarantined item, or by email to samples@eset.com).

You don't need to restore the quarantined file; the next build recreates it.

**Release builds** (`xampp-toolbox.exe`, the desktop app, and its MSI/NSIS installers) are unsigned unless a code-signing certificate is configured, so expect the same detection on other people's machines. Don't hand unsigned builds to anyone without warning them, and never ask anyone to turn their antivirus off to run one.

`npm run tauri:build` signs the app and both installers through [installer/sign.ps1](installer/sign.ps1) when these are set:

```powershell
$env:XAMPP_TOOLBOX_SIGN_THUMBPRINT = "<SHA-1 thumbprint of a code-signing certificate in your Personal store>"
$env:XAMPP_TOOLBOX_REQUIRE_SIGNING = "1"   # fail instead of building unsigned; use for anything you hand out
npm run tauri:build
```

Optional: `XAMPP_TOOLBOX_SIGN_TIMESTAMP` (timestamp server) and `XAMPP_TOOLBOX_SIGNTOOL` (path to `signtool.exe`). Without a thumbprint the build still works, prints an UNSIGNED warning for each file, and produces unsigned installers. The NSIS installer installs for all users (Program Files), so the app it relaunches as administrator can't be replaced by a standard user.

## Install (local)

```powershell
cargo install --path . --force
```

## Recommended workflow

```powershell
$work = 'D:\xampp-toolbox-work'

xampp-toolbox audit --work-root $work
xampp-toolbox plan --work-root $work

$env:XAMPP_TOOLBOX_DB_PASSWORD = 'your-root-password'
xampp-toolbox backup --work-root $work
xampp-toolbox verify --work-root $work

# backup exits 2 if any DB export failed (pass --allow-partial on backup
# itself to exit 0 instead); stage separately needs --allow-partial-backup
# to proceed past a backup already marked partial/failed
xampp-toolbox stage --work-root $work --allow-partial-backup

xampp-toolbox prepare --work-root $work
xampp-toolbox config-package --work-root $work   # target root defaults to --xampp-root / auto-detect

# Isolated test stack (staged tree only)
xampp-toolbox test isolate --work-root $work
xampp-toolbox test validate --work-root $work
xampp-toolbox test db-init --work-root $work
xampp-toolbox test db-start --work-root $work
xampp-toolbox test db-import --work-root $work
xampp-toolbox test apache-smoke --work-root $work
xampp-toolbox test db-stop --work-root $work

xampp-toolbox wordpress init-catalog --work-root $work
xampp-toolbox wordpress readiness --work-root $work
xampp-toolbox wordpress configure-db --work-root $work --site wp-clone-test
xampp-toolbox wordpress configure-db --work-root $work --site wp-clone-test --approve
xampp-toolbox wordpress prepare-http --work-root $work --site wp-clone-test --approve
xampp-toolbox rehearse --work-root $work --xampp-root C:\xampp

xampp-toolbox cutover plan --work-root $work --xampp-root C:\xampp
xampp-toolbox cutover gates --work-root $work --xampp-root C:\xampp
xampp-toolbox cutover backup-services --work-root $work
# execute always stops: manual cutover only
xampp-toolbox cutover execute --work-root $work --xampp-root C:\xampp --approve
```

Helper script: `.\scripts\wizard.ps1` — runs `audit`, `plan`, and `cutover gates` (and, with `-CutoverWizard`, starts a wizard session) and prints the next commands to run; it does not drive backup/stage/the wizard loop itself, so you still run those steps by hand.

Use a local ZIP instead of download:

```powershell
xampp-toolbox stage --work-root $work --archive-path 'D:\Downloads\xampp-windows-x64-8.2.12-0-VS16.zip' --allow-partial-backup
```

## Commands

| Command | Purpose |
|---------|---------|
| `phases` | List migration phases |
| `detect` | JSON install snapshot |
| `audit` | Read-only audit report |
| `plan` | Write `migration-plan.json` |
| `backup` | SQL dumps + Robocopy files |
| `verify` | Check manifest hashes |
| `release list` / `release list --online` | Pinned (trusted) versions / live SourceForge list |
| `phpmyadmin check` | Read-only configuration, alias and website-PHP compatibility inspection; redacted JSON |
| `phpmyadmin release list [--online]` | Recorded or live upstream release metadata; does not pin/download/install |
| `phpmyadmin release pin <version> [--approve]` | Verify both published hashes and the ZIP; `--approve` saves the trusted pin |
| `phpmyadmin download <version>` | Verify and safely extract a pinned release into the work folder; leaves XAMPP alone |
| `phpmyadmin baseline <version> [--offline]` | Verify an archived comparison release separately from update pins |
| `phpmyadmin prepare <version> [--offline] [--fix <name>]` | Prepare/review files; optional cookie-secret, cookie-auth and retired-settings fixes; run validate next |
| `phpmyadmin web-check <version> [--port 8189]` | Isolated credential-free release page/assets check |
| `phpmyadmin storage-check <version>` | Read-only configuration-storage table/control-user checks |
| `phpmyadmin create-missing-tables <version> --approve --confirm-root <install>` | Create only explicitly approved missing tables from the pinned release; never ALTER or GRANT |
| `phpmyadmin validate <version> [--port 8189]` | Validate preserved configuration, storage and login; bind readiness to exact files/runtime |
| `phpmyadmin switch <version> --approve --confirm-root <install>` | Verified journaled folder swap with health checks and automatic rollback |
| `phpmyadmin rollback/recover --approve --confirm-root <install>` | Restore the previous copy, reconciling interrupted renames |
| `phpmyadmin finalize [--delete-old --approve --confirm-root <install>]` | Archive the journal; keep the retained copy unless deletion is explicitly approved |
| `phpmyadmin status` | Show recovery state and still-valid prepared versions |
| `phpmyadmin test-instance-create <destination> --port <http> --db-port <db>` | Credential-free copied-program test instance; never copies vendor database data |
| `recovery-copy start [--from <dir>] [--port 3310]` / `export [--database <name>]` / `stop` / `remove` | After a full-upgrade rollback: copy the moved-aside install's MariaDB into the work folder, start it on loopback, export databases ([OPERATOR.md](docs/OPERATOR.md#getting-data-back-after-a-rollback)) |
| `release pin <version>` | Download, verify, and (with `--approve`) trust a new version for `stage`; use `--without-feed-md5` only when the feed omits MD5 |
| `stage` | Verify ZIP SHA256, extract to `staged/xampp-<version>/` |
| `prepare` | Compare live vs staged (read-only) |
| `config-package` | Path-rewritten `php.ini`, `my.ini`, phpMyAdmin config |
| `test isolate` | Staged Apache 8080 + MariaDB 3307 config |
| `test validate` | Config checks + `httpd -t` |
| `test db-init` / `db-start` / `db-stop` | Isolated MariaDB under `isolated-mariadb/` |
| `test db-import` | Load backup SQL into test DB on 3307 |
| `test apache-smoke` | Short-lived HTTP check on 8080 |
| `wordpress scan` | Inventory `wp-config.php` sites + rollout status |
| `wordpress readiness` / `configure-db` / `prepare-http` | Staged rollout (preview unless `--approve`) |
| `rehearse` | Read-only cutover checklist |
| `cutover plan` / `gates` / `backup-services` | Cutover prep |
| `cutover wizard list-steps` | Wizard step list + default mode |
| `cutover wizard start` | New `cutover-wizard-session.json` |
| `cutover wizard run` | Run current (or `--step`) wizard step |
| `cutover wizard status` / `write-profile` | Session JSON / assembly profile template |
| `cutover wizard acknowledge-weak-baseline` | Accept a weak HTTP health baseline before promote |

Desktop app: [docs/GUI.md](docs/GUI.md). Guided cutover: [docs/CUTOVER_WIZARD.md](docs/CUTOVER_WIZARD.md).

## Workspace layout

```
work-root/
  migration-plan.json
  cutover-wizard-session.json
  cutover-wizard/assembly-profile.json
  cutover-wizard/promotion-preview/
  mysql-data-recovery/            # cold datadir copy (wizard step)
  backups/<timestamp>/...
  staged/xampp-<version>/xampp/    # after stage
  known-releases.json             # pinned XAMPP versions (release pin)
  reports/
    Audit-*/
    Stage-*/
    Prepare-*/
    ConfigPackage-*/
```

## Testing

Run the full gate locally before pushing:

```powershell
.\scripts\check.ps1                  # cargo test/clippy (workspace) + UI typecheck/build
.\scripts\check.ps1 -IncludeUiSmoke  # + Playwright UI smoke test (one-time: npx playwright install chromium)
```

**GitHub Actions** (`.github/workflows/ci.yml`) runs the same `check.ps1 -IncludeUiSmoke` on `windows-latest` for pull requests, pushes to `main`/`master`, and manual runs. A separate job audits npm and Rust dependencies; vulnerabilities fail that job while informational Rust warnings remain visible.

If a test binary "can't be found" or a build fails with "Access is denied" on an `.exe` under `target\`, see [Antivirus false positives](#antivirus-false-positives).

| Layer | Where |
|-------|-------|
| Unit tests | `src/**/*.rs` (`#[cfg(test)]` modules) and `src-tauri/src/commands.rs` |
| Integration tests | `tests/*.rs` — fake ZIP fixtures, temp work-roots, real robocopy/sc.exe against fake install trees; no network, no real XAMPP or Windows services required |
| UI smoke test | `ui-tests/smoke.mjs` (`npm run test:ui`) — drives the real compiled frontend in headless Chromium against a mocked Tauri IPC bridge |

The wizard's integration tests deliberately never go live (production writes/reads both disabled) — this project's own dev machine runs real XAMPP services, and a test that accidentally issued a real `sc.exe stop` could take down a developer's running Apache/MySQL. Dry-run mode is guaranteed safe while still exercising the same `run_step` dispatch, session locking, and recording a live run goes through.

**Ignored / vendor qualification tests** (optional; not part of the default gate):

| Test | Command | Requires |
|------|---------|----------|
| Disposable export/import + resume (`tests/real_stack.rs`) | `.\scripts\check.ps1 -RealStackVendorRoot 'D:\xampp'` | Free ports **3307** and **8080**; copies vendor binaries only — never touches production services |
| InnoDB tablespace repair (`tests/tablespace_repair.rs`) | `cargo test --test tablespace_repair -- --ignored --nocapture` | Vendor tree + free **127.0.0.1:3318** (see test module comment) |
| phpMyAdmin download/prepare qualification (`src/phpmyadmin_update/*_tests.rs`) | `cargo test phpmyadmin -- --ignored` | Network; disposable folders only |
| MariaDB/phpMyAdmin vendor copies (`XAMPP_TOOLBOX_TEST_VENDOR_ROOT`) | `cargo test -- --ignored` with env set | Official binaries under the given XAMPP root |

The desktop app footer (**Work folder locked?**) and CLI `cutover wizard lock-status` / `break-lock` clear stale `autopilot-run.lock` or `cutover-wizard-session.lock` files when no other instance is running.

## Roadmap

The component-update feature branch has the complete phpMyAdmin CLI/GUI flow:
trusted releases, file/configuration preparation, approved storage-table fixes,
authenticated validation, installation, recovery, rollback and finalization.
See the [phpMyAdmin guide](docs/PHPMYADMIN_UPDATE_GUIDE.md) for confirmation rules
and recovery. Local qualification uses copied Apache/PHP/MariaDB programs and
synthetic data; Windows VM/installer acceptance remains separate.
PHP and MariaDB component updates (check, prepare, switch, rollback, finalize) are
available in the CLI and desktop app. See [OPERATOR.md](docs/OPERATOR.md) (MariaDB-only
update) and the [phpMyAdmin guide](docs/PHPMYADMIN_UPDATE_GUIDE.md). phpMyAdmin was
the last component-update feature completed on the branch; see
[component progress](docs/COMPONENT_UPDATES_PROGRESS.md) for the handoff.

See [docs/FEATURE_MATRIX.md](docs/FEATURE_MATRIX.md).

In progress: an installer-style **automatic upgrade** mode. [docs/AUTOMATED_MODE_PLAN.md](docs/AUTOMATED_MODE_PLAN.md) has the plan, and its "Where we're up to" section says what's done and what's next.

## Safety

- **Stage** only downloads/extracts beside your install; it does not register services or replace production paths.
- **Config package** writes under `reports/`; it does not install files into production.
- **Cutover wizard** defaults to dry-run on production; enable reads/writes only with explicit opt-in (see CUTOVER_WIZARD.md).
- **One-shot `cutover execute`** remains blocked; use the wizard or automatic upgrade mode.
- **Rollback path** defaults to a sibling folder next to your XAMPP install (e.g. `C:\xampp-original`), not a fixed drive letter. Override with `--rollback-root` or the GUI field (saved when you save settings).

### Production access (CLI vs GUI)

| Action | CLI | Desktop app |
|--------|-----|-------------|
| Read production files (cold snapshot, `httpd -t`) | `--allow-production-reads` **or** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_READS=1` | Authorize session **or** readonly checkbox **or** env var |
| Write production (stop services, promote) | `--allow-production-cutover` **and** `XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES=1` | Authorize session (admin + typed path) **or** checkbox **and** env var |

Reads and writes use different rules on purpose: writes always need an extra explicit env var on the CLI unless you authorize in the app.

### Security notes (local admin tool)

- Database password: use `XAMPP_TOOLBOX_DB_PASSWORD` or the GUI session field (not persisted in settings JSON). The CLI has no `--db-password` flag so the value does not appear in this process's command line.
- When a password is set, MySQL clients get it from a short-lived `--defaults-extra-file` under `%TEMP%`, passed as the first option. `--no-defaults` is not passed in that case (it would stop the client reading the password file), so the client also reads the usual option files, such as `my.ini`. Host, port, protocol and user are always passed explicitly and override those files. Without a password, `--no-defaults` is passed.
- Isolated test DB credentials are stored under the work root with Windows DPAPI (`isolated-mariadb/admin.dpapi`).
- Do not treat SQL verification as a restore test. Use `mysql-data-recovery` (wizard cold snapshot) for DR planning.
- **Release trust model**: `stage` only ever trusts a version listed in `known-releases.json` under your work-root. The 8.2.12 entry is built in — its SHA256 was originally recorded by hand (apachefriends.org only publishes MD5/SHA1) and independently verified against a fresh download (2026-10-13, exact match). Any other version must go through `release pin <version> --approve`, which downloads it, computes the SHA256 itself, cross-checks it against the MD5 SourceForge's file feed publishes when available, and only then writes the pin (if the feed omits MD5, `--approve` requires `--without-feed-md5` after you have verified the build yourself). `stage` fails safe (refuses to extract) on any future hash mismatch regardless of how a version was pinned. Limitation: the MD5 and the ZIP both come from SourceForge, so the cross-check catches a corrupted or truncated download, not a release replaced at the source — pinning trusts what SourceForge served at that moment, and later downloads are held to that SHA256. For a build shared outside your machine, compare the SHA256 with apachefriends.org's published SHA1/MD5 by hand before `--approve`. (PHP pins are stronger: windows.php.net's `releases.json` and `sha256sum.txt` must agree.)

### Example: safe wizard dry run (CLI)

```powershell
$w = 'D:\xampp-toolbox-work'
xampp-toolbox cutover wizard start --work-root $w --xampp-root D:\xampp
xampp-toolbox cutover wizard run --work-root $w
# repeat run until complete; production steps print planned_commands only
```

## License

MIT
