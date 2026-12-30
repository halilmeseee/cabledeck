<#
.SYNOPSIS
  Builds the CableDeck Windows app into dist\CableDeck\ (runs from there as is):
    CableDeck.exe          desktop control panel (gui\*.cs, .NET Framework 4 csc)
    cabledeck-host.exe     capture / encode / transport engine (host-windows, cargo)
    avcodec, avutil, swresample DLLs, README, LICENSE, FFmpeg licence + source notice

.PARAMETER SkipHost
  Reuse host-windows\target\release instead of running cargo.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
#>
[CmdletBinding()]
param([switch]$SkipHost)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$hostDir = Join-Path $repo 'host-windows'
$guiDir = Join-Path $repo 'gui'
$out = Join-Path $repo 'dist\CableDeck'
$release = Join-Path $hostDir 'target\release'

function Write-Step([string]$Text) { Write-Host "==> $Text" -ForegroundColor Cyan }

# --- cabledeck-host --------------------------------------------------------------------------
if (-not $SkipHost) {
    Write-Step 'cargo build --release (cabledeck-host)'
    if (-not $env:FFMPEG_DIR -and -not (Test-Path (Join-Path $hostDir 'third_party\ffmpeg\lib\avcodec.lib'))) {
        & (Join-Path $hostDir 'scripts\setup-deps.ps1')
    }
    # Keep this computer's paths (user profile, checkout) out of the released binary. The encoded form
    # survives spaces in paths.
    $env:CARGO_ENCODED_RUSTFLAGS = @("--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$repo=.",
        '-Clink-arg=/PDBALTPATH:%_PDB%') -join [char]0x1f
    # Same for __FILE__ in the vendored C code (libusb). cc splits CFLAGS at spaces.
    if ($env:USERPROFILE -notmatch ' ') { $env:CFLAGS = "/d1trimfile:$env:USERPROFILE\" }
    Push-Location $hostDir
    try {
        cargo build --release -p cabledeck-host
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
}
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item (Join-Path $release 'cabledeck-host.exe') $out -Force
# The host links avcodec + avutil; avcodec needs swresample. The other FFmpeg DLLs are not loaded.
foreach ($lib in 'avcodec', 'avutil', 'swresample') {
    $dll = Get-ChildItem $release -Filter "$lib-*.dll" | Select-Object -First 1
    if (-not $dll) { throw "$lib-*.dll not found in $release" }
    Copy-Item $dll.FullName $out -Force
}
& (Join-Path $out 'cabledeck-host.exe') --help | Out-Null
if ($LASTEXITCODE -ne 0) { throw "cabledeck-host.exe does not start from $out ($LASTEXITCODE): missing DLL?" }
foreach ($doc in 'README.md', 'LICENSE') { Copy-Item (Join-Path $repo $doc) $out -Force }
# GPL: the FFmpeg DLLs ship with their license and the exact source links (setup-deps.ps1).
$ffDir = if ($env:FFMPEG_DIR) { $env:FFMPEG_DIR } else { Join-Path $hostDir 'third_party\ffmpeg' }
$ffSource = Join-Path $ffDir 'SOURCE.txt'
if (-not (Test-Path $ffSource)) { throw "$ffSource missing: run host-windows\scripts\setup-deps.ps1" }
Copy-Item $ffSource (Join-Path $out 'FFmpeg-SOURCE.txt') -Force
Copy-Item (Join-Path $ffDir 'LICENSE.txt') (Join-Path $out 'FFmpeg-LICENSE.txt') -Force

# --- CableDeck.exe ---------------------------------------------------------------------------
Write-Step 'CableDeck.exe (csc, .NET Framework 4)'
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) { throw ".NET Framework 4 compiler not found: $csc" }
$version = (Select-String -Path (Join-Path $hostDir 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$obj = Join-Path $guiDir 'obj'
New-Item -ItemType Directory -Force $obj | Out-Null
$buildInfo = Join-Path $obj 'BuildInfo.cs'
@"
namespace CableDeck {
    static class BuildInfo {
        public const string Version = "$version";
    }
}
"@ | Set-Content -Path $buildInfo -Encoding UTF8
$sources = @(Get-ChildItem $guiDir -Filter *.cs | ForEach-Object FullName) +
    @(Get-ChildItem (Join-Path $repo 'common') -Filter *.cs | ForEach-Object FullName) + @($buildInfo)
$icon = Join-Path $repo 'assets\icon\cabledeck.ico'
$wordmark = Join-Path $repo 'assets\brand\cabledeck-wordmark.png'
& $csc '/nologo' '/target:winexe' '/platform:x64' '/optimize+' '/warnaserror+' `
    "/win32manifest:$(Join-Path $guiDir 'app.manifest')" "/win32icon:$icon" `
    "/resource:$icon,cabledeck.ico" "/resource:$wordmark,cabledeck-wordmark.png" `
    '/r:System.dll' '/r:System.Core.dll' '/r:System.Drawing.dll' '/r:System.Windows.Forms.dll' '/r:System.Web.Extensions.dll' `
    "/out:$(Join-Path $out 'CableDeck.exe')" $sources
if ($LASTEXITCODE -ne 0) { throw "csc (CableDeck.exe) failed ($LASTEXITCODE)" }

Write-Step "CableDeck $version -> $out"
$out
