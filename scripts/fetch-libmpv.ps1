# Download the pinned libmpv 0.42.0 (LGPL, x86_64) and verify hashes.
# Usage: .\scripts\fetch-libmpv.ps1 -OutDir dist\GlassView-Player
param(
    [Parameter(Mandatory = $true)][string]$OutDir
)
$ErrorActionPreference = "Stop"

$url = "https://github.com/mpv-player/mpv/releases/download/v0.42.0/libmpv-v0.42.0-x86_64-w64-mingw32-lgpl.zip"
$zipSha256 = "8e5f77430efc53ef175804ba6618527e3af0448a0dcabf04d3cc72659d1a6fce"
$dllSha256 = "94fb87247732c59915cd59808bc582e843a71c22214b7b6c1e5563aa8149cef4"

$tmp = Join-Path $env:TEMP "libmpv-v0.42.0-lgpl.zip"
Invoke-WebRequest -Uri $url -OutFile $tmp

$actualZip = (Get-FileHash $tmp -Algorithm SHA256).Hash.ToLower()
if ($actualZip -ne $zipSha256) {
    throw "libmpv zip SHA256 mismatch: $actualZip"
}

$extract = Join-Path $env:TEMP "libmpv-v0.42.0-lgpl"
if (Test-Path $extract) { Remove-Item $extract -Recurse -Force }
Expand-Archive -Path $tmp -DestinationPath $extract

$dll = Join-Path $extract "libmpv-2.dll"
$actualDll = (Get-FileHash $dll -Algorithm SHA256).Hash.ToLower()
if ($actualDll -ne $dllSha256) {
    throw "libmpv-2.dll SHA256 mismatch: $actualDll"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Copy-Item $dll (Join-Path $OutDir "libmpv-2.dll") -Force
Write-Host "libmpv-2.dll (0.42.0 LGPL) verified and copied to $OutDir"
