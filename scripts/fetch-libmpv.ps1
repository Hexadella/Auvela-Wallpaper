# Downloads official x86_64 libmpv-2.dll from shinchiro/mpv-winbuild-cmake into libs\libmpv-2.dll
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$libs = Join-Path $root "libs"
New-Item -ItemType Directory -Force -Path $libs | Out-Null

$targetDll = Join-Path $libs "libmpv-2.dll"
if (Test-Path $targetDll) {
    Write-Host "libmpv-2.dll already exists at $targetDll"
    exit 0
}

Write-Host "Fetching latest mpv-dev-x86_64 release metadata..."
$rel = Invoke-RestMethod -Uri "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest" -Headers @{"User-Agent"="Rust-WPP"}
$asset = $rel.assets | Where-Object { $_.name -match "^mpv-dev-x86_64-[0-9]+-git-.*\.7z$" } | Select-Object -First 1
if (-not $asset) {
    throw "Could not find mpv-dev-x86_64 .7z asset in latest release."
}

$archive = Join-Path $env:TEMP $asset.name
Write-Host "Downloading $($asset.name)..."
Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $archive

$extractDir = Join-Path $env:TEMP "rust-wpp-libmpv-extract"
if (Test-Path $extractDir) { Remove-Item -Recurse -Force $extractDir }
New-Item -ItemType Directory -Force -Path $extractDir | Out-Null

if (Get-Command 7z -ErrorAction SilentlyContinue) {
    7z e $archive "libmpv-2.dll" "-o$extractDir" -y | Out-Null
} else {
    tar.exe -xf $archive -C $extractDir "libmpv-2.dll"
}

$extractedDll = Get-ChildItem $extractDir -Recurse -Filter "libmpv-2.dll" | Select-Object -First 1
if (-not $extractedDll) {
    throw "libmpv-2.dll was not found inside archive."
}

Copy-Item $extractedDll.FullName $targetDll -Force
Remove-Item -Recurse -Force $extractDir -ErrorAction SilentlyContinue
Remove-Item -Force $archive -ErrorAction SilentlyContinue
Write-Host "Saved libmpv-2.dll to $targetDll"
