# Repo rules

## Building an installable release

Never build a release (anything you'll publish, hand over, or install on another
machine) any way other than this. Mixing build commands or `CARGO_TARGET_DIR`
values has produced a published installer that doesn't match the tested
binary, which Windows then flags as a virus on a clean machine — see
[README.md § Release build procedure](README.md#release-build-procedure-required)
for the incident.

1. Work from the repo root (`xampp-migrate`).
2. Set `$env:CARGO_TARGET_DIR` to `<repo>\target` before building. Never copy
   installers from `cursor-sandbox-cache` or any other `CARGO_TARGET_DIR`.
3. Run **only**: `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-gui-release.ps1`
4. Do **not** pass `-SkipTests` for a build you intend to ship.
5. Do **not** run `npm run tauri:build` in isolation and then copy the
   MSI from a different `target\` than the portable exe.
6. If `check.ps1` fails on Playwright, run `npx playwright install chromium`,
   then rerun the script.

Before reporting a release build done, verify and report:

- `release-hashes.json` at the repo root was updated by this run.
- `SHA256(release\xampp-toolbox-gui-<ver>.exe)` equals
  `SHA256(target\release\xampp-toolbox-gui.exe)`.
- All three artifact names and SHA-256 values from `release-hashes.json`
  (the desktop exe, the MSI and the CLI exe).

If a freshly built installer still gets flagged as a virus after following
this procedure, don't assume it's the baseline unsigned-binary AV noise
(documented in README.md) — first rule out a stale build with
`cargo clean --release` (same `CARGO_TARGET_DIR`), then rerun
`scripts\build-gui-release.ps1` end to end before investigating further.

## Audits and reviews

Read [docs/ACCEPTED-RISKS.md](docs/ACCEPTED-RISKS.md) first. Do not report an
item listed there as a finding, and do not propose building it unprompted. For
example, trust on first use for a new XAMPP release's hash is deferred until
Apache Friends or SourceForge publish a SHA-256 or signature for the `.zip`.

## Recommending or testing an install

The **MSI** (`XAMPP Toolbox_<ver>_x64_en-US.msi`) is the only installer.
The **NSIS** `_setup.exe` is no longer built (decided 2026-11-14;
`tauri.conf.json` bundles `msi` only), and Tauri offers no other exe
installer format. Do not add it back, or another self-extracting exe
installer, without being asked. Why: confirmed 2026-11-09, a correctly-built,
hash-matched NSIS installer was quarantined by Windows Defender as
`Behavior:Win32/DefenseEvasion.A!ml` on a clean VM; the MSI from the same
build, same source, installed clean on the same VM. See
[README.md § Antivirus false positives](README.md#antivirus-false-positives)
for the full writeup — this is believed to be a false positive tied to the
NSIS self-extracting-stub format itself, not this app's code, so don't
re-investigate it as an app bug without new evidence (e.g. the MSI also
getting flagged, which hasn't happened).
