; Inno Setup 6 installer script for Torii (Windows x86_64).
; Supports interactive per-user/per-machine setup as well as silent upgrades
; (/SILENT, /VERYSILENT, /CLOSEAPPLICATIONS, /RESTARTAPPLICATIONS, /CURRENTUSER, /ALLUSERS)
; for winget and future in-app updates.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef NumericVersion
  #define NumericVersion "0.1.0.0"
#endif
#ifndef RepoRoot
  #define RepoRoot "..\.."
#endif
#ifndef StageDir
  #define StageDir "..\..\dist\torii-0.1.0-x86_64-pc-windows-msvc"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "torii-0.1.0-x86_64-setup"
#endif

[Setup]
; Permanent AppId GUID so all future releases upgrade in place without duplicate Apps entries.
AppId={{7E8C3B2A-4D1F-4B9E-9A5C-2F6D8E1C0A47}
AppName=Torii
AppVersion={#AppVersion}
AppVerName=Torii {#AppVersion}
VersionInfoVersion={#NumericVersion}
AppPublisher=Torii Contributors
AppPublisherURL=https://github.com/nguyen-nbtk05/Torii
AppSupportURL=https://github.com/nguyen-nbtk05/Torii/issues
AppUpdatesURL=https://github.com/nguyen-nbtk05/Torii/releases
DefaultDirName={autopf}\Torii
DefaultGroupName=Torii
DisableProgramGroupPage=yes
LicenseFile={#RepoRoot}\LICENSE
SetupIconFile={#RepoRoot}\assets\icons\app-icon.ico
UninstallDisplayIcon={app}\torii.exe
UninstallDisplayName=Torii
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
CloseApplications=yes
CloseApplicationsFilter=torii.exe
RestartApplications=yes
ChangesEnvironment=yes
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UsePreviousAppDir=yes
UsePreviousTasks=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "Add Torii to PATH (launch torii from a terminal)"; GroupDescription: "System integration:"; Flags: checkedonce

[Files]
Source: "{#StageDir}\torii.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\SECURITY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\licenses\fonts\*"; DestDir: "{app}\licenses\fonts"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Torii"; Filename: "{app}\torii.exe"
Name: "{autodesktop}\Torii"; Filename: "{app}\torii.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\torii.exe"; Description: "{cm:LaunchProgram,Torii}"; Flags: nowait postinstall skipifsilent

[Code]
const
  UserEnvKey = 'Environment';
  SystemEnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  OwnershipSubKey = 'Software\Torii';
  OwnedPathValueName = 'OwnedPathEntry';

function EnvRootKey: Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function EnvSubKey: string;
begin
  if IsAdminInstallMode then
    Result := SystemEnvKey
  else
    Result := UserEnvKey;
end;

function NormalizePathSegment(const Value: string): string;
begin
  Result := UpperCase(Trim(Value));
  while (Length(Result) > 0) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

function PathContainsEntry(const Paths, Target: string): Boolean;
var
  NormalizedTarget, Remaining, Segment: string;
  SepPos: Integer;
begin
  Result := False;
  NormalizedTarget := NormalizePathSegment(Target);
  Remaining := Paths;
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos = 0 then
    begin
      Segment := Remaining;
      Remaining := '';
    end
    else
    begin
      Segment := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end;
    if NormalizePathSegment(Segment) = NormalizedTarget then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure RemoveInstallDirFromPath(const InstallDir: string);
var
  CurrentPath, UpdatedPath, Remaining, Segment, NormalizedTarget: string;
  SepPos: Integer;
begin
  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', CurrentPath) then
    Exit;

  if not PathContainsEntry(CurrentPath, InstallDir) then
    Exit;

  NormalizedTarget := NormalizePathSegment(InstallDir);
  Remaining := CurrentPath;
  UpdatedPath := '';
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos = 0 then
    begin
      Segment := Remaining;
      Remaining := '';
    end
    else
    begin
      Segment := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end;

    if (Length(Trim(Segment)) > 0) and (NormalizePathSegment(Segment) <> NormalizedTarget) then
    begin
      if Length(UpdatedPath) > 0 then
        UpdatedPath := UpdatedPath + ';';
      UpdatedPath := UpdatedPath + Segment;
    end;
  end;

  if not RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', UpdatedPath) then
    Log('Failed to remove Torii install directory from PATH.');
end;

procedure RemoveOwnedPathEntry;
var
  OwnedDir: string;
begin
  if RegQueryStringValue(EnvRootKey, OwnershipSubKey, OwnedPathValueName, OwnedDir) then
  begin
    if Length(Trim(OwnedDir)) > 0 then
      RemoveInstallDirFromPath(OwnedDir);
    RegDeleteValue(EnvRootKey, OwnershipSubKey, OwnedPathValueName);
    RegDeleteKeyIfEmpty(EnvRootKey, OwnershipSubKey);
  end;
end;

procedure AddInstallDirToPath(const InstallDir: string);
var
  CurrentPath, UpdatedPath, PreviouslyOwned: string;
begin
  if RegQueryStringValue(EnvRootKey, OwnershipSubKey, OwnedPathValueName, PreviouslyOwned) then
  begin
    if (Length(Trim(PreviouslyOwned)) > 0) and
       (NormalizePathSegment(PreviouslyOwned) <> NormalizePathSegment(InstallDir)) then
    begin
      RemoveInstallDirFromPath(PreviouslyOwned);
      RegDeleteValue(EnvRootKey, OwnershipSubKey, OwnedPathValueName);
    end;
  end;

  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', CurrentPath) then
    CurrentPath := '';

  // Do not claim ownership of a pre-existing user PATH entry (for example C:\Tools).
  if PathContainsEntry(CurrentPath, InstallDir) then
    Exit;

  if (Length(CurrentPath) > 0) and (CurrentPath[Length(CurrentPath)] <> ';') then
    UpdatedPath := CurrentPath + ';' + InstallDir
  else
    UpdatedPath := CurrentPath + InstallDir;

  if RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', UpdatedPath) then
    RegWriteStringValue(EnvRootKey, OwnershipSubKey, OwnedPathValueName, InstallDir)
  else
    Log('Failed to add Torii install directory to PATH.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('addtopath') then
      AddInstallDirToPath(ExpandConstant('{app}'))
    else
      RemoveOwnedPathEntry;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveOwnedPathEntry;
end;
