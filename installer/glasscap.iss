; Built by scripts\release.ps1
#ifndef Version
  #define Version "1.1.0"
#endif
#ifndef BinDir
  #define BinDir "..\target\x86_64-pc-windows-msvc\release"
#endif

[Setup]
AppId={{7B1D3C52-8E4A-4F0B-9C27-5A6E1D9F4B83}
AppName=glasscap
AppVersion={#Version}
AppVerName=glasscap {#Version}
AppPublisher=samuelthomask
AppPublisherURL=https://github.com/samuelthomask/glasscap
AppSupportURL=https://github.com/samuelthomask/glasscap/issues
AppUpdatesURL=https://github.com/samuelthomask/glasscap/releases
VersionInfoVersion={#Version}
; Per user: no administrator rights needed.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\glasscap
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
; Restart Manager would offer to close the game that has the hook loaded.
CloseApplications=no
LicenseFile=..\LICENSE
SetupIconFile=..\crates\app\glasscap.ico
UninstallDisplayIcon={app}\glasscap.exe
OutputDir=..\release
OutputBaseFilename=glasscap-{#Version}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "cs"; MessagesFile: "compiler:Languages\Czech.isl"

[CustomMessages]
en.InUse=glasscap is still in use. Quit it from its icon next to the clock, close any game it limits, then try again.
cs.InUse=glasscap se právě používá. Ukončete ho přes ikonu u hodin, zavřete hru, které limituje FPS, a zkuste to znovu.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\glasscap.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\glasscap_hook.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\glasscap"; Filename: "{app}\glasscap.exe"
Name: "{autodesktop}\glasscap"; Filename: "{app}\glasscap.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\glasscap.exe"; Description: "{cm:LaunchProgram,glasscap}"; Flags: nowait postinstall skipifsilent

[Code]
// A loaded exe or DLL cannot be opened for writing.
function Locked(const Name: String): Boolean;
var
  Stream: TFileStream;
begin
  Result := False;
  if FileExists(Name) then
  try
    Stream := TFileStream.Create(Name, fmOpenReadWrite or fmShareExclusive);
    Stream.Free;
  except
    Result := True;
  end;
end;

// A window hidden in the notification area keeps the exe loaded; ask it to
// exit. The message is WM_APP + 3, see window.rs.
procedure QuitRunning;
var
  Window: HWND;
begin
  Window := FindWindowByClassName('glasscap');
  if Window <> 0 then
  begin
    PostMessage(Window, $8003, 0, 0);
    Sleep(1500);
  end;
end;

function InUse: Boolean;
begin
  Result := Locked(ExpandConstant('{app}\glasscap.exe')) or
    Locked(ExpandConstant('{app}\glasscap_hook.dll'));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  QuitRunning;
  if InUse then
    Result := CustomMessage('InUse');
end;

function InitializeUninstall: Boolean;
begin
  QuitRunning;
  Result := not InUse;
  if not Result then
    SuppressibleMsgBox(CustomMessage('InUse'), mbError, MB_OK, IDOK);
end;
