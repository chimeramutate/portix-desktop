; Portix installer for Windows (Inno Setup 6).
; CI: iscc /DAppVersion=0.1.0 packaging\windows\portix.iss
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{7E3C2A51-4B8D-4F0A-9C6E-2D1B5A8F3E47}
AppName=Portix
AppVersion={#AppVersion}
AppPublisher=The Portix Authors
AppPublisherURL=https://github.com/chimeramutate/portix-desktop
DefaultDirName={autopf}\Portix
DefaultGroupName=Portix
DisableProgramGroupPage=yes
; Installs for this user without admin rights, or for everyone if chosen.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\assets\app-icon\portix.ico
UninstallDisplayIcon={app}\portix.ico
OutputDir=..\..\dist
OutputBaseFilename=Portix-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; An update run quietly from Portix closes it if it is still open, and starts
; the new one itself (the last [Run] line), not a second one as well.
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\portix.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\app-icon\portix.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Portix"; Filename: "{app}\portix.exe"; IconFilename: "{app}\portix.ico"
Name: "{autodesktop}\Portix"; Filename: "{app}\portix.exe"; IconFilename: "{app}\portix.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\portix.exe"; Description: "{cm:LaunchProgram,Portix}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\portix.exe"; Flags: nowait; Check: WizardSilent
