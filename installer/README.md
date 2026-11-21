# Inno Setup EXE

Install **Inno Setup 7.1.1 (64-bit)** on the build machine. The packaging script
prefers Inno Setup 7 under Program Files, even if PATH points at an older
side-by-side installation. If Inno 7 isn't installed, it checks PATH and then
the legacy Inno Setup 6 location. `-CompilerPath` overrides discovery.
`scripts/build-gui-release.ps1` builds the desktop app, CLI and MSI, then
packages that exact MSI as `XAMPP-Toolbox-<version>-x64-setup.exe` and includes
the setup EXE in `release-hashes.json`.

The EXE is an Inno Setup bootstrapper: it extracts the MSI temporarily and
waits for Windows Installer. The MSI owns installed files, shortcuts, upgrades
and the single entry in Installed apps. The bootstrapper has no separate
uninstaller. Failed MSI installation fails setup; MSI exit codes 3010 and 1641
request a restart. No XAMPP services or database files are managed by this wrapper.

To repackage a verified existing MSI without rebuilding the application:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File installer/build-inno-setup.ps1 `
  -MsiPath "release/XAMPP Toolbox_2.0.7_x64_en-US.msi" -Version 2.0.7
```

For a different compiler location, pass `-CompilerPath "C:\path\ISCC.exe"`.
Repackaging the real `release` folder checks the MSI against
`release-hashes.json` first and refuses one that differs. It then updates the
setup EXE's hash there and writes a `bootstrapper_repackage` entry (compiler
version, embedded MSI SHA-256, commit). Commit that file with the new EXE; don't
edit it by hand. A full build by `scripts/build-gui-release.ps1` passes `-Fresh`,
which skips the check because that run just built the MSI.

Silent installation supports Inno Setup's `/VERYSILENT /SUPPRESSMSGBOXES
/NORESTART /RESTARTEXITCODE=3010`. The bootstrapper forwards silent operation
and suppresses MSI restarts, leaving restart handling to Inno Setup.

Qualification on a disposable Windows VM remains required for fresh install,
upgrade from an MSI install, uninstall, missing WebView2, MSI failures, restart
requests and antivirus checks. Building the EXE does not establish antivirus
acceptance. The setup EXE, like the other release artifacts, is unsigned.
