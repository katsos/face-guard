; The installer. package.ps1 builds it: ISCC /DAppVersion=<version> face-guard.iss
#ifndef AppVersion
  #error Run package.ps1, which passes the version
#endif

[Setup]
AppId=FaceGuard
AppName=Face Guard
AppVersion={#AppVersion}
AppVerName=Face Guard {#AppVersion}
AppPublisher=Nikos Katsos
AppPublisherURL=https://github.com/katsos/face-guard
VersionInfoVersion={#AppVersion}
; For the current user only: no administrator rights.
PrivilegesRequired=lowest
; Settings and statistics live next to the program, so this folder must not change.
DefaultDirName={localappdata}\Programs\Face Guard
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
MinVersion=10.0
; The program holds this mutex: setup and uninstall ask the user to quit it first.
AppMutex=FaceGuardSingleInstance
SetupIconFile=assets\face-guard.ico
UninstallDisplayIcon={app}\face-guard.exe
WizardStyle=modern
OutputDir=release
OutputBaseFilename=Face-Guard-Setup-{#AppVersion}

[Files]
Source: "target\release\face-guard.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "release\LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Face Guard"; Filename: "{app}\face-guard.exe"; WorkingDir: "{app}"; Comment: "Alerts you when you touch your face"

[Run]
Filename: "{app}\face-guard.exe"; Description: "Start Face Guard"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\face-guard.toml"
Type: files; Name: "{app}\face-guard-stats.csv"
Type: files; Name: "{app}\face-guard-stats.unreadable.csv"
; Setup only removes a folder it made itself, and install.ps1 made it for zip users.
Type: dirifempty; Name: "{app}"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

{ The program itself writes this value, when "Start with Windows" is on. }
procedure CurStepChanged(CurStep: TSetupStep);
begin
  { It may still point at an earlier place. }
  if (CurStep = ssPostInstall) and RegValueExists(HKCU, RunKey, 'FaceGuard') then
    RegWriteStringValue(HKCU, RunKey, 'FaceGuard', ExpandConstant('"{app}\face-guard.exe"'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if (CurUninstallStep = usUninstall) and RegQueryStringValue(HKCU, RunKey, 'FaceGuard', Command)
    and (CompareText(Command, ExpandConstant('"{app}\face-guard.exe"')) = 0) then
    RegDeleteValue(HKCU, RunKey, 'FaceGuard');
end;
