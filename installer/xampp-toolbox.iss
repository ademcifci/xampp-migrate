; Inno Setup bootstrapper for the same MSI shipped separately.
; Windows Installer owns the app's files, upgrades, shortcuts and uninstall.
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef MsiPath
  #error MsiPath is required
#endif
#ifndef SetupOutputDir
  #error SetupOutputDir is required
#endif

[Setup]
AppId=com.xampp-toolbox.desktop.bootstrapper
AppName=XAMPP Toolbox
AppVersion={#AppVersion}
AppPublisher=XAMPP Toolbox
VersionInfoVersion={#AppVersion}
OutputDir={#SetupOutputDir}
OutputBaseFilename=XAMPP-Toolbox-{#AppVersion}-x64-setup
SetupIconFile=..\src-tauri\icons\icon.ico
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
CreateAppDir=no
Uninstallable=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=no
; Exists while XAMPP Toolbox (app or CLI) runs an operation
; (xampp_toolbox::keep_awake::OPERATION_MUTEX): setup waits rather than
; replace the app mid-switch.
AppMutex=XAMPPToolbox.OperationRunning
CloseApplications=no
RestartApplications=no
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#MsiPath}"; DestName: "xampp-toolbox.msi"; Flags: dontcopy

[Code]
var
  RestartNeeded: Boolean;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ExitCode: Integer;
  Parameters: String;
begin
  if CurStep <> ssInstall then Exit;
  WizardForm.StatusLabel.Caption := 'Installing XAMPP Toolbox...';
  ExtractTemporaryFile('xampp-toolbox.msi');
  Parameters := '/i "' + ExpandConstant('{tmp}\xampp-toolbox.msi') + '" /norestart';
  if WizardSilent then
    Parameters := Parameters + ' /qn'
  else
    Parameters := Parameters + ' /passive';
  if not Exec(ExpandConstant('{sys}\msiexec.exe'), Parameters, '',
    SW_SHOWNORMAL, ewWaitUntilTerminated, ExitCode) then
    RaiseException('Windows Installer could not start: ' + SysErrorMessage(ExitCode));
  Log(Format('Windows Installer exit code: %d', [ExitCode]));
  if ExitCode = 1602 then
    RaiseException('XAMPP Toolbox installation was cancelled. Nothing was installed.');
  if ExitCode = 1618 then
    RaiseException('Another installation is running. Wait for it to finish, then run this setup again.');
  if ExitCode = 1638 then
    RaiseException('Another version of XAMPP Toolbox is already installed. Uninstall it from Settings > Apps, then run this setup again.');
  if (ExitCode <> 0) and (ExitCode <> 3010) and (ExitCode <> 1641) then
    RaiseException(Format('XAMPP Toolbox installation failed (Windows Installer code %d).', [ExitCode]));
  RestartNeeded := (ExitCode = 3010) or (ExitCode = 1641);
end;

function NeedRestart: Boolean;
begin
  Result := RestartNeeded;
end;
