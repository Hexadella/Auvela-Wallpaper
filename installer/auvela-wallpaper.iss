; Auvela Wallpaper v1.1.0 Windows Installer Script (Inno Setup 6, 4 Languages, English Default)

#define MyAppName "Auvela Wallpaper"
#define MyAppVersion "1.1.0"
#define MyAppPublisher "Auvela Wallpaper"
#define MyAppExeName "auvela-wallpaper.exe"

[Setup]
AppId={{B48D9A72-5C31-4E2A-9F1B-74C983E2A610}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
ShowLanguageDialog=yes
LanguageDetectionMethod=none
SetupIconFile=..\design\assets\auvela-wallpaper.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} {#MyAppVersion}
OutputDir=..\dist
OutputBaseFilename=Auvela-Wallpaper-v{#MyAppVersion}-Setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "indonesian"; MessagesFile: "compiler:Default.isl,Indonesian.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl,ChineseSimplified.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"

[CustomMessages]
; English (Default)
english.DesktopIcon=Create a Desktop shortcut
english.AutoStart=Launch Auvela Wallpaper automatically at Windows startup (tray mode)
english.StartupGroup=Shortcuts & Startup:
english.UninstallApp=Uninstall Auvela Wallpaper
english.LaunchApp=Launch Auvela Wallpaper now
english.PrereqTitle=System Requirements Check
english.PrereqSub=Checking required runtime components on this PC.
english.PrereqAllOk=All required components (Visual C++ Redistributable & WebView2 Runtime) are already installed. Click Next to continue.
english.PrereqMissing=Missing required components are pre-selected to download from official Microsoft links. Uncheck any item to install manually later.
english.VcInstalled=Microsoft Visual C++ 2015-2022 Redistributable (x64) [Installed]
english.VcMissing=Install Microsoft Visual C++ 2015-2022 Redistributable (x64) [Missing, Required]
english.WvInstalled=Microsoft Edge WebView2 Runtime [Installed]
english.WvMissing=Install Microsoft Edge WebView2 Runtime [Missing, Required]
english.FfInstalled=FFmpeg for video thumbnails & 4K->1080p downscale [Installed]
english.FfMissing=Install FFmpeg via winget for video thumbnails & 4K->1080p [Optional]
english.DlTitle=Downloading System Requirements
english.DlSub=Please wait while official Microsoft runtime installers are downloaded...
english.DlFailed=Failed to download prerequisite components (check internet connection). Continue installing Auvela Wallpaper anyway?
english.CleanUninstallPrompt=Do you also want to permanently delete all saved wallpapers, settings, and caches for Auvela Wallpaper? Choose Yes for a 100%% clean removal, or No to keep your wallpaper library.

; Bahasa Indonesia
indonesian.DesktopIcon=Buat shortcut di Desktop
indonesian.AutoStart=Jalankan Auvela Wallpaper otomatis saat Windows mulai (mode tray)
indonesian.StartupGroup=Shortcut & Startup:
indonesian.UninstallApp=Hapus Instalasi Auvela Wallpaper
indonesian.LaunchApp=Jalankan Auvela Wallpaper sekarang
indonesian.PrereqTitle=Pemeriksaan Syarat Sistem
indonesian.PrereqSub=Memastikan komponen sistem yang dibutuhkan sudah terpasang.
indonesian.PrereqAllOk=Semua syarat wajib (Visual C++ Redistributable & WebView2 Runtime) sudah terpasang. Klik Lanjut untuk meneruskan.
indonesian.PrereqMissing=Komponen wajib yang belum ada otomatis dicentang untuk diunduh dari situs resmi Microsoft. Hapus centang jika ingin memasang manual nanti.
indonesian.VcInstalled=Microsoft Visual C++ 2015-2022 Redistributable (x64) [Sudah terpasang]
indonesian.VcMissing=Pasang Microsoft Visual C++ 2015-2022 Redistributable (x64) [Belum ada, Wajib]
indonesian.WvInstalled=Microsoft Edge WebView2 Runtime [Sudah terpasang]
indonesian.WvMissing=Pasang Microsoft Edge WebView2 Runtime [Belum ada, Wajib]
indonesian.FfInstalled=FFmpeg untuk thumbnail video & konversi 4K->1080p [Sudah terpasang]
indonesian.FfMissing=Pasang FFmpeg via winget untuk thumbnail video & 4K->1080p [Opsional]
indonesian.DlTitle=Mengunduh Syarat Sistem
indonesian.DlSub=Mohon tunggu sementara installer resmi Microsoft sedang diunduh...
indonesian.DlFailed=Gagal mengunduh komponen syarat sistem (periksa koneksi internet). Lanjutkan pemasangan Auvela Wallpaper sekarang?
indonesian.CleanUninstallPrompt=Apakah Anda juga ingin menghapus permanen seluruh koleksi wallpaper yang tersimpan, pengaturan, dan cache Auvela Wallpaper? Pilih Yes untuk penghapusan bersih 100%%, atau No untuk menyimpan koleksi Anda.

; Simplified Chinese
chinesesimplified.DesktopIcon=创建桌面快捷方式
chinesesimplified.AutoStart=随 Windows 自动启动 Auvela Wallpaper（托盘模式）
chinesesimplified.StartupGroup=快捷方式与启动项：
chinesesimplified.UninstallApp=卸载 Auvela Wallpaper
chinesesimplified.LaunchApp=立即启动 Auvela Wallpaper
chinesesimplified.PrereqTitle=系统运行环境检查
chinesesimplified.PrereqSub=正在检查此计算机所需的运行组件。
chinesesimplified.PrereqAllOk=所有必需组件（Visual C++ 运行库和 WebView2）均已安装。请点击下一步继续。
chinesesimplified.PrereqMissing=未安装的必需组件已默认勾选，将从 Microsoft 官方链接下载。如需稍后手动安装，请取消勾选。
chinesesimplified.VcInstalled=Microsoft Visual C++ 2015-2022 运行库 (x64) [已安装]
chinesesimplified.VcMissing=安装 Microsoft Visual C++ 2015-2022 运行库 (x64) [缺失，必需]
chinesesimplified.WvInstalled=Microsoft Edge WebView2 运行时 [已安装]
chinesesimplified.WvMissing=安装 Microsoft Edge WebView2 运行时 [缺失，必需]
chinesesimplified.FfInstalled=FFmpeg（视频缩略图与 4K 转 1080p）[已安装]
chinesesimplified.FfMissing=通过 winget 安装 FFmpeg（视频缩略图与 4K 转 1080p）[可选]
chinesesimplified.DlTitle=正在下载系统组件
chinesesimplified.DlSub=请稍候，正在从 Microsoft 官方下载安装程序...
chinesesimplified.DlFailed=下载系统组件失败（请检查网络连接）。是否仍继续安装 Auvela Wallpaper？
chinesesimplified.CleanUninstallPrompt=是否同时永久删除所有已保存的壁纸、设置和 Auvela Wallpaper 缓存？选择“是”彻底清理，选择“否”保留壁纸库。

; Turkish
turkish.DesktopIcon=Masaüstü kısayolu oluştur
turkish.AutoStart=Windows başlangıcında Auvela Wallpaper'ı otomatik başlat (tepsi modu)
turkish.StartupGroup=Kısayollar ve Başlangıç:
turkish.UninstallApp=Auvela Wallpaper'ı Kaldır
turkish.LaunchApp=Auvela Wallpaper'ı şimdi başlat
turkish.PrereqTitle=Sistem Gereksinimleri Kontrolü
turkish.PrereqSub=Bu bilgisayarda gerekli çalışma zamanı bileşenleri kontrol ediliyor.
turkish.PrereqAllOk=Tüm zorunlu bileşenler (Visual C++ Redistributable ve WebView2 Runtime) zaten kurulu. Devam etmek için İleri'ye tıklayın.
turkish.PrereqMissing=Eksik zorunlu bileşenler resmi Microsoft bağlantılarından indirilmek üzere seçildi. Manuel kurmak isterseniz işareti kaldırabilirsiniz.
turkish.VcInstalled=Microsoft Visual C++ 2015-2022 Redistributable (x64) [Kurulu]
turkish.VcMissing=Microsoft Visual C++ 2015-2022 Redistributable (x64) kur [Eksik, Zorunlu]
turkish.WvInstalled=Microsoft Edge WebView2 Runtime [Kurulu]
turkish.WvMissing=Microsoft Edge WebView2 Runtime kur [Eksik, Zorunlu]
turkish.FfInstalled=Video küçük resimleri ve 4K->1080p için FFmpeg [Kurulu]
turkish.FfMissing=Winget ile FFmpeg kur (küçük resim ve 4K->1080p) [İsteğe bağlı]
turkish.DlTitle=Sistem Bileşenleri İndiriliyor
turkish.DlSub=Resmi Microsoft kurulum dosyaları indirilirken lütfen bekleyin...
turkish.DlFailed=Gerekli bileşenler indirilemedi (internet bağlantısını kontrol edin). Auvela Wallpaper kurulumuna yine de devam edilsin mi?
turkish.CleanUninstallPrompt=Kaydedilmiş tüm duvar kağıtlarını, ayarları ve Auvela Wallpaper önbelleğini de kalıcı olarak silmek istiyor musunuz? %100 temiz kaldırma için Evet, arşivinizi korumak için Hayır seçin.

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:StartupGroup}"
Name: "autostart"; Description: "{cm:AutoStart}"; GroupDescription: "{cm:StartupGroup}"; Flags: unchecked

[Dirs]
Name: "{app}\library"; Flags: uninsneveruninstall

[InstallDelete]
Type: files; Name: "{app}\rust-wpp.exe"
Type: files; Name: "{app}\design\assets\rust-wpp.ico"
Type: files; Name: "{group}\Rust-WPP.lnk"
Type: files; Name: "{group}\Uninstall Rust-WPP.lnk"
Type: files; Name: "{group}\Hapus Instalasi Rust-WPP.lnk"
Type: files; Name: "{group}\卸载 Rust-WPP.lnk"
Type: files; Name: "{group}\Rust-WPP'yi Kaldır.lnk"
Type: files; Name: "{autodesktop}\Rust-WPP.lnk"

[Files]
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\auvela-wallpaper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\ui\*"; DestDir: "{app}\ui"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\shaders\*"; DestDir: "{app}\shaders"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist\Auvela-Wallpaper-v{#MyAppVersion}-portable\design\assets\*"; DestDir: "{app}\design\assets"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\design\assets\auvela-wallpaper.ico"
Name: "{group}\{cm:UninstallApp}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\design\assets\auvela-wallpaper.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Auvela Wallpaper"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent

[Code]
var
  PrereqPage: TInputOptionWizardPage;
  DownloadPage: TDownloadWizardPage;
  HasVcRedist: Boolean;
  HasWebView2: Boolean;
  HasFfmpeg: Boolean;
  PrereqsInstalledOnce: Boolean;
  HadLegacyAutoStart: Boolean;

function IsVcRedistInstalled: Boolean;
var
  InstalledVal: Cardinal;
begin
  Result := False;
  if RegQueryDWordValue(HKLM, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', InstalledVal) then
    Result := (InstalledVal = 1)
  else if RegQueryDWordValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', InstalledVal) then
    Result := (InstalledVal = 1);
end;

function HasValidWebView2Key(RootKey: Integer; SubKey: String): Boolean;
var
  Pv: String;
begin
  Result := False;
  if RegQueryStringValue(RootKey, SubKey, 'pv', Pv) then
  begin
    if (Pv <> '') and (Pv <> '0.0.0.0') then
      Result := True;
  end;
end;

function IsWebView2Installed: Boolean;
begin
  Result :=
    HasValidWebView2Key(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}') or
    HasValidWebView2Key(HKLM, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}') or
    HasValidWebView2Key(HKCU, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}');
end;

function IsFfmpegInstalled: Boolean;
var
  ResultCode: Integer;
begin
  Result := Exec(
    ExpandConstant('{sys}\where.exe'),
    'ffmpeg',
    ExpandConstant('{tmp}'),
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  ) and (ResultCode = 0);
end;

function VerifyMicrosoftSignature(FilePath: String): Boolean;
var
  PsExe, EscPath, CmdArgs: String;
  ResultCode: Integer;
begin
  Result := False;
  PsExe := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
  if (not FileExists(PsExe)) or (not FileExists(FilePath)) then
    Exit;
  EscPath := FilePath;
  StringChangeEx(EscPath, '''', '''''', True);
  CmdArgs :=
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command ' +
    '"$s = Get-AuthenticodeSignature -LiteralPath ''' + EscPath + '''; ' +
    'if ($s.Status -eq ''Valid'' -and $s.SignerCertificate -and $s.SignerCertificate.Subject -like ''*CN=Microsoft Corporation*'') { exit 0 } else { exit 1 }"';
  if Exec(PsExe, CmdArgs, ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Result := (ResultCode = 0);
end;

procedure StopRunningApp;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM auvela-wallpaper.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM rust-wpp.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(300);
end;

function OnDownloadProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  Result := True;
end;

procedure InitializeWizard;
var
  VcLabel, WvLabel, FfLabel, IntroText: String;
begin
  HasVcRedist := IsVcRedistInstalled;
  HasWebView2 := IsWebView2Installed;
  HasFfmpeg := IsFfmpegInstalled;
  PrereqsInstalledOnce := False;

  if HasVcRedist and HasWebView2 then
    IntroText := CustomMessage('PrereqAllOk')
  else
    IntroText := CustomMessage('PrereqMissing');

  PrereqPage := CreateInputOptionPage(
    wpWelcome,
    CustomMessage('PrereqTitle'),
    CustomMessage('PrereqSub'),
    IntroText,
    False,
    False
  );

  if HasVcRedist then VcLabel := CustomMessage('VcInstalled') else VcLabel := CustomMessage('VcMissing');
  if HasWebView2 then WvLabel := CustomMessage('WvInstalled') else WvLabel := CustomMessage('WvMissing');
  if HasFfmpeg then FfLabel := CustomMessage('FfInstalled') else FfLabel := CustomMessage('FfMissing');

  PrereqPage.Add(VcLabel);
  PrereqPage.Add(WvLabel);
  PrereqPage.Add(FfLabel);

  PrereqPage.Values[0] := not HasVcRedist;
  PrereqPage.Values[1] := not HasWebView2;
  PrereqPage.Values[2] := False;

  PrereqPage.CheckListBox.ItemEnabled[0] := not HasVcRedist;
  PrereqPage.CheckListBox.ItemEnabled[1] := not HasWebView2;
  PrereqPage.CheckListBox.ItemEnabled[2] := not HasFfmpeg;

  DownloadPage := CreateDownloadPage(
    CustomMessage('DlTitle'),
    CustomMessage('DlSub'),
    @OnDownloadProgress
  );
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  NeedVc, NeedWv, NeedFf: Boolean;
  VcPath, WvPath, WingetPath: String;
  ResultCode: Integer;
begin
  Result := True;
  if (CurPageID = wpReady) and (not PrereqsInstalledOnce) then
  begin
    NeedVc := (not HasVcRedist) and PrereqPage.Values[0];
    NeedWv := (not HasWebView2) and PrereqPage.Values[1];
    NeedFf := (not HasFfmpeg) and PrereqPage.Values[2];

    if NeedVc or NeedWv then
    begin
      DownloadPage.Clear;
      if NeedVc then
        DownloadPage.Add('https://aka.ms/vs/17/release/vc_redist.x64.exe', 'vc_redist.x64.exe', '');
      if NeedWv then
        DownloadPage.Add('https://go.microsoft.com/fwlink/p/?LinkId=2124703', 'MicrosoftEdgeWebview2Setup.exe', '');

      DownloadPage.Show;
      try
        try
          DownloadPage.Download;
          if NeedVc then
          begin
            VcPath := ExpandConstant('{tmp}\vc_redist.x64.exe');
            if FileExists(VcPath) then
            begin
              if VerifyMicrosoftSignature(VcPath) then
                Exec(VcPath, '/install /passive /norestart', ExpandConstant('{tmp}'), SW_SHOW, ewWaitUntilTerminated, ResultCode)
              else
              begin
                DeleteFile(VcPath);
                RaiseException('Digital signature verification failed for vc_redist.x64.exe');
              end;
            end;
          end;
          if NeedWv then
          begin
            WvPath := ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe');
            if FileExists(WvPath) then
            begin
              if VerifyMicrosoftSignature(WvPath) then
                Exec(WvPath, '/install', ExpandConstant('{tmp}'), SW_SHOW, ewWaitUntilTerminated, ResultCode)
              else
              begin
                DeleteFile(WvPath);
                RaiseException('Digital signature verification failed for MicrosoftEdgeWebview2Setup.exe');
              end;
            end;
          end;
          PrereqsInstalledOnce := True;
        except
          if MsgBox(CustomMessage('DlFailed'), mbConfirmation, MB_YESNO) = IDNO then
            Result := False;
        end;
      finally
        DownloadPage.Hide;
      end;
    end;

    if Result and NeedFf then
    begin
      WingetPath := ExpandConstant('{localappdata}\Microsoft\WindowsApps\winget.exe');
      if FileExists(WingetPath) then
      begin
        Exec(
          WingetPath,
          'install --id Gyan.FFmpeg.Essentials --accept-source-agreements --accept-package-agreements',
          ExpandConstant('{tmp}'),
          SW_SHOW,
          ewWaitUntilTerminated,
          ResultCode
        );
      end;
      PrereqsInstalledOnce := True;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  HadLegacyAutoStart := RegValueExists(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rust-WPP');
  StopRunningApp;
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  RunCmd: String;
begin
  if CurStep = ssPostInstall then
  begin
    // Remove legacy v1.0.0 startup entries so upgrading never creates duplicates.
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rust-WPP');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Rust-WPP');
    if HadLegacyAutoStart and (not WizardIsTaskSelected('autostart')) then
    begin
      RunCmd := '"' + ExpandConstant('{app}\{#MyAppExeName}') + '" --minimized';
      RegWriteStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Auvela Wallpaper', RunCmd);
    end;
  end;
end;

function InitializeUninstall: Boolean;
begin
  StopRunningApp;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppLibDir, RoamingDir, LocalDir, LegacyLocalDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Auvela Wallpaper');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Auvela Wallpaper');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rust-WPP');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Rust-WPP');

    if not UninstallSilent then
    begin
      if MsgBox(CustomMessage('CleanUninstallPrompt'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        AppLibDir := ExpandConstant('{app}\library');
        RoamingDir := ExpandConstant('{userappdata}\Auvela Wallpaper');
        LocalDir := ExpandConstant('{localappdata}\Auvela Wallpaper');
        LegacyLocalDir := ExpandConstant('{localappdata}\Rust-WPP');
        if DirExists(AppLibDir) then DelTree(AppLibDir, True, True, True);
        if DirExists(RoamingDir) then DelTree(RoamingDir, True, True, True);
        if DirExists(LocalDir) then DelTree(LocalDir, True, True, True);
        if DirExists(LegacyLocalDir) then DelTree(LegacyLocalDir, True, True, True);
        RemoveDir(ExpandConstant('{app}'));
      end;
    end;
  end;
end;
