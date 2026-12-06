# Install aroot for the current user and start it at every login (no admin needed).
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1            # build + install + start
#   powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -NoBuild   # reuse the existing build
#
# The exe is copied to %LOCALAPPDATA%\Programs\aroot so the repo can be rebuilt freely
# (a running exe would otherwise lock target\). Settings live in %APPDATA%\aroot.
param([switch]$NoBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

if (-not $NoBuild) { & (Join-Path $PSScriptRoot 'build.ps1') }
$src = Join-Path $root 'target\release\aroot.exe'
if (-not (Test-Path $src)) { throw "No build found: $src" }

$dir = Join-Path $env:LOCALAPPDATA 'Programs\aroot'
$exe = Join-Path $dir 'aroot.exe'

# Only this user's session (other sessions' processes have no readable Path).
$session = (Get-Process -Id $PID).SessionId
function Get-Mine([string[]]$names) {
    @(Get-Process $names -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session -and $_.Path })
}

# Close running instances cleanly (each one restores the Windows taskbar itself).
# Includes the pre-rebrand "dockbar" build, if present.
$running = Get-Mine aroot, dockbar
foreach ($p in $running) { & $p.Path --quit }
$legacyKilled = $false
if ($running) {
    # A clean exit (taskbar, AppBars, tray hand-back) can take a while on a busy PC.
    $running | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
    # Old DockBar builds may not know --quit (it then only started a second copy): stop them.
    $legacyLeft = Get-Mine dockbar
    if ($legacyLeft) {
        $legacyLeft | Stop-Process -Force
        $legacyKilled = $true
    }
    if (Get-Mine aroot) { throw 'aroot did not exit; quit it from the logo menu and retry.' }
}

# A force-stopped DockBar could not restore the taskbar: hand its saved state to aroot.
# (Without an %APPDATA%\aroot folder yet, aroot's one-time migration copies it.)
$state = Join-Path $env:APPDATA 'aroot\taskbar_state.txt'
$legacyState = Join-Path $env:APPDATA 'DockBar\taskbar_state.txt'
if ($legacyKilled -and (Test-Path $legacyState) -and (Test-Path (Split-Path $state)) -and -not (Test-Path $state)) {
    Copy-Item $legacyState $state
}

# Remove the pre-rebrand install and its autostart entry.
Remove-ItemProperty $runKey -Name 'DockBar' -ErrorAction SilentlyContinue
$legacy = Join-Path $env:LOCALAPPDATA 'Programs\DockBar'
if (Test-Path $legacy) { Remove-Item -Recurse -Force $legacy }

New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item $src $exe -Force

if ($legacyKilled) { Start-Process -FilePath $exe -ArgumentList '--restore-taskbar' -Wait }

# Autostart: HKCU\...\Run (same as "Open at Login" in the logo menu).
Set-ItemProperty $runKey -Name 'aroot' -Value "`"$exe`""

Start-Process $exe
Write-Host "Installed: $exe (starts automatically at login)"
