#ifndef AppVersion
  #error "Pass /DAppVersion=<workspace version> or run scripts/build-installer.ps1."
#endif
#ifndef StageDir
  #error "Pass /DStageDir=<verified staging directory> or run scripts/build-installer.ps1."
#endif
#define FileVersion AppVersion
#define SuffixStart Pos("-", FileVersion)
#if SuffixStart == 0
  #define SuffixStart Pos("+", FileVersion)
#endif
#if SuffixStart > 0
  #define FileVersion Copy(FileVersion, 1, SuffixStart - 1)
#endif

[Setup]
AppId={{EAF39CBD-C49B-484C-BA4F-386D3A21F88F}
AppName=RigPanel
AppVersion={#AppVersion}
VersionInfoVersion={#FileVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoDescription=RigPanel
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\RigPanel
DisableProgramGroupPage=yes
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
WizardStyle=modern dynamic windows11
SetupIconFile=..\crates\desktop\assets\rigpanel.ico
UninstallDisplayIcon={app}\rigpanel-desktop.exe
LanguageDetectionMethod=none
ShowLanguageDialog=yes
OutputDir=..\target\installer
OutputBaseFilename=RigPanel-{#AppVersion}-windows-x64-setup
Compression=lzma2/ultra64
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopShortcut}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "addpath"; Description: "{cm:AddUserPath}"; Flags: unchecked

[CustomMessages]
chinesesimplified.DesktopShortcut=创建桌面快捷方式
english.DesktopShortcut=Create a desktop shortcut
chinesesimplified.AddUserPath=将 rigpanel-cli 添加到当前用户的 PATH
english.AddUserPath=Add rigpanel-cli to the current user's PATH
chinesesimplified.PathUpdateFailed=无法安全更新当前用户的 PATH，未应用此更改。
english.PathUpdateFailed=The current user's PATH could not be updated safely. The change was not applied.
chinesesimplified.RunRemovalFailed=无法移除本安装的开机自启动项。
english.RunRemovalFailed=The startup entry for this installation could not be removed.
chinesesimplified.RemoveLocalData=是否同时删除 RigPanel 的本地应用设置、设备授权和均衡器预设？
english.RemoveLocalData=Also delete RigPanel's local app settings, device permissions, and equalizer presets?
chinesesimplified.LocalDataRemovalFailed=部分应用设置、设备授权或均衡器预设未能删除。
english.LocalDataRemovalFailed=Some local app settings, device permissions, or equalizer presets could not be deleted.
chinesesimplified.SnapshotPathUnsafe=安装位置的插件快照不是可安全替换的应用资源。
english.SnapshotPathUnsafe=The plugin snapshot at the install location is not safe to replace.

[Files]
Source: "{#StageDir}\rigpanel-desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rigpanel-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\rigpanel-worker.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
#ifdef PluginSnapshotPath
Source: "{#PluginSnapshotPath}\*"; DestDir: "{app}\plugin-snapshot"; Attribs: readonly; Flags: ignoreversion overwritereadonly recursesubdirs uninsremovereadonly
#endif

[InstallDelete]
Type: filesandordirs; Name: "{app}\plugin-snapshot"; Check: ReplaceOwnedPluginSnapshot

[Icons]
Name: "{userprograms}\RigPanel"; Filename: "{app}\rigpanel-desktop.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\RigPanel"; Filename: "{app}\rigpanel-desktop.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Code]
const
  UserEnvironment = 'Environment';
  PathName = 'Path';
  InstallerState = 'Software\RigPanelInstaller';
  OwnedPathName = 'OwnedPath';
  UserRunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunName = 'RigPanel';
  RawHkcu = $FFFFFFFF80000001;
  MissingValue = 0;
  StringValue = 1;
  ExpandStringValue = 2;
  ErrorFileNotFound = 2;
  ErrorUnsupportedType = 1630;
  // RRF_NOEXPAND | RRF_RT_REG_EXPAND_SZ | RRF_RT_REG_SZ.
  RawStringFlags = $10000006;
  DirectoryAttribute = $10;
  ReparsePointAttribute = $400;
  MissingFileAttributes = $FFFFFFFF;
  SnapshotOwner = 'RigPanel plugin snapshot v1';

var
  HasOwnedSnapshot: Boolean;

function RegGetValueW(Key: NativeUInt; SubKey, ValueName: String; Flags: Cardinal;
  var ValueType: Cardinal; Data: NativeUInt; var DataSize: Cardinal): Integer;
  external 'RegGetValueW@advapi32.dll stdcall';
function ExpandEnvironmentStringsW(Source, Destination: String; Size: Cardinal): Cardinal;
  external 'ExpandEnvironmentStringsW@kernel32.dll stdcall';
function GetFileAttributesW(Name: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';
function CompareStringOrdinal(Left: String; LeftLength: Integer; Right: String;
  RightLength, IgnoreCase: Integer): Integer;
  external 'CompareStringOrdinal@kernel32.dll stdcall';

function ReadRunCommand(var Command: String): Boolean;
var
  Size, Kind: Cardinal;
  Status: Integer;
begin
  Command := '';
  Size := 0;
  Status := RegGetValueW(RawHkcu, UserRunKey, RunName, RawStringFlags, Kind, 0, Size);
  if (Status = ErrorFileNotFound) or (Status = ErrorUnsupportedType) or
     ((Status = 0) and (Kind <> StringValue)) then
    Result := True
  else
    Result := (Status = 0) and RegQueryStringValue(HKCU, UserRunKey, RunName, Command);
end;

function RemoveOwnedRunCommand(const Executable: String): Boolean;
var
  Command, QuotedPath, Tail, Current: String;
begin
  Result := ReadRunCommand(Command);
  if not Result or (Command = '') then
    Exit;
  QuotedPath := '"' + Executable + '"';
  if Length(Command) < Length(QuotedPath) then
    Exit;
  if CompareStringOrdinal(Command, Length(QuotedPath), QuotedPath, Length(QuotedPath), 1) <> 2 then
    Exit;
  Tail := Copy(Command, Length(QuotedPath) + 1, Length(Command));
  if (Tail <> '') and (not SameStr(Tail, ' --minimized')) then
    Exit;
  // Check that the same value is still present immediately before deleting it.
  Result := ReadRunCommand(Current);
  if Result and SameStr(Current, Command) then
    Result := RegDeleteValue(HKCU, UserRunKey, RunName);
end;

function ReadUserPath(var Value: String; var Kind: Cardinal): Boolean;
var
  Size: Cardinal;
  Status: Integer;
begin
  Value := '';
  Size := 0;
  Status := RegGetValueW(RawHkcu, UserEnvironment, PathName, RawStringFlags, Kind, 0, Size);
  if Status = 2 then begin { ERROR_FILE_NOT_FOUND }
    Kind := MissingValue;
    Result := True;
  end else
    Result := (Status = 0) and RegQueryStringValue(HKCU, UserEnvironment, PathName, Value);
end;

function WriteUserPath(const Before, After: String; Kind: Cardinal; DeleteValue: Boolean): Boolean;
var
  Current: String;
  CurrentKind: Cardinal;
begin
  Result := False;
  // Do not write a stale copy if another editor changed PATH in the meantime.
  if not ReadUserPath(Current, CurrentKind) then
    Exit;
  if (CurrentKind <> Kind) or (not SameStr(Current, Before)) then
    Exit;
  if DeleteValue then
    Result := RegDeleteValue(HKCU, UserEnvironment, PathName)
  else if Kind = StringValue then
    Result := RegWriteStringValue(HKCU, UserEnvironment, PathName, After)
  else
    Result := RegWriteExpandStringValue(HKCU, UserEnvironment, PathName, After);
end;

function NormalizedEntry(const Value: String; ExpandVariables: Boolean): String;
var
  Expanded: String;
  Size: Cardinal;
begin
  Result := RemoveQuotes(Trim(Value));
  if ExpandVariables and (Pos('%', Result) > 0) then begin
    Size := ExpandEnvironmentStringsW(Result, '', 0);
    if (Size > 0) and (Size <= 32767) then begin
      SetLength(Expanded, Size);
      if ExpandEnvironmentStringsW(Result, Expanded, Size) = Size then
        Result := Copy(Expanded, 1, Size - 1);
    end;
  end;
  Result := PathNormalizeSlashes(Result);
  while (Length(Result) > 3) and (Copy(Result, Length(Result), 1) = '\') do
    SetLength(Result, Length(Result) - 1);
end;

function ClearPathOwnership: Boolean;
begin
  Result := RegDeleteValue(HKCU, InstallerState, OwnedPathName);
  if Result then
    RegDeleteKeyIfEmpty(HKCU, InstallerState);
end;

function AddUserPath: Boolean;
var
  Entry, Before, After, Ownership, PreviousOwnership: String;
  Existing: TArrayOfString;
  Kind: Cardinal;
  I: Integer;
  HadOwnership: Boolean;
begin
  Result := False;
  if not ReadUserPath(Before, Kind) then
    Exit;
  Entry := NormalizedEntry(ExpandConstant('{app}'), False);
  if (Pos(';', Entry) > 0) or ((Kind <> StringValue) and (Pos('%', Entry) > 0)) then
    Exit;
  Existing := StringSplitEx(Before, [';'], '"', stAll);
  for I := 0 to GetArrayLength(Existing) - 1 do
    if SameText(NormalizedEntry(Existing[I], Kind = ExpandStringValue), Entry) then begin
      // It may be the user's own entry; never claim it just because it matches.
      Result := True;
      Exit;
    end;
  if Before = '' then
    After := Entry
  else
    After := Before + ';' + Entry;
  Existing := StringSplitEx(After, [';'], '"', stAll);
  if (Length(After) >= 32767) or
     (not SameStr(Existing[GetArrayLength(Existing) - 1], Entry)) then
    Exit;
  if Kind = MissingValue then
    Ownership := 'absent|' + Entry
  else
    Ownership := 'present|' + Entry;
  // Keep the ownership marker per user, even if users choose the same install directory.
  HadOwnership := RegQueryStringValue(HKCU, InstallerState, OwnedPathName, PreviousOwnership);
  if not RegWriteStringValue(HKCU, InstallerState, OwnedPathName, Ownership) then
    Exit;
  Result := WriteUserPath(Before, After, Kind, False);
  if not Result then begin
    if HadOwnership then
      RegWriteStringValue(HKCU, InstallerState, OwnedPathName, PreviousOwnership)
    else
      ClearPathOwnership;
  end;
end;

function RemoveOwnedPath: Boolean;
var
  Entry, Before, After, Ownership: String;
  Entries: TArrayOfString;
  Kind: Cardinal;
  I, J: Integer;
begin
  Result := False;
  if not RegValueExists(HKCU, InstallerState, OwnedPathName) then begin
    Result := True;
    Exit;
  end;
  if not RegQueryStringValue(HKCU, InstallerState, OwnedPathName, Ownership) then
    Exit;
  Entry := NormalizedEntry(ExpandConstant('{app}'), False);
  if not (SameStr(Ownership, 'absent|' + Entry) or SameStr(Ownership, 'present|' + Entry)) then
    Exit;
  if not ReadUserPath(Before, Kind) then
    Exit;
  Entries := StringSplitEx(Before, [';'], '"', stAll);
  for I := GetArrayLength(Entries) - 1 downto 0 do begin
    if not SameStr(Entries[I], Entry) then
      Continue;
    // Drop only one exact token; retain all other entries byte-for-byte, including empty ones.
    for J := I to GetArrayLength(Entries) - 2 do
      Entries[J] := Entries[J + 1];
    SetArrayLength(Entries, GetArrayLength(Entries) - 1);
    After := StringJoin(';', Entries);
    if not WriteUserPath(Before, After, Kind,
      (GetArrayLength(Entries) = 0) and (Kind = ExpandStringValue) and
      SameStr(Ownership, 'absent|' + Entry)) then
      Exit;
    Break;
  end;
  Result := ClearPathOwnership;
end;

procedure ReportWarning(const MessageName: String; Silent: Boolean);
begin
  Log(CustomMessage(MessageName));
  if not Silent then
    SuppressibleMsgBox(CustomMessage(MessageName), mbInformation, MB_OK, IDOK);
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Success: Boolean;
begin
  if Step = ssPostInstall then begin
    if WizardIsTaskSelected('addpath') then
      Success := AddUserPath
    else
      Success := RemoveOwnedPath;
    if not Success then
      ReportWarning('PathUpdateFailed', WizardSilent);
  end;
end;

function IsPlainDirectory(const Directory: String): Boolean;
begin
  Result := (GetFileAttributesW(PathConvertNormalToSuper(Directory)) and
    (DirectoryAttribute or ReparsePointAttribute)) = DirectoryAttribute;
end;

function IsLowerHex(const Value: String; Count: Integer): Boolean;
var
  I: Integer;
begin
  Result := False;
  if Length(Value) <> Count then
    Exit;
  for I := 1 to Count do
    if Pos(Value[I], '0123456789abcdef') = 0 then
      Exit;
  Result := True;
end;

function SnapshotHasSafeLayout(const Directory: String; Depth: Integer): Boolean;
var
  Entry: TFindRec;
begin
  Result := False;
  if (Depth > 3) or not IsPlainDirectory(Directory) then
    Exit;
  if FindFirst(AddBackslash(Directory) + '*', Entry) then begin
    try
      repeat
        if (Entry.Name = '.') or (Entry.Name = '..') then
          Continue;
        if (Entry.Attributes and ReparsePointAttribute) <> 0 then
          Exit;
        if (Entry.Attributes and DirectoryAttribute) <> 0 then begin
          if ((Depth = 0) and not SameStr(Entry.Name, 'artifacts')) or
             ((Depth = 1) and not IsLowerHex(LowerCase(Entry.Name), 40) and not SameStr(Entry.Name, 'by-sha256')) or
             ((Depth = 2) and not IsLowerHex(Entry.Name, 64)) or
             not SnapshotHasSafeLayout(AddBackslash(Directory) + Entry.Name, Depth + 1) then
            Exit;
        end else if not ((Depth = 0) and
                     (SameStr(Entry.Name, 'index.json') or SameStr(Entry.Name, 'rigpanel-owned.txt'))) and
                    not ((Depth = 3) and (SameText(ExtractFileExt(Entry.Name), '.rgp') or
                                          (SameText(ExtractFileExt(Entry.Name), '.luau') and
                                           SameText(ExtractFileExt(ChangeFileExt(Entry.Name, '')), '.rgp')))) then
          Exit;
      until not FindNext(Entry);
    finally
      FindClose(Entry);
    end;
  end;
  Result := True;
end;

function IsSafeInstallPath(const Path: String): Boolean;
var
  Directory, Parent: String;
  Attributes: Cardinal;
begin
  Directory := Path;
  Result := False;
  repeat
    Attributes := GetFileAttributesW(PathConvertNormalToSuper(Directory));
    if (Attributes <> MissingFileAttributes) and
       ((Attributes and (DirectoryAttribute or ReparsePointAttribute)) <> DirectoryAttribute) then
      Exit;
    Parent := ExtractFileDir(Directory);
    if (Parent = '') or SameText(Parent, Directory) then
      Break;
    Directory := Parent;
  until False;
  Result := True;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  InstallPath, DataPath, Snapshot, OwnerPath: String;
  Owner: AnsiString;
  OwnerBytes: Int64;
begin
  Result := '';
  HasOwnedSnapshot := False;
  InstallPath := NormalizedEntry(ExpandFileName(ExpandConstant('{app}')), False);
  DataPath := NormalizedEntry(ExpandFileName(ExpandConstant('{localappdata}\RigPanel')), False);
  Snapshot := AddBackslash(InstallPath) + 'plugin-snapshot';
  if not IsSafeInstallPath(InstallPath) or SameText(InstallPath, DataPath) or
     SameText(Copy(InstallPath, 1, Length(DataPath) + 1), AddBackslash(DataPath)) then begin
    Result := CustomMessage('SnapshotPathUnsafe');
    Exit;
  end;
  if GetFileAttributesW(PathConvertNormalToSuper(Snapshot)) <> MissingFileAttributes then begin
    OwnerPath := Snapshot + '\rigpanel-owned.txt';
    HasOwnedSnapshot := SnapshotHasSafeLayout(Snapshot, 0) and
      FileSize64(OwnerPath, OwnerBytes) and (OwnerBytes = Length(SnapshotOwner)) and
      LoadStringFromFile(OwnerPath, Owner) and
      SameStr(String(Owner), SnapshotOwner);
    if not HasOwnedSnapshot then
      Result := CustomMessage('SnapshotPathUnsafe');
  end;
end;

function ReplaceOwnedPluginSnapshot: Boolean;
begin
  Result := HasOwnedSnapshot;
  if Result and not SnapshotHasSafeLayout(ExpandConstant('{app}\plugin-snapshot'), 0) then
    RaiseException(CustomMessage('SnapshotPathUnsafe'));
end;

function RemoveLocalFiles(const Directory: String; const Patterns: TArrayOfString): Boolean;
var
  I: Integer;
  Entry: TFindRec;
begin
  Result := True;
  if not DirExists(Directory) then
    Exit;
  Result := IsPlainDirectory(Directory);
  if not Result then
    Exit;
  for I := 0 to GetArrayLength(Patterns) - 1 do
    if FindFirst(Directory + '\' + Patterns[I], Entry) then begin
      try
        repeat
          if (Entry.Attributes and DirectoryAttribute) = 0 then begin
            if (Entry.Attributes and ReparsePointAttribute) <> 0 then
              Result := False
            else if not DeleteFile(Directory + '\' + Entry.Name) then
              Result := False;
          end;
        until not FindNext(Entry);
      finally
        FindClose(Entry);
      end;
    end;
  // Unknown files or subdirectories may intentionally keep this directory nonempty.
  RemoveDir(Directory);
end;

function RemoveLocalPresets(const Directory: String): Boolean;
var
  Entry: TFindRec;
begin
  Result := True;
  if not DirExists(Directory) then
    Exit;
  Result := IsPlainDirectory(Directory);
  if not Result then
    Exit;
  if FindFirst(Directory + '\*', Entry) then begin
    try
      repeat
        if (Entry.Name <> '.') and (Entry.Name <> '..') and
           ((Entry.Attributes and DirectoryAttribute) <> 0) then
          if not RemoveLocalFiles(Directory + '\' + Entry.Name, ['custom.json', 'official.json', 'write.lock']) then
            Result := False;
      until not FindNext(Entry);
    finally
      FindClose(Entry);
    end;
  end;
  RemoveDir(Directory);
end;

function RemoveLocalData(const Root: String): Boolean;
begin
  Result := False;
  if not IsPlainDirectory(Root) then
    Exit;
  Result := RemoveLocalFiles(Root + '\grants', ['*.enabled',
    '*.external.inspect.grant', '*.external.read.grant',
    '*.external.adjust.grant', '*.external.onboard.grant', '*.external.control.grant']);
  if not RemoveLocalFiles(Root + '\locks', ['*.lock']) then
    Result := False;
  if not RemoveLocalPresets(Root + '\presets') then
    Result := False;
  if not RemoveLocalFiles(Root, ['app-settings.json']) then
    Result := False;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  DataRoot: String;
begin
  if Step = usUninstall then begin
    if not RemoveOwnedRunCommand(ExpandConstant('{app}\rigpanel-desktop.exe')) then
      ReportWarning('RunRemovalFailed', UninstallSilent);
    if not RemoveOwnedPath then
      ReportWarning('PathUpdateFailed', UninstallSilent);
  end else if (Step = usPostUninstall) and (not UninstallSilent) then begin
    DataRoot := ExpandConstant('{localappdata}\RigPanel');
    if DirExists(DataRoot) and
       (MsgBox(CustomMessage('RemoveLocalData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
      if not RemoveLocalData(DataRoot) then
        ReportWarning('LocalDataRemovalFailed', False);
  end;
end;
