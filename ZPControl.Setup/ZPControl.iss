#ifndef AppVersion
  #error Pass the stable version from Cargo using tools\build.ps1 -Installer
#endif
#define AppSource "..\build\installed\ZP control"
#define ProductId "ZPControl.Windows.x64"
#define ProductSite "https://github.com/heavy333/ZP-control"

[Setup]
AppId={#ProductId}
AppName=ZP control
AppVersion={#AppVersion}
AppPublisher=heavy333
AppPublisherURL={#ProductSite}
AppSupportURL={#ProductSite}/issues
AppUpdatesURL={#ProductSite}/releases/latest
VersionInfoVersion={#AppVersion}
VersionInfoDescription=ZP control installer
VersionInfoProductName=ZP control
VersionInfoCompany=heavy333
PrivilegesRequired=lowest
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DefaultDirName={localappdata}\Programs\ZP control
DefaultGroupName=ZP control
AllowNoIcons=yes
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableWelcomePage=no
WizardStyle=modern dynamic
SetupIconFile=..\resources\mark.ico
UninstallDisplayIcon={app}\ZP control.exe
AppMutex=Local\ZPControl.Running.x64
SetupMutex=Local\ZPControl.Setup.x64
CloseApplications=no
RestartApplications=no
UsePreviousTasks=yes
OutputDir=..\build
OutputBaseFilename=ZP-control-Setup
Compression=lzma2/fast
SolidCompression=yes

[Messages]
WelcomeLabel2=Setup will install [name/ver] for this Windows account.%n%nZP control checks GitHub at startup. When a signed update is available, the app installs it and restarts automatically. You can turn this off in Settings > Windows.%n%nBefore recording, check your microphone and sharing settings.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#AppSource}\ZP control.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppSource}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppSource}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppSource}\Read me.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppSource}\media\ffmpeg.exe"; DestDir: "{app}\media"; Flags: ignoreversion
Source: "{#AppSource}\media\ffprobe.exe"; DestDir: "{app}\media"; Flags: ignoreversion
Source: "{#AppSource}\media\LICENSE"; DestDir: "{app}\media"; Flags: ignoreversion
Source: "{#AppSource}\media\README.txt"; DestDir: "{app}\media"; Flags: ignoreversion
Source: "{#AppSource}\licenses\Inter-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\Lucide-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\Rust-Components.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\Update-Components.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\WebView2-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\WebView2-NOTICE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\Zipline-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#AppSource}\licenses\option-ext\Cargo.toml"; DestDir: "{app}\licenses\option-ext"; Flags: ignoreversion
Source: "{#AppSource}\licenses\option-ext\src\impl.rs"; DestDir: "{app}\licenses\option-ext\src"; Flags: ignoreversion
Source: "{#AppSource}\licenses\option-ext\src\lib.rs"; DestDir: "{app}\licenses\option-ext\src"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\ZP control"; Filename: "{app}\ZP control.exe"; Check: not WizardNoIcons
Name: "{userdesktop}\ZP control"; Filename: "{app}\ZP control.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ZP control.exe"; Description: "Open ZP control"; Flags: nowait postinstall skipifsilent
Filename: "{app}\ZP control.exe"; Flags: nowait; Check: RestartAfterUpdate

[Code]
const
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#ProductId}_is1';
  ExplorerKey = 'Software\Classes\*\shell\ZiplineDesktop';

function IsAutoUpdate: Boolean;
begin
  Result := ExpandConstant('{param:ZPCUPDATE|0}') = '1';
end;

function RestartAfterUpdate: Boolean;
begin
  Result := IsAutoUpdate and WizardSilent and (ExpandConstant('{param:ZPCRESTART|0}') = '1');
end;

function InitializeSetup: Boolean;
var
  Attempts: Integer;
  Existing: String;
  InstalledVersion, SetupVersion: Int64;
begin
  Result := False;
  if RegQueryStringValue(HKCU64, UninstallKey, 'DisplayVersion', Existing) then
  begin
    if not StrToVersion(Existing, InstalledVersion) or
       not StrToVersion('{#AppVersion}', SetupVersion) then Exit;
    if ComparePackedVersion(InstalledVersion, SetupVersion) > 0 then
    begin
      if not WizardSilent then
        MsgBox('A newer version of ZP control is already installed.', mbInformation, MB_OK);
      Exit;
    end;
    if IsAutoUpdate and (ComparePackedVersion(InstalledVersion, SetupVersion) = 0) then Exit;
  end else if IsAutoUpdate then Exit;

  if IsAutoUpdate then
  begin
    for Attempts := 1 to 100 do
    begin
      if not CheckForMutexes('Local\ZPControl.Running.x64') then Break;
      Sleep(100);
    end;
    if CheckForMutexes('Local\ZPControl.Running.x64') then Exit;
  end;
  Result := True;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Existing: String;
begin
  Result := '';
  if IsAutoUpdate then
  begin
    if not RegQueryStringValue(HKCU64, UninstallKey, 'InstallLocation', Existing) or
       (CompareText(AddBackslash(Existing), AddBackslash(ExpandConstant('{app}'))) <> 0) or
       not FileExists(ExpandConstant('{app}\ZP control.exe')) then
      Result := 'ZP control installation has changed. Run Setup manually.';
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    if RegQueryStringValue(HKCU, ExplorerKey + '\command', '', Command) and
       (CompareText(Command, ExpandConstant('"{app}\ZP control.exe" --zipline-file "%1"')) = 0) then
      RegDeleteKeyIncludingSubkeys(HKCU, ExplorerKey);
  end;
end;
