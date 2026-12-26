; Dction 安装包（Inno Setup 6.3+）
; ISCC /DAppVersion=0.1.3 /DSourceExe=C:\path\dction.exe /DOutDir=C:\path\dist installer\dction.iss
;
; 装在当前用户目录，不需要管理员权限，内置更新才能直接替换 dction.exe。

#ifndef AppVersion
  #error AppVersion is required
#endif
; 文件属性里的版本只能是数字，测试版要另外传 /DFileVersion=0.2.0.3
#ifndef FileVersion
  #define FileVersion AppVersion
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\dction.exe"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif

[Setup]
; AppId 决定升级与卸载时认到同一个软件，发布后不要改
AppId={{8E2B7C54-6D0F-4B0E-9A53-D1C7104E5A26}
AppName=Dction
AppVersion={#AppVersion}
AppVerName=Dction {#AppVersion}
AppPublisher=davidkane0526
AppPublisherURL=https://github.com/davidkane0526/Dction
AppUpdatesURL=https://github.com/davidkane0526/Dction/releases
VersionInfoVersion={#FileVersion}
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Dction
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 与 src/ui/platform.rs 的单实例互斥量同名：运行中会提示先退出
AppMutex=Local\Dction_SingleInstance_v1
CloseApplications=no
OutputDir={#OutDir}
OutputBaseFilename=Dction-Setup
SetupIconFile=dction.ico
UninstallDisplayIcon={app}\dction.ico
UninstallDisplayName=Dction
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=auto

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zh"; MessagesFile: "compiler:Default.isl,ChineseSimplified.isl"

[CustomMessages]
en.DesktopIcon=Create a desktop shortcut
zh.DesktopIcon=创建桌面快捷方式
en.RunApp=Start Dction
zh.RunApp=启动 Dction
en.RefreshIcon=Refreshing shortcuts...
zh.RefreshIcon=正在刷新快捷方式图标...

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "dction.exe"; Flags: ignoreversion
Source: "dction.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Dction"; Filename: "{app}\dction.exe"; IconFilename: "{app}\dction.ico"
Name: "{autodesktop}\Dction"; Filename: "{app}\dction.exe"; IconFilename: "{app}\dction.ico"; Tasks: desktopicon

[Run]
; 覆盖安装后让系统重读图标，已有的快捷方式才会换成新图标
Filename: "{app}\dction.exe"; Parameters: "--refresh-icon"; StatusMsg: "{cm:RefreshIcon}"; Check: Reinstalled
Filename: "{app}\dction.exe"; Description: "{cm:RunApp}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; 内置更新可能留下的临时文件
Type: files; Name: "{app}\dction.new.exe"
Type: files; Name: "{app}\dction.update.ps1"
Type: files; Name: "{app}\dction.exe.old.exe"
Type: files; Name: "{app}\dction.exe.*.old.exe"

[Code]
// AI 助手开着的 dction.exe --mcp 会占住旧程序：运行中的文件不能覆盖，但可以改名。
// 改名后的文件由 Dction 下次启动时清掉；安装没做成就改回来。
var
  Aside: String;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Exe: String;
  I: Integer;
begin
  Result := '';
  Exe := ExpandConstant('{app}\dction.exe');
  if not FileExists(Exe) then
    Exit;
  for I := 1 to 20 do
  begin
    Aside := Exe + '.' + IntToStr(I) + '.old.exe';
    if (not FileExists(Aside)) and RenameFile(Exe, Aside) then
      Exit;
  end;
  Aside := '';
end;

procedure DeinitializeSetup();
var
  Exe: String;
begin
  if Aside = '' then
    Exit;
  Exe := ExpandConstant('{app}\dction.exe');
  if FileExists(Exe) then
    DeleteFile(Aside)
  else
    RenameFile(Aside, Exe);
end;

function Reinstalled(): Boolean;
begin
  Result := Aside <> '';
end;

// 开机启动项由程序自己写入；只在它指向本次安装目录时才清除，不影响单文件版。
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
begin
  if CurUninstallStep = usUninstall then
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Dction', Value) then
      if Pos(Lowercase(ExpandConstant('{app}\dction.exe')), Lowercase(Value)) > 0 then
        RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Dction');
  // dction:// 网址同样只清除指向这里的
  if CurUninstallStep = usUninstall then
    if RegQueryStringValue(HKCU, 'Software\Classes\dction\shell\open\command', '', Value) then
      if Pos(Lowercase(ExpandConstant('{app}\dction.exe')), Lowercase(Value)) > 0 then
        RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\dction');
end;
