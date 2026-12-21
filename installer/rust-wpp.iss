; Rust-WPP v0.6.0 Windows Installer Script (Inno Setup 6)

#define MyAppName "Rust-WPP"
#define MyAppVersion "0.6.0"
#define MyAppPublisher "Rust-WPP"
#define MyAppExeName "rust-wpp.exe"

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
SetupIconFile=..\design\assets\rust-wpp.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} {#MyAppVersion}
OutputDir=..\dist
OutputBaseFilename=Rust-WPP-v{#MyAppVersion}-Setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Buat shortcut di Desktop"; GroupDescription: "Shortcut & Startup:"
Name: "autostart"; Description: "Jalankan Rust-WPP otomatis saat Windows mulai (mode tray)"; GroupDescription: "Shortcut & Startup:"; Flags: unchecked

[Dirs]
Name: "{app}\library"; Flags: uninsneveruninstall

[Files]
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\rust-wpp.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\ui\*"; DestDir: "{app}\ui"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\shaders\*"; DestDir: "{app}\shaders"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\dist\Rust-WPP-v{#MyAppVersion}-portable\design\*"; DestDir: "{app}\design"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\design\assets\rust-wpp.ico"
Name: "{group}\Hapus Instalasi {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\design\assets\rust-wpp.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Rust-WPP"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Jalankan {#MyAppName} sekarang"; Flags: nowait postinstall skipifsilent

[Code]
var
  PrereqPage: TInputOptionWizardPage;
  DownloadPage: TDownloadWizardPage;
  HasVcRedist: Boolean;
  HasWebView2: Boolean;
  HasFfmpeg: Boolean;
  PrereqsInstalledOnce: Boolean;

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
  Result := Exec(ExpandConstant('{cmd}'), '/C where ffmpeg >nul 2>&1', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0);
end;

procedure StopRunningApp;
var
  ResultCode: Integer;
begin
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
    IntroText := 'Semua syarat wajib (Visual C++ Redistributable & WebView2 Runtime) sudah terpasang di komputer ini. Anda bisa langsung klik Next.'
  else
    IntroText := 'Beberapa komponen wajib belum terpasang di komputer ini dan otomatis dicentang agar diunduh dari situs resmi Microsoft. Hapus centang jika ingin memasang manual nanti.';

  PrereqPage := CreateInputOptionPage(
    wpWelcome,
    'Pemeriksaan Syarat Sistem',
    'Memastikan komputer siap menjalankan Rust-WPP tanpa error.',
    IntroText,
    False,
    False
  );

  if HasVcRedist then
    VcLabel := 'Microsoft Visual C++ 2015-2022 Redistributable (x64) [Sudah terpasang]'
  else
    VcLabel := 'Pasang Microsoft Visual C++ 2015-2022 Redistributable (x64) [Belum terpasang, Wajib]';

  if HasWebView2 then
    WvLabel := 'Microsoft Edge WebView2 Runtime [Sudah terpasang]'
  else
    WvLabel := 'Pasang Microsoft Edge WebView2 Runtime [Belum terpasang, Wajib]';

  if HasFfmpeg then
    FfLabel := 'FFmpeg untuk thumbnail video otomatis [Sudah terpasang]'
  else
    FfLabel := 'Pasang FFmpeg via winget untuk thumbnail video otomatis [Opsional]';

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
    'Mengunduh Syarat Sistem',
    'Mohon tunggu sementara installer resmi dari Microsoft sedang diunduh...',
    @OnDownloadProgress
  );
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  NeedVc, NeedWv, NeedFf: Boolean;
  VcPath, WvPath: String;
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
              Exec(VcPath, '/install /passive /norestart', '', SW_SHOW, ewWaitUntilTerminated, ResultCode);
          end;
          if NeedWv then
          begin
            WvPath := ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe');
            if FileExists(WvPath) then
              Exec(WvPath, '/install', '', SW_SHOW, ewWaitUntilTerminated, ResultCode);
          end;
          PrereqsInstalledOnce := True;
        except
          if MsgBox(
            'Gagal mengunduh komponen syarat sistem (periksa koneksi internet).' + #13#10 +
            'Lanjutkan pemasangan Rust-WPP tetap sekarang?',
            mbConfirmation, MB_YESNO
          ) = IDNO then
          begin
            Result := False;
          end;
        end;
      finally
        DownloadPage.Hide;
      end;
    end;

    if Result and NeedFf then
    begin
      Exec(
        ExpandConstant('{cmd}'),
        '/C winget install --id Gyan.FFmpeg.Essentials --accept-source-agreements --accept-package-agreements',
        '',
        SW_SHOW,
        ewWaitUntilTerminated,
        ResultCode
      );
      PrereqsInstalledOnce := True;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningApp;
  Result := '';
end;

function InitializeUninstall: Boolean;
begin
  StopRunningApp;
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppLibDir, RoamingDir, LocalDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    { Always remove Windows Startup key even if toggled inside the app Settings. }
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Rust-WPP');

    if not UninstallSilent then
    begin
      if MsgBox(
        'Apakah Anda juga ingin menghapus permanen seluruh koleksi wallpaper yang tersimpan, pengaturan, dan cache Rust-WPP?' + #13#10 + #13#10 +
        'Pilih Yes untuk penghapusan bersih 100%, atau No untuk menyimpan koleksi wallpaper Anda.',
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        AppLibDir := ExpandConstant('{app}\library');
        RoamingDir := ExpandConstant('{userappdata}\Rust-WPP');
        LocalDir := ExpandConstant('{localappdata}\Rust-WPP');
        if DirExists(AppLibDir) then DelTree(AppLibDir, True, True, True);
        if DirExists(RoamingDir) then DelTree(RoamingDir, True, True, True);
        if DirExists(LocalDir) then DelTree(LocalDir, True, True, True);
        RemoveDir(ExpandConstant('{app}'));
      end;
    end;
  end;
end;
