# Inno Setup EXE

Install Inno Setup 6 on the build machine (or put `ISCC.exe` on PATH).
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
  -MsiPath "release/XAMPP Toolbox_2.0.5_x64_en-US.msi" -Version 2.0.5
```

For a different compiler location, pass `-CompilerPath "C:\path\ISCC.exe"`.
Repackaging alone does not update the release hash manifest; verify the MSI
against the existing manifest before repackaging and record the new EXE hash.

Silent installation supports Inno Setup's `/VERYSILENT /SUPPRESSMSGBOXES
/NORESTART /RESTARTEXITCODE=3010`. The bootstrapper forwards silent operation
and suppresses MSI restarts, leaving restart handling to Inno Setup.

Qualification on a disposable Windows VM remains required for fresh install,
upgrade from an MSI install, uninstall, missing WebView2, MSI failures, restart
requests and antivirus checks. Building the EXE does not establish antivirus
acceptance. The setup EXE, like the other release artifacts, is unsigned.
