# Downloads and verifies x86_64 libmpv-2.dll from shinchiro/mpv-winbuild-cmake into libs\libmpv-2.dll
param(
    [string]$ReleaseTag = "",
    [string]$ExpectedDllSha256 = "0CDEA144D82472C0FA7B74E6184D30CBEA123D2BCAD9F4F8DEC9BDED4FCCB62A"
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$libs = Join-Path $root "libs"
New-Item -ItemType Directory -Force -Path $libs | Out-Null

$targetDll = Join-Path $libs "libmpv-2.dll"
$expectedUpper = $ExpectedDllSha256.Trim().ToUpperInvariant()
if ($expectedUpper -notmatch "^[0-9A-F]{64}$") {
    throw "ExpectedDllSha256 must be a valid 64-character hex SHA-256 hash."
}

if (Test-Path $targetDll) {
    $actual = (Get-FileHash -Path $targetDll -Algorithm SHA256).Hash.ToUpperInvariant()
    if ($actual -ne $expectedUpper) {
        throw "SHA-256 mismatch on existing $targetDll. Expected $expectedUpper, got $actual."
    }
    Write-Host "libmpv-2.dll verified (SHA-256 OK) at $targetDll"
    exit 0
}

if ([string]::IsNullOrWhiteSpace($ReleaseTag)) {
    throw "Refusing unpinned download: pass -ReleaseTag <tag> (and matching -ExpectedDllSha256 if upgrading) instead of floating releases/latest."
}

Write-Host "Fetching pinned mpv-dev-x86_64 release metadata for tag '$ReleaseTag'..."
$rel = Invoke-RestMethod -Uri "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/tags/$ReleaseTag" -Headers @{"User-Agent"="AuvelaWallpaper"}
$asset = $rel.assets | Where-Object { $_.name -match "^mpv-dev-x86_64-[0-9]+-git-.*\.7z$" } | Select-Object -First 1
if (-not $asset) {
    throw "Could not find mpv-dev-x86_64 .7z asset in release tag '$ReleaseTag'."
}

$runId = [System.Guid]::NewGuid().ToString("N")
$extractDir = Join-Path $env:TEMP "auvela-wallpaper-libmpv-$runId"
$archive = Join-Path $extractDir $asset.name
New-Item -ItemType Directory -Force -Path $extractDir | Out-Null

try {
    Write-Host "Downloading $($asset.name)..."
    Invoke-WebRequest -UseBasicParsing -Uri $asset.browser_download_url -OutFile $archive

    if (Get-Command 7z -ErrorAction SilentlyContinue) {
        & 7z e $archive "libmpv-2.dll" "-o$extractDir" -y | Out-Null
    } else {
        $sysTar = Join-Path $env:SystemRoot "System32\tar.exe"
        if (-not (Test-Path $sysTar)) {
            throw "Neither 7z nor $sysTar is available."
        }
        & $sysTar -xf $archive -C $extractDir "libmpv-2.dll"
    }

    $extractedDll = Get-ChildItem $extractDir -Recurse -Filter "libmpv-2.dll" | Select-Object -First 1
    if (-not $extractedDll) {
        throw "libmpv-2.dll was not found inside archive."
    }

    $actual = (Get-FileHash -Path $extractedDll.FullName -Algorithm SHA256).Hash.ToUpperInvariant()
    if ($actual -ne $expectedUpper) {
        throw "SHA-256 verification FAILED for downloaded libmpv-2.dll. Expected $expectedUpper, got $actual."
    }

    Copy-Item $extractedDll.FullName $targetDll -Force
    Write-Host "Saved and verified libmpv-2.dll (SHA-256 OK) to $targetDll"
} finally {
    Remove-Item -Recurse -Force $extractDir -ErrorAction SilentlyContinue
}
