param(
    [string]$IdentityName = '',
    [string]$Publisher = '',
    [string]$PublisherDisplayName = '',
    [string]$Version = '',
    [string]$ExePath = '',
    [string]$OutputPath = '',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$manifestSrc = Join-Path $repoRoot 'packaging\msix\AppxManifest.xml'
$assetsSrc = Join-Path $repoRoot 'packaging\msix\Assets'

if ([string]::IsNullOrWhiteSpace($ExePath)) {
    $ExePath = Join-Path $repoRoot 'target\release\pulse-monitor.exe'
}
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    $OutputPath = Join-Path $repoRoot 'dist\pulse-monitor.msix'
}

if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        cargo build --release --locked
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    finally {
        Pop-Location
    }
}

if (-not (Test-Path $ExePath)) {
    throw "Release executable not found at $ExePath"
}

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
if (-not $makeappx) {
    throw "makeappx.exe not found in Windows 10/11 SDK."
}

$staging = Join-Path $repoRoot 'target\msix-staging'
if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
New-Item -ItemType Directory -Force -Path $staging | Out-Null
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $OutputPath) | Out-Null

Copy-Item $ExePath (Join-Path $staging 'pulse-monitor.exe') -Force
Copy-Item $assetsSrc (Join-Path $staging 'Assets') -Recurse -Force

[xml]$xml = Get-Content -Raw -Path $manifestSrc
if (-not [string]::IsNullOrWhiteSpace($IdentityName)) {
    $xml.Package.Identity.Name = $IdentityName
}
if (-not [string]::IsNullOrWhiteSpace($Publisher)) {
    $xml.Package.Identity.Publisher = $Publisher
}
if (-not [string]::IsNullOrWhiteSpace($PublisherDisplayName)) {
    $xml.Package.Properties.PublisherDisplayName = $PublisherDisplayName
}
if (-not [string]::IsNullOrWhiteSpace($Version)) {
    $cleanVer = $Version.TrimStart('v', 'V')
    if ($cleanVer -match '^\d+\.\d+\.\d+$') { $cleanVer = "$cleanVer.0" }
    $xml.Package.Identity.Version = $cleanVer
}

$manifestOut = Join-Path $staging 'AppxManifest.xml'
$xml.Save($manifestOut)

if ($xml.Package.Identity.Publisher -match 'REPLACE-WITH-PARTNER-CENTER-PUBLISHER') {
    Write-Warning "AppxManifest.xml still has the placeholder Publisher. Replace it with your Partner Center Publisher ID before uploading to Microsoft Store."
}

& $makeappx pack /o /d $staging /p $OutputPath
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Output "MSIX package created: $OutputPath"
