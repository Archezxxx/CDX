#define AppVersion GetStringFileInfo("..\dist\CDX.exe", "ProductVersion")

[Setup]
AppId={{D8160541-DA84-44B0-93C9-E4F1D74BAF94}
AppName=CDX
AppVersion={#AppVersion}
AppPublisher=CDX Project
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\CDX
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
WizardStyle=modern
SetupIconFile=cdx.ico
UninstallDisplayIcon={app}\CDX.exe
OutputDir=..\dist
OutputBaseFilename=CDX-Setup
Compression=lzma2
SolidCompression=yes
CloseApplications=no
RestartApplications=no

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\dist\CDX.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\CDX"; Filename: "{app}\CDX.exe"
Name: "{userdesktop}\CDX"; Filename: "{app}\CDX.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\CDX.exe"; Description: "{cm:LaunchProgram,CDX}"; Flags: nowait postinstall skipifsilent

[CustomMessages]
ru.Busy=CDX выполняет операцию. Дождитесь завершения и повторите попытку.
en.Busy=CDX is busy. Wait for the current operation to finish and try again.

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

function FindWindow(ClassName, Caption: String): HWND;
  external 'FindWindowW@user32.dll stdcall';

function CloseCDX: Boolean;
var
  Window: HWND;
  Attempt: Integer;
begin
  Result := True;
  if not CheckForMutexes('Local\CDX.Windows') then Exit;
  Window := FindWindow('CDX.Native.Window', 'CDX');
  if Window <> 0 then
    PostMessage(Window, $0111, 111, 0);
  for Attempt := 1 to 40 do begin
    if not CheckForMutexes('Local\CDX.Windows') then Exit;
    Sleep(100);
  end;
  Result := False;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not CloseCDX then Result := CustomMessage('Busy');
end;

function InitializeUninstall: Boolean;
begin
  Result := CloseCDX;
  if not Result then SuppressibleMsgBox(CustomMessage('Busy'), mbError, MB_OK, IDOK);
end;

function StartupCommand: String;
begin
  Result := ExpandConstant('"{app}\CDX.exe" --tray');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Command: String;
begin
  if (CurStep = ssPostInstall) and RegQueryStringValue(HKCU, RunKey, 'CDX', Command) then
    if Pos('\cdx.exe" --tray', Lowercase(Command)) > 0 then
      RegWriteStringValue(HKCU, RunKey, 'CDX', StartupCommand);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if (CurUninstallStep = usUninstall) and RegQueryStringValue(HKCU, RunKey, 'CDX', Command) then
    if CompareText(Command, StartupCommand) = 0 then
      RegDeleteValue(HKCU, RunKey, 'CDX');
end;
