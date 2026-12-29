; Compile only through scripts/windows-installer.py, using Inno Setup 7.1.1.
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef NumericVersion
  #error NumericVersion is required
#endif
#ifndef BinariesDir
  #error BinariesDir is required
#endif
#ifndef RepoRoot
  #error RepoRoot is required
#endif
#define PrintId "{1D680DAF-839B-4942-A8AC-7A7A13FEA594}"

[Setup]
AppId={{#PrintId}
AppName=Dutchman Print
AppVersion={#AppVersion}
AppPublisher=Dutchman CAD
AppPublisherURL=https://github.com/dutchman-cad/print
AppSupportURL=https://github.com/dutchman-cad/print
AppUpdatesURL=https://github.com/dutchman-cad/print
VersionInfoVersion={#NumericVersion}
VersionInfoProductVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoCompany=Dutchman CAD
VersionInfoDescription=Dutchman Print installer
VersionInfoCopyright=Copyright Dutchman CAD contributors
DefaultDirName={localappdata}\Programs\Dutchman Print
DefaultGroupName=Dutchman Print
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
UsePreviousAppDir=yes
UsePreviousTasks=yes
WizardStyle=modern dynamic
DisableWelcomePage=no
WizardImageFile=wizard-100.bmp,wizard-125.bmp,wizard-150.bmp,wizard-175.bmp,wizard-200.bmp,wizard-250.bmp,wizard-300.bmp
WizardSmallImageFile=small-100.bmp,small-125.bmp,small-150.bmp,small-175.bmp,small-200.bmp,small-250.bmp,small-300.bmp
; Without these, dark mode shows Inno Setup's own box and disc.
WizardImageFileDynamicDark=wizard-100.bmp,wizard-125.bmp,wizard-150.bmp,wizard-175.bmp,wizard-200.bmp,wizard-250.bmp,wizard-300.bmp
WizardSmallImageFileDynamicDark=small-100.bmp,small-125.bmp,small-150.bmp,small-175.bmp,small-200.bmp,small-250.bmp,small-300.bmp
WizardImageStretch=yes
SetupIconFile={#RepoRoot}\assets\icon\DutchmanPrint.ico
UninstallDisplayIcon={app}\DutchmanPrint.ico
UninstallDisplayName=Dutchman Print
LicenseFile={#RepoRoot}\LICENSE
Compression=lzma2
SolidCompression=yes
ChangesEnvironment=yes
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
WelcomeLabel2=Dutchman Print prepares print jobs and helps you manage your printers from a local farm page in your browser.%n%nIt works with SolidCraft or on its own, using slicers you install separately.
OnlyOnTheseArchitectures=This installer needs a 64-bit PC with Windows 10 version 1809 or newer, or an ARM PC with Windows 11.
UninstalledAll=Dutchman Print has been removed.%n%nYour settings in %APPDATA%\dutchman-print and job data in %LOCALAPPDATA%\dutchman-print (or your chosen data folder) were kept. Command line data in %TEMP%\dutchman-print was also kept.

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "userpath"; Description: "Add the dutchman-print command to &PATH"

[Files]
Source: "{#BinariesDir}\dutchman-print.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinariesDir}\dutchman-print-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\NOTICE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinariesDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinariesDir}\RUST-LIBRARY-NOTICES.html"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\assets\icon\DutchmanPrint.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Dutchman Print"; Filename: "{app}\dutchman-print-app.exe"; IconFilename: "{app}\DutchmanPrint.ico"; WorkingDir: "{app}"
Name: "{userdesktop}\Dutchman Print"; Filename: "{app}\dutchman-print-app.exe"; IconFilename: "{app}\DutchmanPrint.ico"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\dutchman-print-app.exe"; Description: "Open Dutchman Print now"; Flags: nowait postinstall skipifsilent

[Code]
const
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#PrintId}_is1';
  StateKey = 'Software\Dutchman CAD\Print Installer';
  QueryAccess = $1000;
  TerminateAccess = $0001;
  SynchronizeAccess = $00100000;
  WaitSignaled = 0;

function OpenProcess(Access: LongWord; Inherit: Boolean; Pid: LongWord): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function QueryFullProcessImageName(Process: THandle; Flags: LongWord;
  Name: String; var Size: LongWord): Boolean;
  external 'QueryFullProcessImageNameW@kernel32.dll stdcall';
function TerminateProcess(Process: THandle; ExitCode: LongWord): Boolean;
  external 'TerminateProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Milliseconds: LongWord): LongWord;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function GetTickCount64: Int64;
  external 'GetTickCount64@kernel32.dll stdcall';

function HasClosePrint: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/CLOSEPRINT') = 0 then Result := True;
end;

function InstalledVersionAllowed: Boolean;
var
  Installed, Numeric: String;
  Position: Integer;
  OldVersion, NewVersion: Int64;
begin
  Result := True;
  if not RegQueryStringValue(HKCU64, UninstallKey, 'DisplayVersion', Installed) then exit;
  Numeric := Installed;
  Position := Pos('-rc.', Numeric);
  if Position > 0 then
    Delete(Numeric, Position, 3)
  else
    Numeric := Numeric + '.65535';
  Result := StrToVersion(Numeric, OldVersion) and
    StrToVersion('{#NumericVersion}', NewVersion);
  if Result then Result := ComparePackedVersion(OldVersion, NewVersion) <= 0;
  if not Result then
  begin
    Log('A newer or unrecognized installed version was found. Setup was stopped.');
    if not WizardSilent then
      MsgBox('A newer or unrecognized version of Dutchman Print is installed. ' +
        'Use that version, or uninstall it before installing this one. Your settings and job data will be kept.',
        mbError, MB_OK);
  end;
end;

function InitializeSetup: Boolean;
begin
  Result := InstalledVersionAllowed;
end;

function IsPrintPath(const Path: String): Boolean;
begin
  Result := (CompareText(Path, ExpandConstant('{app}\dutchman-print.exe')) = 0) or
    (CompareText(Path, ExpandConstant('{app}\dutchman-print-app.exe')) = 0);
end;

function CheckPrintProcesses(Closing, Silent: Boolean): String;
var
  Locator, Services, Processes, Item: Variant;
  I, Count: Integer;
  Pid, Size, Access: LongWord;
  Handle: THandle;
  Image: String;
  Found, Allowed, Asked: Boolean;
  Code: Integer;
  Deadline: Int64;
begin
  Result := '';
  Found := False;
  Allowed := HasClosePrint;
  Asked := False;
  Deadline := GetTickCount64 + 30000;
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Services := Locator.ConnectServer('.', 'root\CIMV2');
    Processes := Services.ExecQuery(
      'SELECT ProcessId, ExecutablePath FROM Win32_Process WHERE ' +
      'Name = ''dutchman-print.exe'' OR Name = ''dutchman-print-app.exe''');
    Count := Processes.Count;
    if Count > 512 then
    begin
      Result := 'Too many Print programs are running to check them. Close Dutchman Print and try again.';
      exit;
    end;
    for I := 0 to Count - 1 do
    begin
      if GetTickCount64 >= Deadline then
      begin
        Result := 'Checking Print programs took too long. Close Dutchman Print and try again.';
        exit;
      end;
      Item := Processes.ItemIndex(I);
      // A different folder is never a target. WMI can return null for other users.
      if not VarIsNull(Item.ExecutablePath) then
        if IsPrintPath(Item.ExecutablePath) then
        begin
          Pid := Item.ProcessId;
          Access := QueryAccess or SynchronizeAccess;
          if Closing then Access := Access or TerminateAccess;
          Handle := OpenProcess(Access, False, Pid);
          if Handle = 0 then
          begin
            Result := 'Print could not be checked. Close Dutchman Print and try again.';
            exit;
          end;
          try
            // Verify the executable on the same handle we will terminate, so a reused
            // process ID can never cause us to close a process from a different folder.
            Size := 32768;
            SetLength(Image, Size);
            if not QueryFullProcessImageName(Handle, 0, Image, Size) then
            begin
              Result := 'Print could not be checked. Close Dutchman Print and try again.';
              exit;
            end;
            SetLength(Image, Size);
            if IsPrintPath(Image) and (WaitForSingleObject(Handle, 0) <> WaitSignaled) then
            begin
              Found := True;
              if Closing then
              begin
                if not Allowed then
                begin
                  if Silent then
                  begin
                    Result := 'Dutchman Print is running. Close it and try again, or use /CLOSEPRINT. ' +
                      'Prints already running on printers go on.';
                    exit;
                  end;
                  Allowed := MsgBox('Dutchman Print is running. Prints already running on printers go on.' + #13#10#13#10 +
                    'Close Print to continue? Reopen Print afterward to monitor your jobs.',
                    mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
                  if not Allowed then
                  begin
                    Result := 'Dutchman Print was left running. Nothing was installed or removed. Close Print to continue.';
                    exit;
                  end;
                  // Time spent reading the confirmation is not processing time.
                  Deadline := GetTickCount64 + 30000;
                end;
                // Ask the app to quit first, as its own Quit button does. It waits for a
                // Start or Stop that is still going out. An older version without this
                // option ends with 2 and is closed below.
                if not Asked then
                begin
                  Asked := True;
                  if Exec(ExpandConstant('{app}\dutchman-print-app.exe'), '--quit', '',
                    SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 3) then
                  begin
                    Result := 'Dutchman Print is still sending something to a printer. ' +
                      'Read its result on the Print page, then try again.';
                    exit;
                  end;
                  Deadline := GetTickCount64 + 60000;
                end;
                // What is left did not quit by itself: a service from the command line, or
                // an app with another data folder.
                if (WaitForSingleObject(Handle, 10000) <> WaitSignaled) and
                   (not TerminateProcess(Handle, 0) or
                    (WaitForSingleObject(Handle, 10000) <> WaitSignaled)) then
                begin
                  Result := 'Print could not be closed. Close Dutchman Print and try again.';
                  exit;
                end;
              end;
            end;
          finally
            CloseHandle(Handle);
          end;
        end;
    end;
    if Found and not Closing then
      Result := 'Dutchman Print started again. Close Print and try again.';
  except
    Result := 'Running programs could not be checked. Close Print, make sure Windows Management Instrumentation is available, and try again.';
  end;
  if Result <> '' then Log(Result);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  // Inno returns exit 7 for a silent preparation refusal. No files or PATH changed.
  if not InstalledVersionAllowed then
    Result := 'A newer version is installed. Use it or uninstall it first.'
  else
  begin
    Result := CheckPrintProcesses(True, WizardSilent);
    if Result = '' then Result := CheckPrintProcesses(False, WizardSilent);
  end;
  if Result <> '' then Log(Result);
end;

function InitializeUninstall: Boolean;
var
  Error: String;
begin
  // A refusal here returns exit 1 before any uninstall action.
  Error := CheckPrintProcesses(True, UninstallSilent);
  if Error = '' then Error := CheckPrintProcesses(False, UninstallSilent);
  Result := Error = '';
  if not Result then
  begin
    Log(Error);
    if not UninstallSilent then MsgBox(Error, mbError, MB_OK);
  end;
end;

function ContainsPath(const Paths, Entry: String): Boolean;
var
  Rest, Part: String;
  Separator: Integer;
begin
  Result := False;
  Rest := Paths;
  repeat
    Separator := Pos(';', Rest);
    if Separator = 0 then
      Part := Rest
    else
      Part := Copy(Rest, 1, Separator - 1);
    // Compare a whole component, never a substring or an expanded environment value.
    if CompareText(Part, Entry) = 0 then Result := True;
    if Separator > 0 then Delete(Rest, 1, Separator);
  until Separator = 0;
end;

procedure RemoveOwnedPath;
var
  Entry, Paths, Rest, Part, Updated: String;
  Separator: Integer;
  First: Boolean;
begin
  if not RegQueryStringValue(HKCU, StateKey, 'PathEntry', Entry) then exit;
  if RegQueryStringValue(HKCU, 'Environment', 'Path', Paths) then
  begin
    Updated := '';
    Rest := Paths;
    First := True;
    repeat
      Separator := Pos(';', Rest);
      if Separator = 0 then Part := Rest else Part := Copy(Rest, 1, Separator - 1);
      if CompareText(Part, Entry) <> 0 then
      begin
        if not First then Updated := Updated + ';';
        Updated := Updated + Part;
        First := False;
      end;
      if Separator > 0 then Delete(Rest, 1, Separator);
    until Separator = 0;
    if Updated <> Paths then
      if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Updated) then
        RaiseException('The user PATH could not be updated. Check your account permissions and try again.');
  end;
  RegDeleteValue(HKCU, StateKey, 'PathEntry');
  RegDeleteKeyIfEmpty(HKCU, StateKey);
end;

procedure UpdatePath;
var
  Entry, Owned, Paths, Updated: String;
begin
  Entry := ExpandConstant('{app}');
  if RegQueryStringValue(HKCU, StateKey, 'PathEntry', Owned) then
    if (not WizardIsTaskSelected('userpath')) or (CompareText(Owned, Entry) <> 0) then
      RemoveOwnedPath;
  if not WizardIsTaskSelected('userpath') then exit;
  Paths := '';
  RegQueryStringValue(HKCU, 'Environment', 'Path', Paths);
  if ContainsPath(Paths, Entry) then exit;
  // Record ownership first; if writing PATH fails uninstall can still clean up.
  if not RegWriteStringValue(HKCU, StateKey, 'PathEntry', Entry) then
    RaiseException('PATH ownership could not be saved. Check your account permissions and try again.');
  Updated := Paths;
  // Always append a separator to preserve any original trailing empty component.
  if Updated <> '' then Updated := Updated + ';';
  Updated := Updated + Entry;
  if not RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Updated) then
    RaiseException('The user PATH could not be updated. Check your account permissions and try again.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then UpdatePath;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then RemoveOwnedPath;
end;

// ChangesEnvironment broadcasts WM_SETTINGCHANGE for setup and uninstall.
