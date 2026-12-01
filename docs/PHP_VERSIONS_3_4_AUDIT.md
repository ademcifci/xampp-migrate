# Kept PHP versions: 3.4.0 qualification

2026-12-02. Implements S7–S9 of
[the agreed PHP plan](PHP_SETTINGS_AND_VERSIONS_PLAN.md). Reviewed against
[accepted risks](ACCEPTED-RISKS.md); no download trust policy or dependency was
added. Canonical release build is the remaining local gate at this point.

## Reviewed behavior

- The active folder remains `php`; exact PHP 8 versions are kept under
  `php-versions/<version>`. Folder names cannot select another path, and
  junctions in the collection or a selected version are refused.
- GUI and CLI installation use official pinning, preparation, extension and
  settings carry, isolated Apache testing, source fingerprints and file hashes.
  A preparation without a passing test server cannot install a kept version.
- Kept switching uses the existing PHP switch, panic protection, typed-root
  authorization, administrator check, Apache restart, site checks and rollback.
  Target startup and Apache loading are tested before stopping the live Apache.
  Xdebug status resolves future active-folder paths against the kept version.
- `kept: true` journals have constrained source/destination paths. Recovery
  recognizes copies under the collection even when `php` is temporarily absent.
  Rollback returns the target to its kept path and preserves its own settings.
- Finalize-with-Keep records its destination before renaming a previous PHP.
  It refuses collisions and unrelated previous-folder paths. An archive failure
  leaves a recoverable journal; retry completes it without overwriting a kept
  version. Finalizing a kept switch preserves both versions.
- Removal is a typed-root action using the existing guarded delete. Open
  component and full-upgrade changes block it. Only an exact kept path can be
  selected; the active `php` folder cannot be selected.
- All three new settings default off and report environment overrides. Carry
  records its choice in the assembly evidence, validates against the new Apache,
  copies and checks kept files, and refuses a changed setting or collection.
  Review says which versions carry or stay with the old install. The preview's
  size feeds the existing estimate.
- Backups record the inclusion choice, versions and size in their restore
  notes. Included versions are copied and inventoried; excluded versions stay
  outside the file backup. Later database-export manifest updates preserve the
  recorded file-copy choice.
- End-of-life installation requires both its setting and explicit confirmation,
  and retains the same official release/checksum agreement. Normal PHP updates
  still refuse end-of-life targets. Existing kept versions remain switchable
  with a warning.

## Local evidence before the release build

- Workspace Rust tests: **1,840 passed, 32 ignored**, including 1,706 library
  tests and 51 GUI-library tests. The sandboxed focused run encountered the
  existing process-inventory restriction; the unrestricted workspace run passed.
  Log: `.local-work/kept-php-workspace.log`.
- Clippy passed with warnings denied. Logs:
  `.local-work/kept-php-clippy.log` and `kept-php-clippy-final.log`.
- Complete browser suite and carry review passed. Additional focused checks
  cover declining the extra end-of-life confirmation, Keep/Delete exclusivity,
  the typed Keep action, and preservation of both versions at finalization.
  Logs: `.local-work/kept-php-ui-full.log` and
  `kept-php-ui-update-retry.log`; the Versions scenario also passed separately.
- The real ignored qualification passed on fresh program-only copies using
  PHP **8.2.12 and 8.2.0**, an isolated loopback Apache and no database. It
  switched both ways, preserved each version's settings, forced an HTTP 500,
  verified automatic rollback and then removed the kept target. Runtime
  **103.36 s**. Log: `.local-work/kept-php-real-lean.log`.
  The test stopped its Apache afterward. Earlier attempts using archived
  fixtures were refused by the existing isolation guard because their configs
  contained stale paths; no isolation check was bypassed.
- The first canonical gate stopped at the existing carry-review startup
  test's fixed delay. The focused carry suite passed. Chromium was refreshed
  as required, and that test now waits for the expected results title and
  review summary instead of assuming startup finishes in 400 ms. Its
  assertions and the complete release gate remain enabled.
- Formatting, whitespace and third-party notices checks passed. No dependency
  changed; the two lock files carry the application version bump only.

## Remaining qualification

The real run above covers two patch versions on the same line. It does not
qualify cross-line installation, actual end-of-life downloads, installer/GUI
acceptance, or full upgrades with both carry choices and restores with both
backup choices. Those remain disposable-VM checks from the plan.

The owner confirmed the staged 3.3.1 VM upgrade had not started. Its kit remains
unchanged, and all five verified artifacts plus their hash record were copied
to `release archive/candidate-3.3.1-before-3.4.0`. No host production XAMPP
files, services or database were changed. Nothing was pushed or published.
