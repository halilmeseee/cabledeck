<#
.SYNOPSIS
  Regenerates the CableDeck brand assets from assets\brand\source (designer artwork):
  assets\icon\cabledeck.ico, assets\icon\cabledeck-1024.png, assets\brand\cabledeck-wordmark.png.
  The outputs are committed; run this only after changing the artwork or tools\icon\BrandGen.cs.
#>
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$out = Join-Path $env:TEMP 'CableDeck-BrandGen.exe'
& $csc /nologo /optimize+ /warnaserror+ /r:System.Drawing.dll "/out:$out" (Join-Path $PSScriptRoot 'BrandGen.cs')
if ($LASTEXITCODE -ne 0) { throw "csc failed ($LASTEXITCODE)" }
try {
    & $out $repo
    if ($LASTEXITCODE -ne 0) { throw "BrandGen failed ($LASTEXITCODE)" }
} finally {
    Remove-Item $out -Force -ErrorAction SilentlyContinue
}
