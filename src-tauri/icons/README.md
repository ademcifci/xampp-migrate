# Application icon

`source.svg` is the editable master for the XAMPP Toolbox icon: an orange toolbox
with an upward upgrade badge. Indigo follows the app palette; orange relates
to XAMPP. The mark uses no lettering so it stays readable at small sizes.

Regenerate the desktop assets from the repository root using the installed
Tauri CLI, then copy only its desktop outputs:

```powershell
npm.cmd run tauri -- icon src-tauri/icons/source.svg --output .local-work/app-icons
Get-ChildItem .local-work/app-icons -File | Copy-Item -Destination src-tauri/icons -Force
```

The bundle configuration references the PNG, ICO and ICNS assets here. The
ICO includes multiple sizes for Windows Explorer, shortcuts, taskbar and
window use. Generated Android/iOS folders are not used by this application.
Existing executables and installers keep their old icon until rebuilt.
