# Remove the installed aroot and its autostart entry. Settings (%APPDATA%\aroot) are kept;
# pass -Purge to delete them too.
param([switch]$Purge)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\aroot'
$exe = Join-Path $dir 'aroot.exe'
$settings = Join-Path $env:APPDATA 'aroot'
$stateFile = Join-Path $settings 'taskbar_state.txt'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

# Only this user's session (other sessions' processes have no readable Path).
$session = (Get-Process -Id $PID).SessionId
function Get-Aroot { @(Get-Process aroot -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session -and $_.Path }) }

# Close running instances cleanly (each one restores the Windows taskbar itself).
$running = Get-Aroot
foreach ($p in $running) { & $p.Path --quit }
if ($running) {
    # A clean exit (taskbar, AppBars, tray hand-back) can take a while on a busy PC.
    $running | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
    if (Get-Aroot) { throw 'aroot did not exit; quit it from the logo menu and retry.' }
}

# Restore the taskbar in case an earlier session crashed or Explorer was restarting.
$restorer = @($exe, (Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release\aroot.exe')) |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if ($restorer) { Start-Process -FilePath $restorer -ArgumentList '--restore-taskbar' -Wait }

Remove-ItemProperty $runKey -Name 'aroot' -ErrorAction SilentlyContinue
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
if ($Purge -and (Test-Path $settings)) {
    if (Test-Path $stateFile) {
        # The original taskbar state could not be restored yet: keep it so it is not lost.
        Get-ChildItem $settings -Exclude 'taskbar_state.txt' | Remove-Item -Recurse -Force
        Write-Warning "Kept $stateFile (taskbar settings not restored yet). Turn taskbar auto-hide off in Settings > Personalization > Taskbar if needed."
    } else {
        Remove-Item -Recurse -Force $settings
    }
}
if (Test-Path $stateFile) {
    Write-Warning 'The Windows taskbar state could not be restored automatically (is Explorer running?).'
}
Write-Host 'Aroot removed (the Windows taskbar is back).'
