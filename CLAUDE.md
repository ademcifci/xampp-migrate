# Repo rules

## Building an installable release

Never build a release (anything you'll publish, hand over, or install on another
machine) any way other than this. Mixing build commands or `CARGO_TARGET_DIR`
values has produced a published NSIS installer that doesn't match the tested
binary, which Windows then flags as a virus on a clean machine — see
[README.md § Release build procedure](README.md#release-build-procedure-required)
for the incident.

1. Work from the repo root (`xampp-migrate`).
2. Set `$env:CARGO_TARGET_DIR` to `<repo>\target` before building. Never copy
   installers from `cursor-sandbox-cache` or any other `CARGO_TARGET_DIR`.
3. Run **only**: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-gui-release.ps1`
4. Do **not** pass `-SkipTests` for a build you intend to ship.
5. Do **not** run `npm run tauri:build` in isolation and then copy the
   NSIS/MSI installer from a different `target\` than the portable exe.
6. If `check.ps1` fails on Playwright, run `npx playwright install chromium`,
   then rerun the script.

Before reporting a release build done, verify and report:

- `release-hashes.json` at the repo root was updated by this run.
- `SHA256(release\xampp-toolbox-gui-<ver>.exe)` equals
  `SHA256(target\release\xampp-toolbox-gui.exe)`.
- All four artifact names and SHA-256 values from `release-hashes.json`.

If a freshly built installer still gets flagged as a virus after following
this procedure, don't assume it's the baseline unsigned-binary AV noise
(documented in README.md) — first rule out a stale build with
`cargo clean --release` (same `CARGO_TARGET_DIR`), then rerun
`scripts\build-gui-release.ps1` end to end before investigating further.
