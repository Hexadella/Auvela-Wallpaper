# Builds Auvela Wallpaper release binary, Portable ZIP, and Inno Setup Windows installer into dist\
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$cargoToml = Get-Content -Raw (Join-Path $root "Cargo.toml")
$ver = if ($cargoToml -match 'version\s*=\s*"([^"]+)"') { $Matches[1] } else { "1.1.0" }

& (Join-Path $root "scripts\fetch-libmpv.ps1")
if ($LASTEXITCODE -ne 0) { throw "fetch-libmpv.ps1 verification failed with exit code $LASTEXITCODE" }

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed with exit code $LASTEXITCODE" }
Copy-Item (Join-Path $root "libs\libmpv-2.dll") (Join-Path $root "target\release\libmpv-2.dll") -Force

$stage = Join-Path $root "dist\Auvela-Wallpaper-v$ver-portable"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path "$stage\ui","$stage\shaders","$stage\design\assets\thumbs","$stage\library" | Out-Null

Copy-Item "$root\target\release\auvela-wallpaper.exe" "$stage\"
Copy-Item "$root\target\release\libmpv-2.dll" "$stage\"
Copy-Item "$root\ui\index.html" "$stage\ui\"
Copy-Item "$root\shaders\*.wgsl" "$stage\shaders\"
Copy-Item "$root\design\assets\*.jpg" "$stage\design\assets\"
Copy-Item "$root\design\assets\logo.png" "$stage\design\assets\"
Copy-Item "$root\design\assets\auvela-wallpaper.ico" "$stage\design\assets\"
Copy-Item "$root\design\assets\thumbs\*.jpg" "$stage\design\assets\thumbs\"

$readmeContent = @"
Auvela Wallpaper v$ver (Windows 10/11 64-bit)
=============================================

[ENGLISH]

How to Run (Portable Version):
1. Extract this entire folder to a permanent location (e.g. D:\Apps\Auvela Wallpaper).
2. On a fresh Windows PC, run "Check-System-Requirements.bat" first to verify
   Visual C++ Redistributable and WebView2 Runtime are installed.
3. Launch "auvela-wallpaper.exe".

Upgrading from Rust-WPP v1.0.0:
- Your existing settings, thumbnails, and managed wallpapers in %APPDATA%\Rust-WPP are
  migrated automatically on first launch into %APPDATA%\Auvela Wallpaper.

Key Tips:
- Close the gallery window (X) to run in System Tray (~6 MB idle / 0% dGPU).
- Click the Auvela Wallpaper tray icon to reopen the gallery anytime.
- Drag & drop videos, .gif, .html, .zip, .pkg, project.json, .wgsl, or images onto the window.
- All imported wallpapers are copied into the "library" folder inside the app, so original files
  in Downloads can be deleted safely. Use "Reveal file" or "Delete permanently" in Details / Settings.
- Default Global Hotkeys: Ctrl+Alt+P (Pause/Resume), Ctrl+Alt+N (Next Wallpaper).
- Languages available in Settings: English (default), Bahasa Indonesia, Simplified Chinese, Turkish.

System Requirements:
- Windows 10 (1809+) or Windows 11 (including 24H2+) 64-bit
- Microsoft Visual C++ 2015-2022 Redistributable (x64)
- Microsoft Edge WebView2 Runtime (preinstalled on Windows 11)
- FFmpeg (optional, for automatic video thumbnails and optional 4K->1080p downscale on import)

---------------------------------------------

[BAHASA INDONESIA]

Cara Menjalankan (Versi Portable):
1. Ekstrak seluruh folder ini ke lokasi permanen (misal D:\Apps\Auvela Wallpaper).
2. Jika aplikasi belum pernah dijalankan di PC ini, jalankan "Check-System-Requirements.bat"
   untuk memeriksa Visual C++ Redistributable & WebView2 Runtime.
3. Jalankan "auvela-wallpaper.exe".

Upgrade dari Rust-WPP v1.0.0:
- Pengaturan, thumbnail, dan koleksi wallpaper Anda di %APPDATA%\Rust-WPP otomatis
  dimigrasi dengan aman saat pertama kali dijalankan ke %APPDATA%\Auvela Wallpaper.

Tips Penggunaan:
- Tutup jendela galeri (tombol X) agar berjalan di System Tray (~6 MB idle / 0% dGPU).
- Klik ikon Auvela Wallpaper di System Tray kanan bawah untuk membuka galeri kembali.
- Seret & lepas file video, .gif, .html, .zip, .pkg, project.json, .wgsl, atau gambar langsung ke jendela aplikasi.
- Semua wallpaper yang diimpor otomatis disalin ke folder "library" di dalam aplikasi sehingga file asli
  di Downloads aman dihapus. Gunakan tombol "Lihat file" atau "Hapus permanen" di Detail / Pengaturan.
- Global Hotkey bawaan: Ctrl+Alt+P (Jeda/Putar), Ctrl+Alt+N (Wallpaper Berikutnya).
- Pilihan bahasa di Pengaturan: English (default), Bahasa Indonesia, Mandarin (简体中文), dan Turki (Türkçe).

Syarat Sistem:
- Windows 10 (1809+) atau Windows 11 (termasuk 24H2+) 64-bit
- Microsoft Visual C++ 2015-2022 Redistributable (x64)
- Microsoft Edge WebView2 Runtime (sudah bawaan di Windows 11)
- FFmpeg (opsional, untuk thumbnail video otomatis dan konversi opsional 4K->1080p saat impor)
"@
[System.IO.File]::WriteAllText((Join-Path $stage "README.txt"), $readmeContent, (New-Object System.Text.UTF8Encoding($false)))

$checkBatContent = @"
@echo off
title Auvela Wallpaper v$ver - System Requirements Check
color 0F
echo =========================================================
echo   Auvela Wallpaper v$ver - System Requirements Check
echo =========================================================
echo.

"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -Command ^
  "function Test-MsSig([string]`$p){ `$s = Get-AuthenticodeSignature -LiteralPath `$p; return (`$s.Status -eq 'Valid' -and `$s.SignerCertificate -and `$s.SignerCertificate.Subject -like '*CN=Microsoft Corporation*') };" ^
  "`$needVc = `$true; try { `$v = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64' -ErrorAction Stop).Installed; if (`$v -eq 1) { `$needVc = `$false } } catch {};" ^
  "`$needWv = `$true; foreach (`$k in @('HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}','HKCU:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}')) { try { `$pv = (Get-ItemProperty `$k -ErrorAction Stop).pv; if (`$pv -and `$pv -ne '0.0.0.0') { `$needWv = `$false } } catch {} };" ^
  "`$needFf = -not (Get-Command ffmpeg -ErrorAction SilentlyContinue);" ^
  "Write-Host ('[1] Visual C++ 2015-2022 Redist (x64) : ' + (`$(if (`$needVc) {'MISSING (Required)'} else {'Installed'})));" ^
  "Write-Host ('[2] Microsoft Edge WebView2 Runtime   : ' + (`$(if (`$needWv) {'MISSING (Required)'} else {'Installed'})));" ^
  "Write-Host ('[3] FFmpeg (Thumbnails & 4K->1080p)   : ' + (`$(if (`$needFf) {'Not installed (Optional)'} else {'Installed'})));" ^
  "Write-Host '';" ^
  "if (-not `$needVc -and -not `$needWv -and -not `$needFf) { Write-Host 'All requirements are installed! You are ready to run auvela-wallpaper.exe.' -ForegroundColor Green; exit 0 };" ^
  "if (`$needVc) { `$a = Read-Host 'Install Visual C++ 2015-2022 Redist (x64) now? (Y/N)'; if (`$a -match '^[Yy]') { `$tmp = Join-Path `$env:TEMP 'vc_redist.x64.exe'; Invoke-WebRequest -UseBasicParsing -Uri 'https://aka.ms/vs/17/release/vc_redist.x64.exe' -OutFile `$tmp; if (Test-MsSig `$tmp) { Start-Process `$tmp -ArgumentList '/install /passive /norestart' -Wait } else { Write-Host 'Signature check FAILED for vc_redist.x64.exe' -ForegroundColor Red }; Remove-Item `$tmp -ErrorAction SilentlyContinue } };" ^
  "if (`$needWv) { `$a = Read-Host 'Install Microsoft Edge WebView2 Runtime now? (Y/N)'; if (`$a -match '^[Yy]') { `$tmp = Join-Path `$env:TEMP 'MicrosoftEdgeWebview2Setup.exe'; Invoke-WebRequest -UseBasicParsing -Uri 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile `$tmp; if (Test-MsSig `$tmp) { Start-Process `$tmp -ArgumentList '/install' -Wait } else { Write-Host 'Signature check FAILED for MicrosoftEdgeWebview2Setup.exe' -ForegroundColor Red }; Remove-Item `$tmp -ErrorAction SilentlyContinue } };" ^
  "if (`$needFf) { `$a = Read-Host 'Install FFmpeg (optional for video thumbnails & 4K->1080p) via winget? (Y/N)'; if (`$a -match '^[Yy]') { `$wg = Join-Path `$env:LOCALAPPDATA 'Microsoft\WindowsApps\winget.exe'; if (Test-Path `$wg) { & `$wg install --id Gyan.FFmpeg.Essentials --accept-source-agreements --accept-package-agreements } else { Write-Host 'winget.exe not found.' -ForegroundColor Yellow } } };" ^
  "Write-Host ''; Write-Host 'Done! You can now launch auvela-wallpaper.exe.' -ForegroundColor Cyan"

echo.
pause
"@
[System.IO.File]::WriteAllText((Join-Path $stage "Check-System-Requirements.bat"), $checkBatContent, (New-Object System.Text.ASCIIEncoding))

$zip = Join-Path $root "dist\Auvela-Wallpaper-v$ver-win64-portable.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
Write-Host "Built portable ZIP: $zip"

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if ($iscc) {
    & $iscc (Join-Path $root "installer\auvela-wallpaper.iss")
    if ($LASTEXITCODE -ne 0) { throw "ISCC.exe failed with exit code $LASTEXITCODE" }
    Write-Host "Built Windows Installer in dist\"
} else {
    Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipped Setup.exe build."
}
