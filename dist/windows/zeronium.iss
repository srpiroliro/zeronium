#ifndef AppVersion
  #error AppVersion must be defined (/DAppVersion=x.y.z)
#endif
#ifndef Arch
  #error Arch must be defined (/DArch=x86_64 or /DArch=aarch64)
#endif
#ifndef PackageDir
  #error PackageDir must be defined (/DPackageDir=<staged package directory>)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef FileVersion
  #define FileVersion AppVersion
#endif

#if Arch == "aarch64"
  #define ArchAllowed "arm64"
#else
  #define ArchAllowed "x64compatible"
#endif

[Setup]
AppId={{AD5DEC34-E254-467B-8F24-8127EBAF4DA6}
AppName=Zeronium
AppVersion={#AppVersion}
AppVerName=Zeronium {#AppVersion}
AppPublisher=Zeronium
AppPublisherURL=https://zeronium.sh
AppSupportURL=https://github.com/srpiroliro/zeronium/issues
AppUpdatesURL=https://github.com/srpiroliro/zeronium/releases
VersionInfoVersion={#FileVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Zeronium
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchAllowed}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=zeronium-{#AppVersion}-windows-{#Arch}-setup
SetupIconFile=zeronium.ico
UninstallDisplayIcon={app}\zeronium.exe
UninstallDisplayName=Zeronium
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
; Inno Setup 6.7+ turns on Windows' RedirectionGuard for Setup, and a
; per-user Setup passes it to the zeronium.exe it opens from the finish page,
; then to the engine and every agent. None of them can then follow a junction
; or symlink the user made, such as skills linked into ~/.claude/skills
; (error 448, "untrusted mount point"), and in-app updates keep it.
RedirectionGuard=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PackageDir}\zeronium.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\zeronium-update.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs
#ifdef Zgx
Source: "{#PackageDir}\beta\*"; DestDir: "{app}\beta"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\Zeronium"; Filename: "{app}\zeronium.exe"
Name: "{autodesktop}\Zeronium"; Filename: "{app}\zeronium.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\zeronium"; ValueType: string; ValueName: ""; ValueData: "URL:Zeronium"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\zeronium"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\zeronium\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\zeronium.exe"",0"
Root: HKCU; Subkey: "Software\Classes\zeronium\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\zeronium.exe"" ""%1"""

[Run]
Filename: "{app}\zeronium.exe"; Description: "{cm:LaunchProgram,Zeronium}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\zeronium.exe.old"
Type: files; Name: "{app}\.zeronium-update-incoming.exe"
Type: filesandordirs; Name: "{app}\.zeronium-update-*"
Type: files; Name: "{app}\.zeronium-completing.lock"
Type: files; Name: "{app}\zeronium-version"
Type: filesandordirs; Name: "{app}\beta"
