#ifndef AppVersion
  #define AppVersion "0.1.1"
#endif

#define MyAppName "Zen3D"
#define MyAppPublisher "Zen3D Open Source"
#define MyAppURL "https://github.com/alaonx/Zen3D"
#define MyAppExeName "zen3d.exe"

[Setup]
AppId={{7B6E8C2F-9F1A-4A56-8F5D-4D7E2E2B9A3D}
AppName={#MyAppName}
AppVersion={#AppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=zen3d-{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\assets\app_icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/max
SolidCompression=yes
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
PrivilegesRequired=lowest
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"
Name: "contextmenu"; Description: "Register Windows right-click menu & 'Open with' for 3D CAD models (.step/.stp/.iges/.igs/.brep/.stl/.obj/.3mf/.ply/.glb/.gltf)"; GroupDescription: "System integration:"

[Files]
Source: "..\..\target\x86_64-pc-windows-msvc\release\zen3d.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\native\occt-kernel\build\zen3d_occt.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\native\occt-kernel\LICENSE.LGPL-2.1"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--register-context-menu"; Tasks: contextmenu; Flags: runhidden
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--unregister-context-menu"; Flags: runhidden
