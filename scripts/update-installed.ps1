<#
.SYNOPSIS
    Builds Pulse Monitor and updates the installed copy in %LOCALAPPDATA%\Programs\PulseMonitor.

.DESCRIPTION
    1. Builds the release exe (the installed copy is untouched if the build fails).
    2. Closes the running installed widget, asking it to exit first and force-stopping
       only if it does not respond.
    3. Copies the new exe over the installed one and verifies the copy.
    4. Starts the widget again.

    Settings and position live in %LOCALAPPDATA%\pulse-monitor\config.toml and are kept.
    The "Start with Windows" entry already points at the installed path and is not changed.

.PARAMETER NoBuild
    Install the existing target\release build without rebuilding.

.PARAMETER NoStart
    Do not start the widget after updating.

.EXAMPLE
    .\scripts\update-installed.ps1
#>
[CmdletBinding()]
param(
    [switch]$NoBuild,
    [switch]$NoStart
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$built = Join-Path $repo 'target\release\pulse-monitor.exe'
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\PulseMonitor'
$installed = Join-Path $installDir 'pulse-monitor.exe'

# 1. Build.
if (-not $NoBuild) {
    Write-Host 'Building release...'
    Push-Location $repo
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE); installed copy left unchanged." }
    }
    finally { Pop-Location }
}
if (-not (Test-Path $built)) { throw "No release build at $built. Run without -NoBuild." }

if ((Test-Path $installed) -and
    (Get-FileHash $built).Hash -eq (Get-FileHash $installed).Hash) {
    Write-Host 'Installed copy is already up to date.'
    if (-not $NoStart -and -not (Get-Process pulse-monitor -ErrorAction SilentlyContinue |
            Where-Object { $_.Path -eq $installed })) {
        Start-Process -FilePath $installed | Out-Null
        Write-Host 'Started the widget.'
    }
    return
}

# 2. Close the installed widget. WM_CLOSE goes through the widget's normal exit path;
#    other copies (e.g. a dev build from target\) are left alone.
Add-Type -Namespace PulseUpdate -Name Win32 -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, IntPtr title);
[DllImport("user32.dll")]
public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
[DllImport("user32.dll")]
public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
'@

$running = @(Get-Process pulse-monitor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installed })
foreach ($proc in $running) {
    Write-Host "Closing widget (pid $($proc.Id))..."
    $hwnd = [IntPtr]::Zero
    while (($hwnd = [PulseUpdate.Win32]::FindWindowExW([IntPtr]::Zero, $hwnd, 'PulseMonitorWidgetClass', [IntPtr]::Zero)) -ne [IntPtr]::Zero) {
        $windowPid = 0
        [void][PulseUpdate.Win32]::GetWindowThreadProcessId($hwnd, [ref]$windowPid)
        if ($windowPid -eq $proc.Id) {
            [void][PulseUpdate.Win32]::PostMessageW($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) # WM_CLOSE
        }
    }
    if (-not $proc.WaitForExit(5000)) {
        Write-Host '  Not responding; stopping it.'
        Stop-Process -Id $proc.Id -Force
        $proc.WaitForExit(5000) | Out-Null
    }
}

# 3. Copy, retrying briefly while Windows releases the file lock.
New-Item -ItemType Directory -Force $installDir | Out-Null
$copied = $false
for ($attempt = 1; $attempt -le 10 -and -not $copied; $attempt++) {
    try {
        Copy-Item $built $installed -Force
        $copied = $true
    }
    catch {
        if ($attempt -eq 10) { throw "Could not replace $installed : $($_.Exception.Message)" }
        Start-Sleep -Milliseconds 300
    }
}
if ((Get-FileHash $built).Hash -ne (Get-FileHash $installed).Hash) {
    throw "Copy verification failed: $installed does not match $built."
}
Write-Host "Updated $installed"

# 4. Start it again.
if (-not $NoStart) {
    Start-Process -FilePath $installed | Out-Null
    Write-Host 'Started the widget.'
}
