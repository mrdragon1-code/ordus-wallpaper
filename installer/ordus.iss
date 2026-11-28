; Script Inno Setup per Ordus Wallpaper (https://jrsoftware.org/isinfo.php).
; Prima di compilarlo: cargo build --release
; Compilazione: iscc installer\ordus.iss  ->  installer\Output\OrdusWallpaperSetup.exe
; Il file e' volutamente solo ASCII: Inno Setup legge gli script come ANSI se manca il BOM.

#define AppName "Ordus Wallpaper"
#define AppVersion "0.2.0"
#define AppExe "ordus-wallpaper.exe"

[Setup]
AppId={{6F1E3C52-8B0A-4D43-9E57-0D3B1C7A92E4}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=Ordus
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=Output
OutputBaseFilename=OrdusWallpaperSetup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
ArchitecturesAllowed=x64compatible
UninstallDisplayIcon={app}\{#AppExe}
SetupIconFile=..\assets\ordus.ico
; Chiude l'app se e' in esecuzione e la riavvia a fine installazione.
CloseApplications=force
RestartApplications=yes

[Languages]
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Avvia {#AppName} con Windows"; GroupDescription: "Opzioni:"

[Files]
Source: "..\target\release\ordus-wallpaper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\ordus-config.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autoprograms}\{#AppName} - Impostazioni"; Filename: "{app}\ordus-config.exe"

[Registry]
; Alla disinstallazione toglie l'avvio automatico scritto dall'app.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "OrdusWallpaper"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "Avvia {#AppName}"; Flags: nowait postinstall skipifsilent

[Code]
{ L'avvio automatico lo gestisce l'app in base alla sua configurazione: se l'utente lo
  sceglie qui, lo si scrive nel file di configurazione, solo se non ne esiste gia' uno. }
procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigDir, ConfigFile: String;
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('autostart') then
  begin
    ConfigDir := ExpandConstant('{userappdata}\Ordus');
    ConfigFile := ConfigDir + '\config.toml';
    if not FileExists(ConfigFile) then
    begin
      ForceDirectories(ConfigDir);
      SaveStringToFile(ConfigFile, 'autostart = true' + #13#10, False);
    end;
  end;
end;
