; Installer of the desktop app, for Inno Setup 6.
; Usage: iscc /DVersion=1.2.3 /DBinary=C:\path\rustle-desktop.exe /O<folder> /F<name> windows.iss

[Setup]
AppId={{6F0C1B52-7A5E-4C0B-9C39-52D1C1A0B7E4}
AppName=Rustle
AppVersion={#Version}
AppPublisher=Rustle contributors
AppPublisherURL=https://github.com/a-mayur/rustle
; For the current user only, so it needs no administrator.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Rustle
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=rustle.ico
UninstallDisplayIcon={app}\rustle-desktop.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
; PrepareToInstall stops the app.
CloseApplications=no

[Files]
Source: "{#Binary}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
; Windows shows notifications only for an app whose shortcut has this id. See src/system.rs.
Name: "{autoprograms}\Rustle"; Filename: "{app}\rustle-desktop.exe"; AppUserModelID: "Rustle.Desktop"

[Registry]
; Written by the "Start Rustle when I sign in" setting.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Rustle"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\rustle-desktop.exe"; Description: "Start Rustle"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM rustle-desktop.exe"; Flags: runhidden; RunOnceId: "StopRustle"

[Code]
{ Rustle keeps running in the tray, so an update has to stop it. Downloads resume afterwards. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExitCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM rustle-desktop.exe', '', SW_HIDE, ewWaitUntilTerminated, ExitCode);
  Sleep(500);
  Result := '';
end;
