# AGENTS.md

These instructions apply throughout the `xampp-migrate` repository.

## Model preferences

- Use GPT-6.2 Sol for planning.
- Use GPT-6.1 Terra or GPT-6 Luna for implementation and tests.
- Apply these preferences when the client supports model selection or
  subagent routing. Otherwise, continue with the active model.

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
7. The script refuses to reuse a version `release-hashes.json` already records
   for a different commit; bump the version instead. Never pass
   `-RebuildSameVersion` for a build that changes source. `scripts\release-status.ps1`
   (read-only) says whether `release\` is CURRENT or STALE against HEAD.

Before reporting a release build done, verify and report:

- `release-hashes.json` at the repo root was updated by this run.
- `SHA256(release\xampp-toolbox-gui-<ver>.exe)` equals
  `SHA256(target\release\xampp-toolbox-gui.exe)`.
- All artifact names and SHA-256 values from `release-hashes.json`
  (the desktop exe, the MSI, the CLI exe, the Inno setup exe and
  `THIRD-PARTY-NOTICES.txt`), and that it records
  `"msi_payload_matches_exe": true` (the script unpacks the MSI and checks
  its app against `target\release`, allowing only Tauri's bundle-type marker).

If `Cargo.lock` or `package-lock.json` changes, run
`node scripts/third-party-notices.mjs` and commit `THIRD-PARTY-NOTICES.txt`;
the release build refuses a stale copy.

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

Two installers ship, and both are built by `scripts\build-gui-release.ps1`:
the **MSI** (`XAMPP Toolbox_<ver>_x64_en-US.msi`) and the **Inno Setup exe**
(`XAMPP-Toolbox-<ver>-x64-setup.exe`), a thin bootstrapper that extracts and
runs that same MSI. The owner decided on 2026-11-20 to keep the Inno exe. The
MSI stays the primary, recommended installer, and the one to test first.

The **NSIS** `_setup.exe` is no longer built (decided 2026-11-14;
`tauri.conf.json` bundles `msi` only), and Tauri offers no other exe
installer format. Do not add NSIS back, or any other self-extracting exe
installer beyond the Inno one, without being asked. Why: confirmed
2026-11-09, a correctly-built, hash-matched NSIS installer was quarantined by
Windows Defender as `Behavior:Win32/DefenseEvasion.A!ml` on a clean VM; the
MSI from the same build, same source, installed clean on the same VM. See
[README.md § Antivirus false positives](README.md#antivirus-false-positives)
for the full writeup — this is believed to be a false positive tied to the
NSIS self-extracting-stub format itself, not this app's code, so don't
re-investigate it as an app bug without new evidence (e.g. the MSI also
getting flagged, which hasn't happened). The Inno exe is a different format
and has not been scanned on a clean Defender VM; if it is flagged, report that
as a finding about the Inno exe, not as a reason to touch the MSI.
