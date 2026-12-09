<#
.SYNOPSIS
  Builds the two release files:
    dist\CableDeck-Setup.exe     GUI installer (CableDeck.exe, cabledeck-host, FFmpeg DLLs, signed VDD driver, APK)
    dist\CableDeck-Android.apk   release-signed APK of the tablet app

.DESCRIPTION
  1. The Windows app (scripts\build-windows.ps1): cabledeck-host (cargo) + CableDeck.exe (csc)
     into dist\CableDeck\.
  2. Release APK, signed by scripts\build-apk.ps1 (UD_KEYSTORE*, else the local keystore in
     %USERPROFILE%\.usb-display-suite, never in the repo).
  3. Virtual Display Driver: the pinned, field-tested signed release zip, verified by SHA256.
     Its vdd_settings.xml gets the high-resolution presets instead of the 800x600 default.
  4. installer\CableDeckSetup.cs is compiled twice with the .NET Framework 4 csc.exe that ships
     with Windows: CableDeck-Uninstall.exe (goes into the payload) and CableDeck-Setup.exe
     (same code + payload.zip as an embedded resource). No Inno Setup / WiX needed.

.PARAMETER SkipBuild
  Reuse host-windows\target\release and the last release APK.

.PARAMETER SkipApk
  Leave the Android APK out of the installer and dist\.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    # Build the installer without the Android APK (e.g. while the app is being reworked).
    [switch]$SkipApk,
    # Virtual Display Driver 24.12.24 (release 25.5.2): the version field-tested with the host.
    [string]$VddUrl = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/25.5.2/Signed-Driver-v24.12.24-x64.zip',
    [string]$VddSha256 = 'F93E7CE3D640C83C419B1B72D2C83B2D8E34D83E8B7BA11F3328A40D2DA82FA4',
    # The three resolutions of CableDeck's settings at 120 Hz, plus a 60 Hz fallback.
    [string[]]$VddPresets = @('1920x1080@60', '1920x1200@120', '2560x1600@120', '2800x1752@120'),
    # UsbDk 1.0.22 (Red Hat, Apache-2.0): accessory-mode switch of phones owned by Windows' MTP driver.
    [string]$UsbDkUrl = 'https://github.com/daynix/UsbDk/releases/download/v1.00-22/UsbDk_1.0.22_x64.msi',
    [string]$UsbDkSha256 = '91F6F695E1E13C656024E6D3B55620BF08D8835EF05EE0496935BA6BB62466A5'
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$hostDir = Join-Path $repo 'host-windows'
$installerDir = Join-Path $repo 'installer'
$obj = Join-Path $installerDir 'obj'
$payload = Join-Path $obj 'payload'
$dist = Join-Path $repo 'dist'
$appDir = Join-Path $payload 'app'
$vddDir = Join-Path $payload 'vdd'

function Write-Step([string]$Text) { Write-Host "==> $Text" -ForegroundColor Cyan }

if (Test-Path $payload) { Remove-Item $payload -Recurse -Force }
foreach ($f in 'CableDeck-Setup.exe', 'CableDeck-Android.apk') {
    $p = Join-Path $dist $f
    if (Test-Path $p) { Remove-Item $p -Force }
}
New-Item -ItemType Directory -Force $appDir, $vddDir, $dist | Out-Null

# --- Windows app -----------------------------------------------------------------------------
$built = & (Join-Path $PSScriptRoot 'build-windows.ps1') -SkipHost:$SkipBuild | Select-Object -Last 1
Copy-Item (Join-Path $built '*') $appDir -Recurse -Force
$ffDir = if ($env:FFMPEG_DIR) { $env:FFMPEG_DIR } else { Join-Path $hostDir 'third_party\ffmpeg' }
$ffSource = Join-Path $ffDir 'SOURCE.txt'
$ffVersion = (Select-String -Path (Join-Path $ffDir 'include\libavutil\ffversion.h') -Pattern 'FFMPEG_VERSION "([^"]+)"').Matches[0].Groups[1].Value
$ffSourceUrl = (Select-String -Path $ffSource -Pattern 'https://github.com/FFmpeg/FFmpeg/tree/\S+').Matches[0].Value
$ffBuildUrl = (Select-String -Path $ffSource -Pattern 'https://github.com/BtbN/FFmpeg-Builds/tree/\S+').Matches[0].Value
Write-Host "FFmpeg $ffVersion (GPLv3+), source: $ffSourceUrl"

# --- APK -------------------------------------------------------------------------------------
$apkDir = Join-Path $repo 'client-android\app\build\outputs\apk\release'
if ($SkipApk) {
    Write-Host 'APK skipped (-SkipApk): the installer ships without CableDeck-Android.apk.' -ForegroundColor Yellow
} else {
if ($SkipBuild) {
    $apk = Get-ChildItem $apkDir -Filter *.apk -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1 | ForEach-Object FullName
} else {
    Write-Step 'Release APK'
    $apk = & (Join-Path $PSScriptRoot 'build-apk.ps1') -Variant Release | Select-Object -Last 1
}
if (-not $apk -or -not (Test-Path $apk)) { throw 'No release APK found. Build it or drop -SkipBuild.' }
if ($apk -match 'unsigned') { throw "$apk is unsigned." }
Copy-Item $apk (Join-Path $dist 'CableDeck-Android.apk')
Copy-Item $apk (Join-Path $appDir 'CableDeck-Android.apk')
}

# --- Virtual Display Driver (pinned, SHA256-verified) ----------------------------------------
Write-Step 'Virtual Display Driver'
$cache = Join-Path $obj 'cache'
New-Item -ItemType Directory -Force $cache | Out-Null
$vddZip = Join-Path $cache (Split-Path $VddUrl -Leaf)
if (-not (Test-Path $vddZip)) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $VddUrl -OutFile $vddZip -UseBasicParsing
}
$hash = (Get-FileHash $vddZip -Algorithm SHA256).Hash
if ($hash -ne $VddSha256) {
    Remove-Item $vddZip -Force
    throw "VDD zip SHA256 mismatch: $hash (expected $VddSha256)"
}
$vddExtract = Join-Path $obj 'vdd-extract'
if (Test-Path $vddExtract) { Remove-Item $vddExtract -Recurse -Force }
Expand-Archive $vddZip $vddExtract
foreach ($f in Get-ChildItem $vddExtract -Recurse -File) { Copy-Item $f.FullName $vddDir }
foreach ($f in 'MttVDD.inf', 'MttVDD.dll', 'mttvdd.cat', 'vdd_settings.xml') {
    if (-not (Test-Path (Join-Path $vddDir $f))) { throw "$f missing from $VddUrl" }
}
foreach ($f in 'MttVDD.dll', 'mttvdd.cat') {
    $sig = Get-AuthenticodeSignature (Join-Path $vddDir $f)
    if ($sig.Status -ne 'Valid') { throw "$f signature: $($sig.Status)" }
}
# Fresh installs start with only the presets, so Windows never picks 800x600.
$settings = Join-Path $vddDir 'vdd_settings.xml'
$xml = [IO.File]::ReadAllText($settings)
$block = ($VddPresets | ForEach-Object {
    if ($_ -notmatch '^(\d+)x(\d+)@(\d+)$') { throw "Bad preset $_" }
    "        <resolution>`r`n            <width>$($Matches[1])</width>`r`n            <height>$($Matches[2])</height>`r`n            <refresh_rate>$($Matches[3])</refresh_rate>`r`n        </resolution>"
}) -join "`r`n"
$new = [regex]::Replace($xml, '(?s)<resolutions>.*?</resolutions>', "<resolutions>`r`n$block`r`n    </resolutions>")
if ($new -eq $xml) { throw 'vdd_settings.xml has no <resolutions> section' }
[IO.File]::WriteAllText($settings, $new, (New-Object Text.UTF8Encoding($false)))

# --- USB link (AOA2): UsbDk (pinned, SHA256 + Authenticode) and the WinUSB accessory package --
Write-Step 'USB link drivers (UsbDk, cabledeck-aoa.inf)'
$usbdkMsi = Join-Path $cache (Split-Path $UsbDkUrl -Leaf)
if (-not (Test-Path $usbdkMsi)) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $UsbDkUrl -OutFile $usbdkMsi -UseBasicParsing
}
$hash = (Get-FileHash $usbdkMsi -Algorithm SHA256).Hash
if ($hash -ne $UsbDkSha256) {
    Remove-Item $usbdkMsi -Force
    throw "UsbDk MSI SHA256 mismatch: $hash (expected $UsbDkSha256)"
}
$sig = Get-AuthenticodeSignature $usbdkMsi
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'Red Hat') { throw "UsbDk MSI signature: $($sig.Status) $($sig.SignerCertificate.Subject)" }
$usbdkDir = Join-Path $payload 'usbdk'
New-Item -ItemType Directory -Force $usbdkDir | Out-Null
Copy-Item $usbdkMsi $usbdkDir

# Unsigned catalog (SHA256 member hash + OSAttr) for the INF; setup signs it on the target PC.
$aoaDir = Join-Path $payload 'aoa'
New-Item -ItemType Directory -Force $aoaDir | Out-Null
Copy-Item (Join-Path $installerDir 'drivers\cabledeck-aoa.inf') $aoaDir
$makecat = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makecat.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $makecat) { throw 'makecat.exe not found (Windows SDK).' }
$os = '2:6.1,2:6.2,2:6.3,2:10.0'
$cdf = Join-Path $obj 'cabledeck-aoa.cdf'
@(
    '[CatalogHeader]', 'Name=cabledeck-aoa.cat', "ResultDir=$aoaDir", 'PublicVersion=0x0000001',
    'EncodingType=0x00010001', 'CatalogVersion=2', 'HashAlgorithms=SHA256', "CATATTR1=0x10010001:OSAttr:$os", '',
    '[CatalogFiles]', "<hash>cabledeck-aoa.inf=$(Join-Path $aoaDir 'cabledeck-aoa.inf')",
    "<hash>cabledeck-aoa.infATTR1=0x10010001:OSAttr:$os"
) | Set-Content -Path $cdf -Encoding ASCII
& $makecat $cdf | Out-Null
if ($LASTEXITCODE -ne 0 -or -not (Test-Path (Join-Path $aoaDir 'cabledeck-aoa.cat'))) { throw "makecat failed ($LASTEXITCODE)" }

# --- Installer -------------------------------------------------------------------------------
Write-Step 'Installer (csc, .NET Framework 4)'
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$version = (Select-String -Path (Join-Path $hostDir 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$url = 'https://github.com/halilmeseee/cabledeck'
$buildInfo = Join-Path $obj 'BuildInfo.cs'
@"
namespace CableDeckSetup {
    static class BuildInfo {
        public const string Version = "$version";
        public const string Url = "$url";
        public const string FfmpegVersion = "$ffVersion";
        public const string FfmpegSourceUrl = "$ffSourceUrl";
        public const string FfmpegBuildUrl = "$ffBuildUrl";
    }
}
"@ | Set-Content -Path $buildInfo -Encoding UTF8
$commonSources = @(Get-ChildItem (Join-Path $repo 'common') -Filter *.cs | ForEach-Object FullName)
$sources = @(Get-ChildItem $installerDir -Filter *.cs | ForEach-Object FullName) + $commonSources + @($buildInfo)
$common = @('/nologo', '/target:winexe', '/platform:x64', '/optimize+', '/warnaserror+',
    "/win32manifest:$(Join-Path $installerDir 'app.manifest')",
    "/win32icon:$(Join-Path $repo 'assets\icon\cabledeck.ico')",
    "/resource:$(Join-Path $repo 'assets\icon\cabledeck.ico'),cabledeck.ico",
    "/resource:$(Join-Path $repo 'assets\brand\cabledeck-wordmark.png'),cabledeck-wordmark.png",
    '/r:System.dll', '/r:System.Core.dll', '/r:System.Drawing.dll', '/r:System.Windows.Forms.dll',
    '/r:System.IO.Compression.dll', '/r:System.IO.Compression.FileSystem.dll', '/r:System.Security.dll')

& $csc @common "/out:$(Join-Path $appDir 'CableDeck-Uninstall.exe')" @sources
if ($LASTEXITCODE -ne 0) { throw "csc (uninstaller) failed ($LASTEXITCODE)" }

# Zip with forward-slash entry names (Windows PowerShell's Compress-Archive writes backslashes).
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$payloadZip = Join-Path $obj 'payload.zip'
if (Test-Path $payloadZip) { Remove-Item $payloadZip -Force }
$zip = [IO.Compression.ZipFile]::Open($payloadZip, 'Create')
try {
    foreach ($f in Get-ChildItem $payload -Recurse -File) {
        $name = $f.FullName.Substring($payload.Length + 1).Replace('\', '/')
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $f.FullName, $name, 'Optimal')
    }
} finally { $zip.Dispose() }

$setup = Join-Path $dist 'CableDeck-Setup.exe'
& $csc @common "/out:$setup" "/resource:$payloadZip,payload.zip" @sources
if ($LASTEXITCODE -ne 0) { throw "csc (setup) failed ($LASTEXITCODE)" }

Write-Step 'Release'
Get-ChildItem $dist -File | ForEach-Object {
    '{0,12:N0} KB  {1}  SHA256 {2}' -f ($_.Length / 1KB), $_.Name, (Get-FileHash $_.FullName).Hash
}
