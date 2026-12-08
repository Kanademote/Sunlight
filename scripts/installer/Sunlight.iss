#define MyAppName "Sunlight"
#define MyAppVersion "0.2.0"
#define MyAppPublisher "Kanademote Sunlight Project"
#define MyAppURL "https://github.com/Kanademote/Sunlight"
#define MyAppExeName "Sunlight.exe"

[Setup]
AppId={{9B4E73E4-6F21-4C48-B4E9-58B92D7A1F20}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
OutputDir=..\..\dist
OutputBaseFilename=Sunlight-Setup-v0.2.0-Windows-x64
SetupIconFile=..\..\client\app\moonlight.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
LaunchAfterInstall=立即启动 {#MyAppName}（后台托盘与本机主机随用）

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务:"
Name: "startupminimized"; Description: "开机自动在系统托盘常驻启动 ({#MyAppName} --minimized)"; GroupDescription: "附加任务:"; Flags: unchecked
Name: "installservice"; Description: "安装 SunlightHostService 提权系统服务（推荐：支持 UAC 弹窗与锁屏串流）"; GroupDescription: "本机被控服务:"; Flags: unchecked

[Dirs]
Name: "{localappdata}\Sunlight\Sunlight\host"; Tasks: installservice

[Files]
Source: "..\..\dist\Sunlight-Windows-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{#MyAppName}（静默启动到托盘）"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--minimized"
Name: "{group}\卸载 {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Sunlight"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Flags: uninsdeletevalue; Tasks: startupminimized

[Run]
Filename: "{app}\host\sunlight-host-svc.exe"; Parameters: "--install --binary ""{app}\host\sunshine.exe"" --config ""{localappdata}\Sunlight\Sunlight\host\sunshine.conf"" --log ""{localappdata}\Sunlight\Sunlight\host\sunlight-host-svc.log"" --auto-start --start"; StatusMsg: "正在安装并启动 SunlightHostService 提权服务..."; Flags: runhidden waituntilterminated; Tasks: installservice
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchAfterInstall}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM Sunlight.exe"; Flags: runhidden; RunOnceId: "StopSunlightApp"
Filename: "{app}\host\sunlight-host-svc.exe"; Parameters: "--uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallSunlightHostService"
