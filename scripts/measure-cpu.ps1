# What Aroot costs while you do nothing: CPU time, processor cycles, threads and handles of its own
# processes over a few windows of time.
#
#   scripts\measure-cpu.ps1 [-Windows 5] [-Seconds 10] [-Note "wallpaper playing, Dock visible"]
#
# Compare cycles, not seconds: at rest Aroot runs on the slow cores (EcoQoS), whose clock varies
# from run to run, so the same work takes more or fewer seconds.
#
# For numbers that can be compared, keep the scene the same: display on, no input, the live wallpaper
# playing (or paused) and the Dock visible (or hidden) in every run. After 60 s without input
# Aroot follows a live wallpaper at half the rate: the last column says how long nobody had
# touched the PC, so runs on either side of that are not mixed up.
#
# Opens a query-only handle to processes named aroot and nothing else.
param([int]$Windows = 5, [int]$Seconds = 10, [string]$Note = '')

$ErrorActionPreference = 'Stop'
Add-Type -Namespace Aroot -Name Cpu -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError = true)] public static extern IntPtr OpenProcess(uint access, bool inherit, uint pid);
[DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
[DllImport("kernel32.dll")] public static extern bool QueryProcessCycleTime(IntPtr h, out ulong cycles);
[DllImport("kernel32.dll")] public static extern bool GetProcessTimes(IntPtr h, out long created, out long ended, out long kernel, out long user);
[StructLayout(LayoutKind.Sequential)] public struct LastInput { public uint Size; public uint Time; }
[DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref LastInput li);
[DllImport("kernel32.dll")] public static extern uint GetTickCount();
public static double Idle() {
    LastInput li = new LastInput(); li.Size = 8;
    return GetLastInputInfo(ref li) ? unchecked(GetTickCount() - li.Time) / 1000.0 : 0;
}
'@

$procs = @(Get-Process -Name aroot -ErrorAction SilentlyContinue | Sort-Object StartTime)
if (-not $procs) { throw 'Aroot is not running' }
# PROCESS_QUERY_LIMITED_INFORMATION
$open = @(foreach ($p in $procs) { [pscustomobject]@{ Id = $p.Id; H = [Aroot.Cpu]::OpenProcess(0x1000, $false, $p.Id) } })
$open = @($open | Where-Object { $_.H -ne [IntPtr]::Zero })
if (-not $open) { throw 'Aroot could not be opened for reading (does it run as administrator?)' }

function Read-Cost($h) {
    [uint64]$c = 0; [int64]$a = 0; [int64]$b = 0; [int64]$k = 0; [int64]$u = 0
    [void][Aroot.Cpu]::QueryProcessCycleTime($h, [ref]$c)
    [void][Aroot.Cpu]::GetProcessTimes($h, [ref]$a, [ref]$b, [ref]$k, [ref]$u)
    [pscustomobject]@{ Cycles = $c; Cpu = ($k + $u) / 1e7 }
}

try {
    if ($Note) { "scene: $Note" }
    $rows = foreach ($w in 1..$Windows) {
        $from = @($open | ForEach-Object { Read-Cost $_.H })
        $clock = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds $Seconds
        $secs = $clock.Elapsed.TotalSeconds
        for ($i = 0; $i -lt $open.Count; $i++) {
            $to = Read-Cost $open[$i].H
            $p = Get-Process -Id $open[$i].Id -ErrorAction SilentlyContinue
            [pscustomobject]@{
                Window      = $w
                Pid         = $open[$i].Id
                'CPU s/10 s' = [math]::Round(($to.Cpu - $from[$i].Cpu) * 10 / $secs, 3)
                'Mcycles/s'  = [math]::Round(($to.Cycles - $from[$i].Cycles) / 1e6 / $secs, 2)
                Threads     = $p.Threads.Count
                Handles     = $p.HandleCount
                'Idle s'     = [math]::Round([Aroot.Cpu]::Idle(), 0)
            }
        }
    }
    $rows | Format-Table -AutoSize
    # The median says more than the mean: one window with a notification in it doesn't count.
    foreach ($g in $rows | Group-Object Pid) {
        $v = @($g.Group.'Mcycles/s' | Sort-Object)
        $s = @($g.Group.'CPU s/10 s' | Sort-Object)
        "pid $($g.Name): median $($v[[int][math]::Floor($v.Count / 2)]) Mcycles/s, $($s[[int][math]::Floor($s.Count / 2)]) s CPU per 10 s"
    }
}
finally {
    foreach ($o in $open) { [void][Aroot.Cpu]::CloseHandle($o.H) }
}
