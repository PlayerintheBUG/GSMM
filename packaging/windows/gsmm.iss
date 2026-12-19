; Installer Windows di GSMM (Inno Setup 6).
; Compilazione (lo fa la CI):
;   iscc /DAppVersion=1.3.0 /DSourceExe=..\..\target\release\gsmm.exe packaging\windows\gsmm.iss
; Installa per l'utente corrente, SENZA permessi di amministratore.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\gsmm.exe"
#endif

[Setup]
AppId={{6D1F3A52-9C4B-4E7A-A1D2-5B8E0C7F4A91}
AppName=GSMM
AppVersion={#AppVersion}
AppVerName=GSMM {#AppVersion}
AppPublisher=PlayerintheBUG
AppPublisherURL=https://github.com/PlayerintheBUG/GSMM
AppSupportURL=https://github.com/PlayerintheBUG/GSMM/issues
DefaultDirName={autopf}\GSMM
DefaultGroupName=GSMM
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=GSMM-Setup-windows-x86_64
SetupIconFile=..\icons\gsmm.ico
UninstallDisplayIcon={app}\gsmm.exe
UninstallDisplayName=GSMM
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
CloseApplications=yes

[Languages]
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
italian.AddToPath=Aggiungi "gsmm" al PATH (per usarlo da qualsiasi terminale)
english.AddToPath=Add "gsmm" to PATH (use it from any terminal)
italian.OtherTasks=Altro:
english.OtherTasks=Other:

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "addtopath"; Description: "{cm:AddToPath}"; GroupDescription: "{cm:OtherTasks}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "gsmm.exe"; Flags: ignoreversion

[Icons]
; Il collegamento apre una finestra di terminale con il pannello GSMM
Name: "{group}\GSMM"; Filename: "{app}\gsmm.exe"; Parameters: "app"; WorkingDir: "{userdocs}"; IconFilename: "{app}\gsmm.exe"
Name: "{group}\{cm:UninstallProgram,GSMM}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\GSMM"; Filename: "{app}\gsmm.exe"; Parameters: "app"; WorkingDir: "{userdocs}"; IconFilename: "{app}\gsmm.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\gsmm.exe"; Parameters: "app"; WorkingDir: "{userdocs}"; Description: "{cm:LaunchProgram,GSMM}"; Flags: nowait postinstall skipifsilent

[Code]
const
  EnvKey = 'Environment';

function PathContains(Paths, Dir: string): Boolean;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0;
end;

procedure AddToUserPath(Dir: string);
var
  Paths: string;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Paths) then
    Paths := '';
  if PathContains(Paths, Dir) then
    exit;
  if (Paths <> '') and (Copy(Paths, Length(Paths), 1) <> ';') then
    Paths := Paths + ';';
  RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Paths + Dir);
end;

procedure RemoveFromUserPath(Dir: string);
var
  Paths: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Paths) then
    exit;
  Paths := ';' + Paths + ';';
  P := Pos(';' + Uppercase(Dir) + ';', Uppercase(Paths));
  if P = 0 then
    exit;
  Delete(Paths, P, Length(Dir) + 1);
  Paths := Copy(Paths, 2, Length(Paths) - 2);
  RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToUserPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromUserPath(ExpandConstant('{app}'));
end;
