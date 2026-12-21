# Builds Rust-WPP release binary, Portable ZIP, and Inno Setup Windows installer into dist\
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$cargoToml = Get-Content -Raw (Join-Path $root "Cargo.toml")
$ver = if ($cargoToml -match 'version\s*=\s*"([^"]+)"') { $Matches[1] } else { "0.6.0" }

if (-not (Test-Path (Join-Path $root "libs\libmpv-2.dll"))) {
    & (Join-Path $root "scripts\fetch-libmpv.ps1")
}

cargo build --release
Copy-Item (Join-Path $root "libs\libmpv-2.dll") (Join-Path $root "target\release\libmpv-2.dll") -Force

$stage = Join-Path $root "dist\Rust-WPP-v$ver-portable"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path "$stage\ui","$stage\shaders","$stage\design\assets\thumbs","$stage\library" | Out-Null

Copy-Item "$root\target\release\rust-wpp.exe" "$stage\"
Copy-Item "$root\target\release\libmpv-2.dll" "$stage\"
Copy-Item "$root\ui\index.html" "$stage\ui\"
Copy-Item "$root\shaders\*.wgsl" "$stage\shaders\"
Copy-Item "$root\design\assets\*.jpg" "$stage\design\assets\"
Copy-Item "$root\design\assets\logo.png" "$stage\design\assets\"
Copy-Item "$root\design\assets\rust-wpp.ico" "$stage\design\assets\"
Copy-Item "$root\design\assets\thumbs\*.jpg" "$stage\design\assets\thumbs\"

$zip = Join-Path $root "dist\Rust-WPP-v$ver-win64-portable.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
Write-Host "Built portable ZIP: $zip"

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

if ($iscc) {
    & $iscc (Join-Path $root "installer\rust-wpp.iss")
    Write-Host "Built Windows Installer in dist\"
} else {
    Write-Warning "Inno Setup 6 (ISCC.exe) not found; skipped Setup.exe build."
}
