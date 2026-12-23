# Remove the installed aroot and its autostart entry. Settings (%APPDATA%\aroot) are kept;
# pass -Purge to delete them too.
param([switch]$Purge)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'Programs\aroot'
$exe = Join-Path $dir 'aroot.exe'
$settings = Join-Path $env:APPDATA 'aroot'
$stateFile = Join-Path $settings 'taskbar_state.txt'
$lookBackup = Join-Path $settings 'look-backup.json'
$notifyBackup = Join-Path $settings 'notify-backup.json'
$styleRecord = Join-Path $settings 'window-style.txt'
$takeoverBackup = Join-Path $settings 'takeover-backup.json'
$tuneBackup = Join-Path $settings 'tune-backup.json'
$appTitleBackup = Join-Path $settings 'apptitle-backup.json'
$hadTakeover = Test-Path $takeoverBackup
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
# The notification helper ends with Aroot; give it a moment (its exe is deleted below).
@(Get-Process aroot-notify -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $session }) | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue

# Restore the taskbar in case an earlier session crashed or Explorer was restarting.
$restorer = @($exe, (Join-Path (Split-Path $PSScriptRoot -Parent) 'target\release\aroot.exe')) |
    Where-Object { Test-Path $_ } | Select-Object -First 1
# Explorer as the Windows shell again if Aroot was set as the shell (removes HKCU Winlogon\Shell
# when it points at Aroot, and starts Explorer if nothing is the shell now), and "Take over Windows"
# off (Explorer's DisabledHotkeys back as it was, from takeover-backup.json).
if ($restorer) { Start-Process -FilePath $restorer -ArgumentList '--restore-shell' -Wait }
if ($restorer) { Start-Process -FilePath $restorer -ArgumentList '--restore-taskbar' -Wait }
# Settings > Performance (ADR-023): every Windows setting it changed back as it was. --restore-shell
# above put back this user's ones; settings for the whole PC need one elevated run (one UAC prompt,
# only if any were changed).
if ($restorer -and (Test-Path $tuneBackup)) { & $restorer --tune restore | Out-Host }
if ($restorer -and (Test-Path $tuneBackup)) {
    try { Start-Process -FilePath $restorer -ArgumentList '--tune', 'restore' -Verb RunAs -Wait } catch { Write-Warning "Administrator step skipped: $_" }
}
# Native title bars (Settings > Appearance): other apps' own settings as they were. --restore-shell
# above did it for apps that were closed; this reports the ones still open.
if ($restorer -and (Test-Path $appTitleBackup)) { & $restorer --app-titlebars restore | Out-Host }
# Put Windows' own look back (Settings > Appearance > macOS look), if it was applied.
if ($restorer -and (Test-Path $lookBackup)) { Start-Process -FilePath $restorer -ArgumentList '--restore-look' -Wait }
# Other apps' windows as they were (Window style), if a session ended without putting them back.
if ($restorer -and (Test-Path $styleRecord)) { Start-Process -FilePath $restorer -ArgumentList '--restore-window-style' -Wait }
# Notification takeover (ADR-023): Windows' own banners back as they were, then Aroot's package
# identity unregistered and its certificate taken out of Trusted People (one UAC prompt, only if
# the takeover was ever turned on).
if ($restorer) {
    & $restorer --notify-takeover off | Out-Host
    $identity = & $restorer --identity status | Out-String
    if ($identity -match '(?m)^(registered=(?!no)|certificate_trusted=True)') { & $restorer --identity remove | Out-Host }
}

Remove-ItemProperty $runKey -Name 'aroot' -ErrorAction SilentlyContinue
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
if ($Purge -and (Test-Path $settings)) {
    if ((Test-Path $stateFile) -or (Test-Path $lookBackup) -or (Test-Path $takeoverBackup) -or (Test-Path $tuneBackup) -or (Test-Path $appTitleBackup) -or (Test-Path $notifyBackup) -or (Test-Path $styleRecord)) {
        # Something of Windows could not be put back yet: keep its record so it is not lost.
        Get-ChildItem $settings -Exclude 'taskbar_state.txt', 'look-backup.json', 'takeover-backup.json', 'tune-backup.json', 'apptitle-backup.json', 'notify-backup.json', 'window-style.txt' | Remove-Item -Recurse -Force
        Write-Warning "Kept in $settings what is not restored yet (see below)."
    } else {
        Remove-Item -Recurse -Force $settings
    }
}
if (Test-Path $notifyBackup) {
    Write-Warning "Windows' notification banners could not be fully restored; $notifyBackup is kept (run aroot --notify-takeover off again)."
}
if (Test-Path $lookBackup) {
    Write-Warning "Windows' look could not be fully restored; $lookBackup is kept (run aroot --restore-look again)."
}
if (Test-Path $tuneBackup) {
    Write-Warning "Some Windows settings changed in Performance could not be restored; $tuneBackup is kept (run aroot --tune restore as administrator)."
}
if (Test-Path $appTitleBackup) {
    Write-Warning "Some apps' title bar settings could not be restored (quit them first); $appTitleBackup is kept (run aroot --app-titlebars restore)."
}
if (Test-Path $stateFile) {
    Write-Warning "The Windows taskbar state could not be restored automatically (is Explorer running?); $stateFile is kept. Turn taskbar auto-hide off in Settings > Personalization > Taskbar if needed."
}
if (Test-Path $styleRecord) {
    Write-Warning "Some windows' own look could not be put back; $styleRecord is kept (they are as before once those apps are started again)."
}
if (Test-Path $takeoverBackup) {
    Write-Warning "Explorer's keyboard shortcuts could not be restored; $takeoverBackup is kept (run aroot --takeover off again)."
} elseif ($hadTakeover) {
    Write-Host "Windows' keyboard shortcuts (Win+S, Win+D, ...) are back after you sign out once."
}
Write-Host 'Aroot removed (the Windows taskbar is back).'
