# Fast aroot dev loop: build (gently) -> reinstall -> restart -> follow the log.
#   powershell -ExecutionPolicy Bypass -File scripts\dev-loop.ps1              # build + install + tail log
#   powershell -ExecutionPolicy Bypass -File scripts\dev-loop.ps1 -Verbose     # same, with AROOT_DEBUG=1 logging
#   powershell -ExecutionPolicy Bypass -File scripts\dev-loop.ps1 -NoTail      # stop after the restart
#
# The build runs at BelowNormal priority on half the cores, so games, OBS and other work stay
# smooth while it compiles. Progress shows in the aroot menu bar (status item "build") when the
# installed aroot supports it. Uses the existing build.ps1 / install.ps1 unchanged.
[CmdletBinding()]
param([switch]$NoTail, [int]$Jobs = [math]::Max(2, [int]([Environment]::ProcessorCount / 2)))
$ErrorActionPreference = 'Stop'
$installed = Join-Path $env:LOCALAPPDATA 'Programs\aroot\aroot.exe'

function Set-BarStatus([string]$text, [int]$ttl = 1800) {
    # Old builds don't know --status (they would show "already running"): only call new ones.
    if ((Test-Path $installed) -and (Select-String -Path $installed -Pattern 'arootWorkflow' -Encoding unicode -Quiet)) {
        if ($text) { & $installed --status build $text --ttl $ttl } else { & $installed --status build }
    }
}

# Children inherit a BelowNormal priority class (cargo, rustc, the linker).
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$env:CARGO_BUILD_JOBS = "$Jobs"

$sw = [Diagnostics.Stopwatch]::StartNew()
Set-BarStatus 'building aroot...'
try {
    & (Join-Path $PSScriptRoot 'build.ps1')
} catch {
    Set-BarStatus 'aroot build failed' 120
    throw
}
Set-BarStatus 'installing aroot...'
if ($PSBoundParameters.ContainsKey('Verbose')) { $env:AROOT_DEBUG = '1' } else { Remove-Item Env:AROOT_DEBUG -ErrorAction SilentlyContinue }
# install.ps1 starts aroot from this shell: back to Normal first, or aroot (and every app it
# launches from the dock, games included) would inherit BelowNormal until the next login.
(Get-Process -Id $PID).PriorityClass = 'Normal'
& (Join-Path $PSScriptRoot 'install.ps1') -NoBuild
Start-Sleep -Milliseconds 800
Set-BarStatus "aroot ok $([math]::Round($sw.Elapsed.TotalSeconds))s" 60

if (-not $NoTail) {
    $log = Join-Path $env:APPDATA 'aroot\aroot.log'
    Write-Host "Following $log (Ctrl+C to stop)" -ForegroundColor DarkGray
    Get-Content $log -Tail 15 -Wait
}
