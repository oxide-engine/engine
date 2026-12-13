; The OxideEngine setup (Inno Setup 6). Built by tools/release/stage.ps1, which
; passes the defines below; see docs/release-plan.md.
;
; Installs per user, without administrator rights, in
; %LOCALAPPDATA%\Programs\OxideEngine:
;   bin\      the editor and the command-line tools
;   Engine\   the engine sources games build against, and the project templates
; and asks where game builds keep their intermediate files (written to
; Engine\.cargo\config.toml, read by the editor through `cargo metadata`).
;
; Command line, besides Inno's own (/SILENT, /VERYSILENT, /DIR=, /TASKS=, /LOG=):
;   /BUILDDIR=<folder>   the build folder
;   /INSTALLTOOLS        in silent mode, also install the missing build tools

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef BuildNumber
  #define BuildNumber "0000000000"
#endif
#ifndef StageDir
  #error StageDir is required: the staged release folder (bin\, Engine\)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef SetupName
  #define SetupName "OxideEngine-setup"
#endif
#ifndef IconFile
  #define IconFile "..\..\crates\oxide_editor\assets\brand\oxide.ico"
#endif
#ifndef RustToolchain
  #define RustToolchain "1.100.1"
#endif

[Setup]
; Never change the AppId: it is how a new build finds and replaces the installed one.
AppId={{219C109A-FE94-49E1-A3C0-0FCDF6B11606}
AppName=OxideEngine
AppVersion={#AppVersion} (build {#BuildNumber})
AppVerName=OxideEngine {#AppVersion} (build {#BuildNumber})
AppPublisher=Altercode
AppPublisherURL=https://oxideengine.org
AppSupportURL=https://oxideengine.org
VersionInfoVersion={#AppVersion}
VersionInfoProductVersion={#AppVersion}
VersionInfoDescription=OxideEngine setup
DefaultDirName={autopf}\OxideEngine
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#SetupName}
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\bin\oxide_editor.exe
UninstallDisplayName=OxideEngine
Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern
ChangesAssociations=yes
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "association"; Description: "Open .oxideprj project files with OxideEngine"
Name: "path"; Description: "Add the oxide command to PATH"
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "buildcache"; Description: "Prepare the build cache now: compiles the engine's libraries once, so the first project opens sooner (about 10 minutes and 25 GB)"; Flags: unchecked

[InstallDelete]
; An update replaces the engine sources: files removed from the engine must go.
Type: filesandordirs; Name: "{app}\Engine"
Type: filesandordirs; Name: "{app}\bin"

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "prepare-build-cache.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion

[INI]
Filename: "{app}\Documentation.url"; Section: "InternetShortcut"; Key: "URL"; String: "https://oxideengine.org"; Flags: uninsdeletesection

[UninstallDelete]
; Written by the code below (the build folder setting), not by [Files]: the uninstaller would leave them.
Type: filesandordirs; Name: "{app}\Engine\.cargo"
Type: files; Name: "{app}\Documentation.url"

[Icons]
Name: "{autoprograms}\OxideEngine"; Filename: "{app}\bin\oxide_editor.exe"
Name: "{autoprograms}\OxideEngine Documentation"; Filename: "{app}\Documentation.url"
Name: "{autodesktop}\OxideEngine"; Filename: "{app}\bin\oxide_editor.exe"; Tasks: desktopicon

[Registry]
; Where the installation is, for the editor and for the next setup.
Root: HKCU; Subkey: "Software\OxideEngine"; Flags: uninsdeletekeyifempty
Root: HKCU; Subkey: "Software\OxideEngine\Install"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\OxideEngine\Install"; ValueType: string; ValueName: "Dir"; ValueData: "{app}"
Root: HKCU; Subkey: "Software\OxideEngine\Install"; ValueType: string; ValueName: "Version"; ValueData: "{#AppVersion}"
Root: HKCU; Subkey: "Software\OxideEngine\Install"; ValueType: string; ValueName: "Build"; ValueData: "{#BuildNumber}"
Root: HKCU; Subkey: "Software\OxideEngine\Install"; ValueType: string; ValueName: "BuildDir"; ValueData: "{code:GetBuildDir}"
; The .oxideprj association: the same keys and values the editor writes
; (crates/oxide_editor/src/file_association.rs), so the installed editor finds
; them up to date and leaves them alone. Removed at uninstall only while they
; still point at this installation (see CurUninstallStepChanged).
Root: HKCU; Subkey: "Software\Classes\.oxideprj"; ValueType: string; ValueName: ""; ValueData: "OxideEngine.Project"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\.oxideprj\OpenWithProgids"; ValueType: string; ValueName: "OxideEngine.Project"; ValueData: ""; Tasks: association
Root: HKCU; Subkey: "Software\Classes\OxideEngine.Project"; ValueType: string; ValueName: ""; ValueData: "OxideEngine Project"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\OxideEngine.Project\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\bin\oxide_editor.exe,-2"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\OxideEngine.Project\shell\open"; ValueType: string; ValueName: ""; ValueData: "Open with OxideEngine"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\OxideEngine.Project\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oxide_editor.exe"" --project ""%1"""; Tasks: association
Root: HKCU; Subkey: "Software\Classes\Applications\oxide_editor.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "OxideEngine Editor"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\Applications\oxide_editor.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\bin\oxide_editor.exe,0"; Tasks: association
Root: HKCU; Subkey: "Software\Classes\Applications\oxide_editor.exe\SupportedTypes"; ValueType: string; ValueName: ".oxideprj"; ValueData: ""; Tasks: association
Root: HKCU; Subkey: "Software\Classes\Applications\oxide_editor.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\oxide_editor.exe"" --project ""%1"""; Tasks: association

[Run]
Filename: "{app}\bin\oxide_editor.exe"; Description: "Launch OxideEngine"; Flags: postinstall nowait skipifsilent
; An update started by the editor (crates/oxide_editor/src/updates.rs) opens it again, on the same project.
Filename: "{app}\bin\oxide_editor.exe"; Parameters: "{code:RelaunchParameters}"; Flags: nowait skipifnotsilent; Check: Relaunch

[Code]
const
  DRIVE_FIXED = 3;
  GiB = 1073741824;
  MinFreeGiB = 50;
  BuildDirMarker = '.oxideengine-build-dir';
  VsBuildToolsUrl = 'https://aka.ms/vs/17/release/vs_BuildTools.exe';
  RustupInitUrl = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-msvc/rustup-init.exe';

var
  BuildDirPage: TInputDirWizardPage;
  ToolsPage: TWizardPage;
  MsvcCheck, RustCheck: TNewCheckBox;
  MsvcStatus, RustStatus: TNewStaticText;
  HasMsvc, HasRustup, HasToolchain: Boolean;

function GetDriveType(lpRootPathName: String): Cardinal;
  external 'GetDriveTypeW@kernel32.dll stdcall';
function OpenProcess(dwDesiredAccess: Cardinal; bInheritHandle: BOOL; dwProcessId: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(hHandle: THandle; dwMilliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(hObject: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';
function SetEnvironmentVariable(lpName, lpValue: String): Boolean;
  external 'SetEnvironmentVariableW@kernel32.dll stdcall';

{ ---- Build folder ---------------------------------------------------------- }

function FreeGiB(const Dir: String): Integer;
var
  Free, Total: Int64;
begin
  Result := -1;
  if GetSpaceOnDisk64(ExtractFileDrive(Dir) + '\', Free, Total) then
    Result := Free div GiB;
end;

{ The fixed drives with their free space, and the one with the most. }
function DrivesSummary(var Best: String): String;
var
  Letter: Integer;
  Root: String;
  Free, Total, BestFree: Int64;
begin
  Result := '';
  Best := 'C:';
  BestFree := -1;
  for Letter := Ord('C') to Ord('Z') do
  begin
    Root := Chr(Letter) + ':\';
    if (GetDriveType(Root) = DRIVE_FIXED) and GetSpaceOnDisk64(Root, Free, Total) then
    begin
      Result := Result + Format('%s  %d GB free of %d GB', [Chr(Letter) + ':', Free div GiB, Total div GiB]) + #13#10;
      if Free > BestFree then
      begin
        BestFree := Free;
        Best := Chr(Letter) + ':';
      end;
    end;
  end;
end;

function GetBuildDir(Param: String): String;
begin
  Result := BuildDirPage.Values[0];
end;

{ ---- Build tools ----------------------------------------------------------- }

function FindMsvc: Boolean;
var
  VsWhere: String;
  ResultCode: Integer;
  Output: TExecOutput;
  FindRec: TFindRec;
  SdkLib: String;
  HasSdk: Boolean;
begin
  Result := False;
  VsWhere := ExpandConstant('{commonpf32}\Microsoft Visual Studio\Installer\vswhere.exe');
  if not FileExists(VsWhere) then
    Exit;
  if not ExecAndCaptureOutput(VsWhere, '-latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath',
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode, Output) then
    Exit;
  if (GetArrayLength(Output.StdOut) = 0) or (Trim(Output.StdOut[0]) = '') then
    Exit;
  { The Windows SDK: kernel32.lib for x64 in any installed version. }
  HasSdk := False;
  SdkLib := ExpandConstant('{commonpf32}\Windows Kits\10\Lib\');
  if FindFirst(SdkLib + '*', FindRec) then
  try
    repeat
      if FileExists(SdkLib + FindRec.Name + '\um\x64\kernel32.lib') then
        HasSdk := True;
    until HasSdk or not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  Result := HasSdk;
end;

function CargoBin: String;
begin
  Result := GetEnv('CARGO_HOME');
  if Result = '' then
    Result := ExpandConstant('{%USERPROFILE}\.cargo');
  Result := Result + '\bin';
end;

function RustupHome: String;
begin
  Result := GetEnv('RUSTUP_HOME');
  if Result = '' then
    Result := ExpandConstant('{%USERPROFILE}\.rustup');
end;

function RustupExe: String;
begin
  Result := FileSearch('rustup.exe', GetEnv('PATH'));
  if (Result = '') and FileExists(CargoBin + '\rustup.exe') then
    Result := CargoBin + '\rustup.exe';
end;

procedure DetectTools;
begin
  HasMsvc := FindMsvc;
  HasRustup := RustupExe <> '';
  HasToolchain := DirExists(RustupHome + '\toolchains\{#RustToolchain}-x86_64-pc-windows-msvc');
end;

function ToolsReady: Boolean;
begin
  DetectTools;
  Result := HasMsvc and HasRustup;
end;

procedure UpdateToolsPage;
begin
  DetectTools;
  if HasMsvc then
    MsvcStatus.Caption := 'Found.'
  else
    MsvcStatus.Caption := 'Missing. Microsoft''s installer downloads about 7 GB and asks for administrator rights.';
  MsvcCheck.Checked := not HasMsvc;
  MsvcCheck.Enabled := not HasMsvc;

  if HasRustup and HasToolchain then
    RustStatus.Caption := 'Found.'
  else if HasRustup then
    RustStatus.Caption := 'rustup found; Rust {#RustToolchain} will be added to it.'
  else
    RustStatus.Caption := 'Missing. rustup and Rust {#RustToolchain} are installed for your user.';
  RustCheck.Checked := not (HasRustup and HasToolchain);
  RustCheck.Enabled := not (HasRustup and HasToolchain);
end;

{ ---- Wizard ------------------------------------------------------------------ }

function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

function RelaunchParameters(Param: String): String;
begin
  Result := ExpandConstant('{param:PROJECT|}');
  if Result <> '' then
    Result := '--project "' + Result + '"';
end;

{ The editor that started this update is closing: its files are free when it has gone. }
procedure WaitForEditor;
var
  Process: THandle;
begin
  Process := OpenProcess($00100000 { SYNCHRONIZE }, False, StrToIntDef(ExpandConstant('{param:WAITPID|0}'), 0));
  if Process <> 0 then
  begin
    WaitForSingleObject(Process, 60000);
    CloseHandle(Process);
  end;
end;

function InitializeSetup: Boolean;
var
  Installed: String;
begin
  Result := True;
  WaitForEditor;
  if RegQueryStringValue(HKCU, 'Software\OxideEngine\Install', 'Build', Installed)
      and (Length(Installed) = Length('{#BuildNumber}')) and (CompareStr(Installed, '{#BuildNumber}') > 0) then
  begin
    SuppressibleMsgBox('A newer OxideEngine (build ' + Installed + ') is already installed. To go back to build {#BuildNumber}, uninstall it first.',
      mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

procedure InitializeWizard;
var
  Best, Summary, Default: String;
  Top: Integer;
begin
  Summary := DrivesSummary(Best);
  BuildDirPage := CreateInputDirPage(wpSelectDir, 'Build folder',
    'Where should game builds keep their intermediate files?',
    'Building a game compiles the engine and its libraries: the build folder grows to 50 GB and more. ' +
    'Pick a fast disk with plenty of free space. You can change it later in Engine\.cargo\config.toml.' + #13#10#13#10 + Summary,
    False, '');
  BuildDirPage.Add('');
  Default := GetPreviousData('BuildDir', '');
  if Default = '' then
    Default := Best + '\OxideBuild';
  BuildDirPage.Values[0] := ExpandConstant('{param:BUILDDIR|' + Default + '}');

  ToolsPage := CreateCustomPage(BuildDirPage.ID, 'Tools for building games',
    'Games are Rust code: the editor compiles them with these tools.');
  Top := 0;
  MsvcCheck := TNewCheckBox.Create(ToolsPage);
  MsvcCheck.Parent := ToolsPage.Surface;
  MsvcCheck.Top := Top;
  MsvcCheck.Width := ToolsPage.SurfaceWidth;
  MsvcCheck.Caption := 'Install the Microsoft C++ build tools and Windows SDK';
  MsvcStatus := TNewStaticText.Create(ToolsPage);
  MsvcStatus.Parent := ToolsPage.Surface;
  MsvcStatus.Top := MsvcCheck.Top + MsvcCheck.Height + ScaleY(4);
  MsvcStatus.Left := ScaleX(18);
  MsvcStatus.Width := ToolsPage.SurfaceWidth - ScaleX(18);
  MsvcStatus.AutoSize := False;
  MsvcStatus.WordWrap := True;
  MsvcStatus.Height := ScaleY(32);

  Top := MsvcStatus.Top + MsvcStatus.Height + ScaleY(12);
  RustCheck := TNewCheckBox.Create(ToolsPage);
  RustCheck.Parent := ToolsPage.Surface;
  RustCheck.Top := Top;
  RustCheck.Width := ToolsPage.SurfaceWidth;
  RustCheck.Caption := 'Install Rust {#RustToolchain} with rustup';
  RustStatus := TNewStaticText.Create(ToolsPage);
  RustStatus.Parent := ToolsPage.Surface;
  RustStatus.Top := RustCheck.Top + RustCheck.Height + ScaleY(4);
  RustStatus.Left := ScaleX(18);
  RustStatus.Width := ToolsPage.SurfaceWidth - ScaleX(18);
  RustStatus.AutoSize := False;
  RustStatus.WordWrap := True;
  RustStatus.Height := ScaleY(32);

  UpdateToolsPage;
end;

procedure RegisterPreviousData(PreviousDataKey: Integer);
begin
  SetPreviousData(PreviousDataKey, 'BuildDir', BuildDirPage.Values[0]);
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = ToolsPage.ID then
    UpdateToolsPage;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Free: Integer;
begin
  Result := True;
  { An update keeps the choices of the first installation. }
  if WizardSilent then
    Exit;
  if CurPageID = BuildDirPage.ID then
  begin
    Free := FreeGiB(BuildDirPage.Values[0]);
    if (Free >= 0) and (Free < MinFreeGiB) then
      Result := SuppressibleMsgBox(Format('The disk of the build folder has %d GB free; game builds need %d GB or more. Continue anyway?', [Free, MinFreeGiB]),
        mbConfirmation, MB_YESNO, IDYES) = IDYES;
  end
  else if CurPageID = ToolsPage.ID then
  begin
    if MsvcCheck.Checked then
      Result := MsgBox('Setup will download and run Microsoft''s Visual Studio Build Tools installer. ' +
        'By continuing you accept the Visual Studio Build Tools license (https://visualstudio.microsoft.com/license-terms/).',
        mbConfirmation, MB_OKCANCEL) = IDOK;
    if Result and RustCheck.Checked and not HasMsvc and not MsvcCheck.Checked then
      MsgBox('Rust needs the Microsoft C++ build tools: without them games cannot be built.', mbInformation, MB_OK);
  end
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
begin
  Result := MemoDirInfo + NewLine + NewLine +
    'Build folder:' + NewLine + Space + BuildDirPage.Values[0] + NewLine;
  if MemoTasksInfo <> '' then
    Result := Result + NewLine + MemoTasksInfo + NewLine;
  if MsvcCheck.Checked or RustCheck.Checked then
  begin
    Result := Result + NewLine + 'Build tools to install:' + NewLine;
    if MsvcCheck.Checked then
      Result := Result + Space + 'Microsoft C++ build tools and Windows SDK' + NewLine;
    if RustCheck.Checked then
      Result := Result + Space + 'Rust {#RustToolchain}' + NewLine;
  end;
end;

{ ---- Installation ------------------------------------------------------------ }

function TomlPath(const Path: String): String;
begin
  Result := Path;
  StringChangeEx(Result, '\', '/', True);
end;

procedure WriteBuildDir;
var
  Dir: String;
  FindRec: TFindRec;
  Empty: Boolean;
begin
  Dir := RemoveBackslashUnlessRoot(BuildDirPage.Values[0]);
  { The folder is ours (and may be deleted at uninstall) only when setup made it or found it empty. }
  Empty := True;
  if DirExists(Dir) and FindFirst(AddBackslash(Dir) + '*', FindRec) then
  try
    repeat
      if (FindRec.Name <> '.') and (FindRec.Name <> '..') and (FindRec.Name <> BuildDirMarker) then
        Empty := False;
    until not Empty or not FindNext(FindRec);
  finally
    FindClose(FindRec);
  end;
  ForceDirectories(Dir);
  if Empty then
    SaveStringToFile(AddBackslash(Dir) + BuildDirMarker, 'OxideEngine game builds. The uninstaller may delete this folder.', False);
  ForceDirectories(ExpandConstant('{app}\Engine\.cargo'));
  SaveStringToFile(ExpandConstant('{app}\Engine\.cargo\config.toml'),
    '# Written by the OxideEngine setup: where cargo keeps the intermediate files of game builds.' + #13#10 +
    '# The editor reads it from here (OXIDE_GAMES_BUILD_DIR wins over it).' + #13#10 +
    '[build]' + #13#10 +
    'build-dir = "' + TomlPath(Dir) + '"' + #13#10, False);
end;

function PathHas(const Paths, Dir: String): Boolean;
begin
  Result := Pos(';' + Lowercase(Dir) + ';', ';' + Lowercase(Paths) + ';') > 0;
end;

procedure AddToUserPath(const Dir: String);
var
  Paths: String;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Paths) then
    Paths := '';
  if PathHas(Paths, Dir) then
    Exit;
  if (Paths <> '') and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Paths + Dir);
end;

procedure RemoveFromUserPath(const Dir: String);
var
  Paths: String;
  Index: Integer;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Paths) then
    Exit;
  Paths := ';' + Paths + ';';
  Index := Pos(';' + Lowercase(Dir) + ';', Lowercase(Paths));
  if Index = 0 then
    Exit;
  Delete(Paths, Index, Length(Dir) + 1);
  Paths := Copy(Paths, 2, Length(Paths) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Paths);
end;

function Download(const Url, Name: String): Boolean;
begin
  WizardForm.StatusLabel.Caption := 'Downloading ' + Name + '...';
  try
    DownloadTemporaryFile(Url, Name, '', nil);
    Result := True;
  except
    Result := False;
    SuppressibleMsgBox('Downloading ' + Name + ' failed: ' + GetExceptionMessage + #13#10 +
      'You can install the build tools later.', mbError, MB_OK, IDOK);
  end;
end;

{ rustup-init.exe, checked against the SHA-256 published next to it ("<hash> *rustup-init.exe"). }
function DownloadRustupInit: Boolean;
var
  Hash: AnsiString;
begin
  Result := Download(RustupInitUrl, 'rustup-init.exe') and Download(RustupInitUrl + '.sha256', 'rustup-init.exe.sha256');
  if not Result then
    Exit;
  LoadStringFromFile(ExpandConstant('{tmp}\rustup-init.exe.sha256'), Hash);
  Result := CompareText(Copy(Trim(String(Hash)), 1, 64), GetSHA256OfFile(ExpandConstant('{tmp}\rustup-init.exe'))) = 0;
  if not Result then
    SuppressibleMsgBox('The checksum of rustup-init.exe does not match: Rust was not installed.', mbError, MB_OK, IDOK);
end;

procedure InstallTools;
var
  ResultCode: Integer;
  Silent: Boolean;
begin
  Silent := WizardSilent;
  if Silent and (ExpandConstant('{param:INSTALLTOOLS|no}') = 'no') then
  begin
    DetectTools;
    if not HasMsvc then Log('Build tools: the Microsoft C++ build tools are missing (not installed in silent mode).');
    if not (HasRustup and HasToolchain) then Log('Build tools: Rust {#RustToolchain} is missing (not installed in silent mode).');
    Exit;
  end;

  if MsvcCheck.Checked and Download(VsBuildToolsUrl, 'vs_BuildTools.exe') then
  begin
    WizardForm.StatusLabel.Caption := 'Installing the Microsoft C++ build tools (this takes a while)...';
    if not Exec(ExpandConstant('{tmp}\vs_BuildTools.exe'),
        '--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended',
        '', SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode) or ((ResultCode <> 0) and (ResultCode <> 3010)) then
      SuppressibleMsgBox(Format('The Microsoft C++ build tools were not installed (code %d). You can install them later from https://visualstudio.microsoft.com/visual-cpp-build-tools/.', [ResultCode]),
        mbError, MB_OK, IDOK);
  end;

  if RustCheck.Checked then
  begin
    WizardForm.StatusLabel.Caption := 'Installing Rust {#RustToolchain}...';
    if RustupExe = '' then
    begin
      if DownloadRustupInit and
          (not Exec(ExpandConstant('{tmp}\rustup-init.exe'), '-y --profile minimal --default-toolchain {#RustToolchain}',
            '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or (ResultCode <> 0)) then
        SuppressibleMsgBox(Format('Rust was not installed (rustup-init code %d). You can install it later from https://rustup.rs.', [ResultCode]), mbError, MB_OK, IDOK);
    end
    else if not Exec(RustupExe, 'toolchain install {#RustToolchain} --profile minimal', '', SW_HIDE, ewWaitUntilTerminated, ResultCode)
        or (ResultCode <> 0) then
      SuppressibleMsgBox(Format('Rust {#RustToolchain} was not installed (rustup code %d).', [ResultCode]), mbError, MB_OK, IDOK);
  end;

  { The editor started from the last page inherits this process's environment:
    give it cargo even when rustup was installed a moment ago. }
  if DirExists(CargoBin) and not PathHas(GetEnv('PATH'), CargoBin) then
    SetEnvironmentVariable('PATH', GetEnv('PATH') + ';' + CargoBin);
end;

{ ---- Build cache ------------------------------------------------------------- }

var
  CachePage: TOutputProgressWizardPage;
  CacheLog: TStringList;
  CacheSteps: Integer;

const
  { About how many crates a first build compiles: enough for a progress bar. }
  CacheCrates = 470;

procedure CacheOutput(const S: String; const Error, FirstLine: Boolean);
var
  Line: String;
begin
  CacheLog.Add(S);
  Line := Trim(S);
  if Pos('Compiling ', Line) = 1 then
  begin
    CacheSteps := CacheSteps + 1;
    if CacheSteps < CacheCrates then
      CachePage.SetProgress(CacheSteps, CacheCrates);
    CachePage.SetText('Compiling the engine''s libraries (about 10 minutes)...', Copy(Line, 11, 80));
  end;
end;

{ The last lines of the build that say what went wrong. }
function CacheFailure: String;
var
  I, Shown: Integer;
begin
  Result := '';
  Shown := 0;
  for I := CacheLog.Count - 1 downto 0 do
  begin
    if (Trim(CacheLog[I]) <> '') and (Shown < 8) then
    begin
      Result := Trim(CacheLog[I]) + #13#10 + Result;
      Shown := Shown + 1;
    end;
  end;
end;

{ Compiles a new blank project into the build folder, the way the editor
  builds games, with the output in a log file instead of a console window. }
procedure PrepareBuildCache;
var
  ResultCode: Integer;
  LogFile: String;
  Ok: Boolean;
begin
  if not ToolsReady then
  begin
    SuppressibleMsgBox('The build cache was not prepared: Rust or the Microsoft C++ build tools are missing. ' +
      'The first project you open compiles the engine''s libraries itself.', mbInformation, MB_OK, IDOK);
    Exit;
  end;
  LogFile := ExpandConstant('{localappdata}\OxideEngine\prepare-build-cache.log');
  ForceDirectories(ExtractFileDir(LogFile));
  CacheLog := TStringList.Create;
  CachePage := CreateOutputProgressPage('Preparing the build cache', 'Compiling the engine''s libraries once, so the first project opens sooner.');
  CacheSteps := 0;
  try
    CachePage.SetText('Starting...', '');
    CachePage.SetProgress(0, CacheCrates);
    CachePage.Show;
    try
      Ok := ExecAndLogOutput(ExpandConstant('{cmd}'),
        '/C ""' + ExpandConstant('{app}\bin\prepare-build-cache.cmd') + '" "' + GetBuildDir('') + '" --quiet"',
        '', SW_HIDE, ewWaitUntilTerminated, ResultCode, @CacheOutput);
    except
      CacheLog.Add(GetExceptionMessage);
      Ok := False;
    end;
    CacheLog.SaveToFile(LogFile);
    if not Ok or (ResultCode <> 0) then
      SuppressibleMsgBox('Preparing the build cache failed. The first project you open compiles the engine''s libraries itself.' + #13#10#13#10 +
        CacheFailure + #13#10 + 'The whole output is in ' + LogFile, mbError, MB_OK, IDOK);
  finally
    CachePage.Hide;
    CacheLog.Free;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    WriteBuildDir;
    if WizardIsTaskSelected('path') then
      AddToUserPath(ExpandConstant('{app}\bin'));
    InstallTools;
    if WizardIsTaskSelected('buildcache') and not WizardSilent then
      PrepareBuildCache;
  end;
end;

{ ---- Uninstallation ---------------------------------------------------------- }

function PointsHere(const Key: String): Boolean;
var
  Command: String;
begin
  Result := RegQueryStringValue(HKCU, Key, '', Command)
    and (Pos(Lowercase(ExpandConstant('{app}\bin\oxide_editor.exe')), Lowercase(Command)) > 0);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  BuildDir: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;

  { The association goes only while it is still ours: a development editor may have taken it since. }
  if PointsHere('Software\Classes\OxideEngine.Project\shell\open\command') then
  begin
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\OxideEngine.Project');
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\.oxideprj');
  end;
  if PointsHere('Software\Classes\Applications\oxide_editor.exe\shell\open\command') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Applications\oxide_editor.exe');

  RemoveFromUserPath(ExpandConstant('{app}\bin'));
  DeleteFile(ExpandConstant('{app}\Engine\.cargo\config.toml'));

  if UninstallSilent then
    Exit;
  if RegQueryStringValue(HKCU, 'Software\OxideEngine\Install', 'BuildDir', BuildDir)
      and FileExists(AddBackslash(BuildDir) + BuildDirMarker)
      and (MsgBox('Also delete the build folder ' + BuildDir + '? It holds only intermediate files of game builds, often tens of GB; your projects are not in it.',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
    DelTree(BuildDir, True, True, True);
  if DirExists(ExpandConstant('{userappdata}\OxideEngine'))
      and (MsgBox('Also delete the editor settings (layout, preferences, recent projects)?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
    DelTree(ExpandConstant('{userappdata}\OxideEngine'), True, True, True);
end;
