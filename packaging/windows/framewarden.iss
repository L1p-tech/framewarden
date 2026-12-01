; Windows installer for Framewarden, built with Inno Setup 6:
;   iscc /DAppVersion=0.3.0 packaging\windows\framewarden.iss
; Installs for the current user only, without admin rights. Expects a release
; build in target\release.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define SourceDir "..\..\target\release"

[Setup]
AppId={{5C8E2A61-3B7F-4D2E-9A44-F1E0B7C3D915}
AppName=Framewarden
AppVersion={#AppVersion}
AppPublisher=L1p-tech
AppPublisherURL=https://github.com/L1p-tech/framewarden
AppSupportURL=https://github.com/L1p-tech/framewarden/issues
DefaultDirName={localappdata}\Programs\Framewarden
DefaultGroupName=Framewarden
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=framewarden-{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\assets\framewarden.ico
UninstallDisplayIcon={app}\framewarden.ico
LicenseFile=..\..\LICENSE
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "autostart"; Description: "Start Framewarden minimized when I sign in"

[Files]
Source: "{#SourceDir}\framewarden.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\framewarden_hook.dll"; DestDir: "{app}"; Flags: ignoreversion restartreplace uninsrestartdelete
Source: "{#SourceDir}\framewarden_layer.dll"; DestDir: "{app}"; Flags: ignoreversion restartreplace uninsrestartdelete
Source: "..\..\assets\framewarden.ico"; DestDir: "{app}"
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"
Source: "..\..\README.md"; DestDir: "{app}"

[Icons]
Name: "{group}\Framewarden"; Filename: "{app}\framewarden.exe"; IconFilename: "{app}\framewarden.ico"
Name: "{autodesktop}\Framewarden"; Filename: "{app}\framewarden.exe"; IconFilename: "{app}\framewarden.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Framewarden"; ValueData: """{app}\framewarden.exe"" --minimized"; Tasks: autostart; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Framewarden"; Tasks: not autostart; Flags: deletevalue
Root: HKCU; Subkey: "Software\Khronos\Vulkan\ImplicitLayers"; ValueType: dword; ValueName: "{app}\framewarden_layer.json"; ValueData: 0; Flags: uninsdeletevalue

[Run]
Filename: "{app}\framewarden.exe"; Description: "Start Framewarden"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\framewarden_layer.json"

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM framewarden.exe /F"; Flags: runhidden; RunOnceId: "StopFramewarden"
