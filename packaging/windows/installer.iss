#define MyAppName "Zen3D"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "Zen3D Open Source"
#define MyAppURL "https://github.com/alaonx/Zen3D"
#define MyAppExeName "zen3d.exe"

[Setup]
AppId={{7B6E8C2F-9F1A-4A56-8F5D-4D7E2E2B9A3D}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=zen3d-v{#MyAppVersion}-windows-x64-setup
SetupIconFile=..\..\assets\app_icon.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加选项:"
Name: "contextmenu"; Description: "集成 Windows 右键菜单与 3D 模型打开方式 (.step/.stp/.igs/.stl/.obj/.3mf/.glb)"; GroupDescription: "附加选项:"

[Files]
Source: "..\..\target\release\zen3d.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\native\occt-kernel\build\zen3d_occt.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\native\occt-kernel\LICENSE.LGPL-2.1"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--register-context-menu"; Tasks: contextmenu; Flags: runhidden
Filename: "{app}\{#MyAppExeName}"; Description: "立即启动 {#MyAppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--unregister-context-menu"; Flags: runhidden
