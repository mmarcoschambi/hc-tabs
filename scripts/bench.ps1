#Requires -Version 7
#
# Benchmark one herdr-core client against the same core and the same space.
#
#   SUT A = Alacritty + hc-tabs   (pane -> hc core -> pipe -> hc-tabs -> ConPTY#2 -> Alacritty)
#   SUT B = herdr-app             (pane -> hc core -> pipe -> herdr-app -> WebView)
#
# Run it INSIDE a visible pane of the space under test, once per SUT, with the
# other client closed so herdr-core has exactly one stream subscriber:
#
#   pwsh -File C:\dev\hc-tabs\scripts\bench.ps1 -Sut A      (inside hc-tabs)
#   pwsh -File C:\dev\hc-tabs\scripts\bench.ps1 -Sut B      (inside herdr-app)
#   pwsh -File C:\dev\hc-tabs\scripts\bench.ps1 -Compare
#
# Every measured byte goes through the pane console, which is the path the
# pane's own output takes.  Two details make that work when the caller
# redirects stdout (agent shells, CI):
#
#   * [Console]::Write would land in the redirected pipe, so the client under
#     test would render nothing.
#   * A process launched from an agent shell has no console of its own, and
#     CreateFile('CONOUT$') silently allocates a fresh 120x30 one.  The script
#     detaches, attaches to the console of the pane process that herdr-core
#     spawned, and verifies its geometry against what the core reports.
#
# The script never starts or stops a client.  It records the invariants it can
# observe (which clients are alive, pane geometry, whether the hc-tabs log grew
# while measuring) and stores every run under scripts\bench-results as JSON, so
# -Compare only compares runs that were actually fair.
#
param(
    [ValidateSet('A', 'B')] [string] $Sut = 'A',
    [int] $Reps = 3,
    [int] $Lines = 20000,
    [int] $Frames = 300,
    [int] $FrameRows = 25,
    [int] $FrameSleepMs = 8,
    [int] $IdleSeconds = 4,
    [switch] $Quick,
    [switch] $Scroll,
    [switch] $Compare,
    # Run a single workload (the geometry experiments only need W1).
    [ValidateSet('All', 'W1', 'W2', 'W4')] [string] $Only = 'All',
    # Run W1 inside the alternate screen: hc-tabs paces alt screen at (4 ms, 16 ms)
    # and the primary screen at (14 ms, 32 ms), so this isolates the pacing from
    # the geometry.
    [switch] $AltScreen,
    # File the client dumps its internal frame timings to (HC_TABS_BENCH).
    [string] $ClientBench,
    [string] $OutDir = (Join-Path $PSScriptRoot 'bench-results')
)

$ErrorActionPreference = 'Stop'

if ($Quick) {
    $Lines = 2000
    $Frames = 60
    $Reps = 2
    $IdleSeconds = 2
}

$Labels = @{ A = 'Alacritty + hc-tabs'; B = 'herdr-app' }
$RootsFor = @{
    A = @('hc-tabs.exe', 'hc-tabs.old.exe', 'alacritty.exe')
    B = @('herdr-app.exe')
}
$esc = [char]27

if (-not ('Bench.K32' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace Bench {
    public static class K32 {
        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        public static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr tmpl);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        public static extern bool WriteConsoleW(IntPtr h, string buf, uint len, out uint written, IntPtr reserved);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool GetConsoleMode(IntPtr h, out uint mode);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool SetConsoleMode(IntPtr h, uint mode);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool GetConsoleScreenBufferInfo(IntPtr h, out CONSOLE_SCREEN_BUFFER_INFO info);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool FreeConsole();

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool AttachConsole(uint pid);

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr GetConsoleWindow();

        [DllImport("winmm.dll")]
        public static extern uint timeBeginPeriod(uint ms);

        [DllImport("winmm.dll")]
        public static extern uint timeEndPeriod(uint ms);

        [StructLayout(LayoutKind.Sequential)]
        public struct COORD { public short X; public short Y; }

        [StructLayout(LayoutKind.Sequential)]
        public struct SMALL_RECT { public short Left; public short Top; public short Right; public short Bottom; }

        [StructLayout(LayoutKind.Sequential)]
        public struct CONSOLE_SCREEN_BUFFER_INFO {
            public COORD Size;
            public COORD Cursor;
            public ushort Attributes;
            public SMALL_RECT Window;
            public COORD MaxWindowSize;
        }
    }
}
'@
}

# ---------------------------------------------------------------------------
# Pane console sink
# ---------------------------------------------------------------------------

$script:Sink = [IntPtr]::Zero
$script:SinkOriginalMode = [uint32]0
$script:SinkVt = $false
$script:Cols = 0
$script:Rows = 0
$script:BufferRows = 0
$script:PanePid = 0
$script:PaneSource = ''
$script:CoreCols = 0
$script:CoreRows = 0

# The pane root is the process herdr-core spawned: everything inside the pane
# inherits its console.  hc knows the pid; the parent chain is the fallback.
function Resolve-Pane {
    $result = [pscustomobject]@{ Pid = 0; Cols = 0; Rows = 0; Source = '' }

    if ($env:HC_TERMINAL_ID) {
        try {
            $json = (& hc get $env:HC_TERMINAL_ID 2>$null | ConvertFrom-Json)
            if ($json -and $json.pid) {
                $result.Pid = [int]$json.pid
                $result.Cols = [int]$json.cols
                $result.Rows = [int]$json.rows
                $result.Source = "hc get $env:HC_TERMINAL_ID"
            }
        }
        catch { }
    }

    if ($result.Pid -eq 0) {
        $chain = @()
        $cursor = $PID
        for ($i = 0; $i -lt 16; $i++) {
            $proc = Get-CimInstance Win32_Process -Filter "ProcessId=$cursor" -ErrorAction SilentlyContinue
            if (-not $proc) { break }
            $chain += $proc
            $cursor = [int]$proc.ParentProcessId
            if ($cursor -le 0) { break }
        }
        for ($i = 0; $i -lt $chain.Count - 1; $i++) {
            if ($chain[$i + 1].Name -eq 'hc.exe') {
                $result.Pid = [int]$chain[$i].ProcessId
                $result.Source = "parent chain ($($chain[$i].Name))"
                break
            }
        }
    }
    return $result
}

function Initialize-Sink {
    # Resolve the pane BEFORE detaching: `hc` is a console program, and a
    # console program started by a process without a console fails with
    # "invalid console handle" and leaves us attached to the wrong console.
    $pane = Resolve-Pane
    $script:PanePid = $pane.Pid
    $script:PaneSource = $pane.Source
    $script:CoreCols = $pane.Cols
    $script:CoreRows = $pane.Rows
    if ($pane.Pid -le 0) {
        throw 'No encontre el proceso del pane. Corre el bench dentro de un pane de herdr-core.'
    }

    # Drop the console this process may have allocated on its own, then borrow
    # the pane's one: same conhost, same ConPTY, same pipe the client reads.
    [void][Bench.K32]::FreeConsole()
    if (-not [Bench.K32]::AttachConsole([uint32]$pane.Pid)) {
        throw "AttachConsole($($pane.Pid)) fallo (error $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error()))."
    }

    $h = [Bench.K32]::CreateFileW('CONOUT$', [uint32]3221225472, [uint32]3, [IntPtr]::Zero, [uint32]3, [uint32]0, [IntPtr]::Zero)
    if ($h -eq [IntPtr]::Zero -or $h -eq [IntPtr]::new(-1)) {
        throw "No pude abrir CONOUT`$ (error $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error())). Corre el bench dentro de un pane real."
    }
    $script:Sink = $h

    $mode = [uint32]0
    if ([Bench.K32]::GetConsoleMode($h, [ref]$mode)) {
        $script:SinkOriginalMode = $mode
        # ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING
        [void][Bench.K32]::SetConsoleMode($h, $mode -bor 0x0001 -bor 0x0004)
        [void][Bench.K32]::GetConsoleMode($h, [ref]$mode)
        $script:SinkVt = ($mode -band 0x0004) -ne 0
    }

    $info = [Bench.K32+CONSOLE_SCREEN_BUFFER_INFO]::new()
    if ([Bench.K32]::GetConsoleScreenBufferInfo($h, [ref]$info)) {
        $script:Cols = $info.Window.Right - $info.Window.Left + 1
        $script:Rows = $info.Window.Bottom - $info.Window.Top + 1
        $script:BufferRows = $info.Size.Y
    }

    # A run in the wrong console measures nothing: refuse instead of reporting
    # numbers that never went through the pane's ConPTY.
    if ($pane.Cols -gt 0 -and ($script:Cols -ne $pane.Cols -or $script:Rows -ne $pane.Rows)) {
        throw "Console equivocado: $($script:Cols)x$($script:Rows) local vs $($pane.Cols)x$($pane.Rows) del pane $($pane.Pid) segun $($pane.Source)."
    }

    [void][Bench.K32]::timeBeginPeriod(1)
}

function Close-Sink {
    [void][Bench.K32]::timeEndPeriod(1)
    if ($script:Sink -ne [IntPtr]::Zero -and $script:SinkOriginalMode -ne 0) {
        [void][Bench.K32]::SetConsoleMode($script:Sink, $script:SinkOriginalMode)
    }
    [void][Bench.K32]::FreeConsole()
}

function Write-Sink([string] $Text) {
    $len = [uint32]$Text.Length
    $offset = 0
    while ($offset -lt $len) {
        $written = [uint32]0
        $piece = if ($offset -eq 0) { $Text } else { $Text.Substring([int]$offset) }
        [void][Bench.K32]::WriteConsoleW($script:Sink, $piece, [uint32]$piece.Length, [ref]$written, [IntPtr]::Zero)
        if ($written -eq 0) {
            throw "WriteConsoleW escribio 0 caracteres (error $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error()))."
        }
        $offset += $written
    }
}

$script:OutLog = [System.Collections.Generic.List[string]]::new()

function Out-Line([string] $Text) {
    $script:OutLog.Add($Text)
    Write-Sink ($Text + "`r`n")
}

# Prebuilt payload in equal chunks: the timed path of the burst test.
function Split-Payload([string] $Payload, [int] $ChunkChars = 65536) {
    $chunks = [System.Collections.Generic.List[string]]::new()
    $offset = 0
    while ($offset -lt $Payload.Length) {
        $len = [Math]::Min($ChunkChars, $Payload.Length - $offset)
        $chunks.Add($Payload.Substring($offset, $len))
        $offset += $len
    }
    return $chunks
}

function Get-Median([double[]] $Values) {
    $clean = @($Values | Where-Object { $null -ne $_ })
    if ($clean.Count -eq 0) { return 0 }
    $sorted = @($clean | Sort-Object)
    $mid = [int][Math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 1) { return [double]$sorted[$mid] }
    return ([double]$sorted[$mid - 1] + [double]$sorted[$mid]) / 2
}

# Sleep in coarse steps, then spin the last millisecond: Start-Sleep alone is
# not precise enough to hold an 8 ms frame cadence.
function Wait-Accurate([System.Diagnostics.Stopwatch] $Watch, [double] $TargetMs) {
    while ($true) {
        $remain = $TargetMs - $Watch.Elapsed.TotalMilliseconds
        if ($remain -le 0) { return }
        if ($remain -gt 2) { Start-Sleep -Milliseconds 1 } else { [System.Threading.Thread]::SpinWait(200) }
    }
}

# ---------------------------------------------------------------------------
# Environment and invariants
# ---------------------------------------------------------------------------

function Get-ProcessTree {
    param([string[]] $Roots, [switch] $NoDescendants)

    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    $byId = @{}
    foreach ($proc in $all) { $byId[[int]$proc.ProcessId] = $proc }

    $ids = [System.Collections.Generic.HashSet[int]]::new()
    foreach ($proc in $all) {
        foreach ($pat in $Roots) {
            if ($proc.Name -like $pat -or ($proc.ExecutablePath -and $proc.ExecutablePath -like "*$pat")) {
                [void]$ids.Add([int]$proc.ProcessId)
            }
        }
    }
    if ($ids.Count -eq 0) { return @() }

    if (-not $NoDescendants) {
        # Transitive closure, but only through a parent that is older than its
        # child: a recycled parent pid must not drag in an unrelated tree.
        $grew = $true
        while ($grew) {
            $grew = $false
            foreach ($proc in $all) {
                $parentId = [int]$proc.ParentProcessId
                if (-not $ids.Contains($parentId)) { continue }
                if ($ids.Contains([int]$proc.ProcessId)) { continue }
                $parent = $byId[$parentId]
                if ($parent -and $parent.CreationDate -le $proc.CreationDate) {
                    [void]$ids.Add([int]$proc.ProcessId)
                    $grew = $true
                }
            }
        }
    }

    $result = @()
    foreach ($procId in $ids) {
        $live = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if (-not $live) { continue }
        $result += [pscustomobject]@{
            Name    = $live.ProcessName
            Id      = $live.Id
            RamMb   = [Math]::Round($live.WorkingSet64 / 1MB, 1)
            CpuSecs = try { [Math]::Round($live.TotalProcessorTime.TotalSeconds, 3) } catch { 0 }
        }
    }
    return $result
}

function Get-CpuTotal($Procs) {
    $sum = 0.0
    foreach ($proc in $Procs) { $sum += [double]$proc.CpuSecs }
    return $sum
}

function Get-RamTotal($Procs) {
    $sum = 0.0
    foreach ($proc in $Procs) { $sum += [double]$proc.RamMb }
    return [Math]::Round($sum, 1)
}

# CPU burnt by the client tree, sampled outside every timed window.  If the
# client is really rendering the bytes it has to move when the workload runs.
function Get-ClientCpuSnapshot {
    $tree = Get-ProcessTree -Roots $RootsFor[$Sut]
    return [pscustomobject]@{ Total = (Get-CpuTotal $tree); Procs = @($tree) }
}

# Per-process attribution: hc-tabs plus alacritty plus conhost on one side,
# herdr-app plus its connector and conhost on the other.
function Get-CpuDelta($Before, $After) {
    $deltas = @()
    foreach ($proc in $After.Procs) {
        $was = $Before.Procs | Where-Object { $_.Id -eq $proc.Id } | Select-Object -First 1
        $delta = if ($was) { [Math]::Max(0, $proc.CpuSecs - $was.CpuSecs) } else { $proc.CpuSecs }
        if ($delta -gt 0.0005) {
            $deltas += [pscustomobject]@{ Name = $proc.Name; Id = $proc.Id; CpuSecs = [Math]::Round($delta, 3) }
        }
    }
    return [pscustomobject]@{
        Total  = [Math]::Round([Math]::Max(0, $After.Total - $Before.Total), 3)
        Deltas = $deltas
    }
}

function Get-LogSize([string] $Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return -1 }
    return (Get-Item -LiteralPath $Path).Length
}

function Get-Invariants {
    $treeA = Get-ProcessTree -Roots $RootsFor.A
    $treeB = Get-ProcessTree -Roots $RootsFor.B
    $core = Get-ProcessTree -Roots @('hc.exe') -NoDescendants
    $other = if ($Sut -eq 'A') { $treeB } else { $treeA }
    $logPath = $env:HC_TABS_LOG

    $warnings = @()
    if ($other.Count -gt 0) {
        $names = ($other | ForEach-Object { $_.Name } | Sort-Object -Unique) -join ', '
        $warnings += "El otro cliente esta vivo ($names): los dos compiten por el mismo stream."
    }
    if ($env:HC_TABS_LOG) { $warnings += 'HC_TABS_LOG definido: el delta de bytes del log se mide por workload.' }
    if ($env:HC_TABS_DUMP) { $warnings += 'HC_TABS_DUMP definido: apagalo, escribe el frame entero en cada render.' }
    if (-not $script:SinkVt) { $warnings += 'VT processing no quedo activo: los escapes saldrian literales.' }

    return [pscustomobject]@{
        Sut            = $Sut
        SutLabel       = $Labels[$Sut]
        PanePid        = $script:PanePid
        PaneResolvedBy = $script:PaneSource
        PaneCols       = $script:Cols
        PaneRows       = $script:Rows
        CoreCols       = $script:CoreCols
        CoreRows       = $script:CoreRows
        BufferRows     = $script:BufferRows
        TerminalId     = $env:HC_TERMINAL_ID
        HcTabsLog      = $logPath
        HcTabsLogBytes = Get-LogSize $logPath
        HcTabsDump     = $env:HC_TABS_DUMP
        VtActive       = $script:SinkVt
        ClientA        = $treeA
        ClientB        = $treeB
        Core           = $core
        Warnings       = $warnings
    }
}

# ---------------------------------------------------------------------------
# W1 - throughput of a large burst, streamed (one write per line) and burst
#      (large writes).  Backpressure from the client shows up here: the console
#      write blocks while hc core's pipe credit is exhausted.
# ---------------------------------------------------------------------------

function Build-W1Lines([int] $Count) {
    $lineText = [string[]]::new($Count)
    $sb = [System.Text.StringBuilder]::new(160)
    for ($i = 1; $i -le $Count; $i++) {
        [void]$sb.Clear()
        [void]$sb.Append("${esc}[38;2;$($i % 255);140;220m[Line $i] ${esc}[1mbold_token${esc}[0m normal text padding for 120 columns benchmark test`r`n")
        $lineText[$i - 1] = $sb.ToString()
    }
    return $lineText
}

function Invoke-W1 {
    Out-Line ''
    Out-Line "${esc}[1mW1${esc}[0m - $Lines lineas RGB 24-bit"

    $buildWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $lineText = Build-W1Lines $Lines
    $joined = [string]::Concat($lineText)
    $buildWatch.Stop()
    $buildMs = [Math]::Round($buildWatch.Elapsed.TotalMilliseconds, 1)
    $bytes = $joined.Length
    $streamChunks = Split-Payload $joined 65536

    Out-Line "  payload: $bytes chars, armado en $buildMs ms (fuera de la medicion)"

    $logStart = Get-LogSize $script:Inv.HcTabsLog
    $cpuBefore = Get-ClientCpuSnapshot
    $streamed = @()
    $burst = @()

    for ($rep = 1; $rep -le $Reps; $rep++) {
        # one console write per line: the shape of a shell spitting lines
        if ($AltScreen) { Write-Sink "${esc}[?1049h" }
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        for ($i = 0; $i -lt $lineText.Length; $i++) {
            $written = [uint32]0
            [void][Bench.K32]::WriteConsoleW($script:Sink, $lineText[$i], [uint32]$lineText[$i].Length, [ref]$written, [IntPtr]::Zero)
        }
        $sw.Stop()
        if ($AltScreen) { Write-Sink "${esc}[?1049l" }
        $streamed += [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        Start-Sleep -Milliseconds 400

        # the whole payload in as few writes as the console accepts
        if ($AltScreen) { Write-Sink "${esc}[?1049h" }
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        foreach ($chunk in $streamChunks) {
            $written = [uint32]0
            [void][Bench.K32]::WriteConsoleW($script:Sink, $chunk, [uint32]$chunk.Length, [ref]$written, [IntPtr]::Zero)
        }
        $sw.Stop()
        if ($AltScreen) { Write-Sink "${esc}[?1049l" }
        $burst += [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        Start-Sleep -Milliseconds 400

        Out-Line "  rep $rep/$Reps : streamed $($streamed[-1]) ms   burst $($burst[-1]) ms"
    }

    $logBytes = (Get-LogSize $script:Inv.HcTabsLog) - $logStart
    $cpuDelta = Get-CpuDelta $cpuBefore (Get-ClientCpuSnapshot)
    $clientCpu = $cpuDelta.Total
    $medianStreamed = Get-Median $streamed
    $medianBurst = Get-Median $burst
    $mbPerSec = if ($medianBurst -gt 0) { [Math]::Round(($bytes / 1MB) / ($medianBurst / 1000), 2) } else { 0 }

    Out-Line "  medianas: streamed ${medianStreamed} ms   burst ${medianBurst} ms   $mbPerSec MB/s   log +$logBytes bytes"

    return [pscustomobject]@{
        Lines            = $Lines
        Chars            = $bytes
        BuildMs          = $buildMs
        StreamedMs       = $streamed
        BurstMs          = $burst
        MedianStreamedMs = $medianStreamed
        MedianBurstMs    = $medianBurst
        MbPerSec         = $mbPerSec
        AltScreen        = [bool]$AltScreen
        ClientCpuSecs    = $clientCpu
        ClientCpuByProc  = $cpuDelta.Deltas
        LogBytesDelta    = $logBytes
    }
}

# ---------------------------------------------------------------------------
# W2 - realistic agent TUI stream: one synchronized-output frame (2026h..2026l)
#      every FrameSleepMs, with a cadence tight enough that the excess over the
#      theoretical floor is the client's own cost.
# ---------------------------------------------------------------------------

function Invoke-W2 {
    $theoretical = $Frames * $FrameSleepMs
    Out-Line ''
    Out-Line "${esc}[1mW2${esc}[0m - $Frames frames TUI sincronizados cada $FrameSleepMs ms (piso teorico $theoretical ms)"

    $frameText = [string[]]::new($Frames)
    for ($i = 1; $i -le $Frames; $i++) {
        $sb = [System.Text.StringBuilder]::new(4096)
        [void]$sb.Append("${esc}[?2026h${esc}[2;1H${esc}[1;35m* Gentle Shell Bench Frame $i/$Frames${esc}[0m${esc}[K`r`n")
        for ($r = 1; $r -le $FrameRows; $r++) {
            [void]$sb.Append("| Row $r `t| Status: working ($($i * $r)) `t| ${esc}[32mok Task $r completed${esc}[0m${esc}[K`r`n")
        }
        [void]$sb.Append("${esc}[?2026l")
        $frameText[$i - 1] = $sb.ToString()
    }

    $totals = @()
    $writeMedians = @()
    $writeMaxes = @()
    $logStart = Get-LogSize $script:Inv.HcTabsLog
    $cpuBefore = Get-ClientCpuSnapshot

    for ($rep = 1; $rep -le $Reps; $rep++) {
        $durations = [double[]]::new($Frames)
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        for ($i = 0; $i -lt $Frames; $i++) {
            $frameWatch = [System.Diagnostics.Stopwatch]::StartNew()
            $written = [uint32]0
            [void][Bench.K32]::WriteConsoleW($script:Sink, $frameText[$i], [uint32]$frameText[$i].Length, [ref]$written, [IntPtr]::Zero)
            $frameWatch.Stop()
            $durations[$i] = $frameWatch.Elapsed.TotalMilliseconds
            Wait-Accurate $sw (($i + 1) * $FrameSleepMs)
        }
        $sw.Stop()

        $total = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        $totals += $total
        $writeMedians += [Math]::Round((Get-Median $durations), 2)
        $writeMaxes += [Math]::Round((($durations | Measure-Object -Maximum).Maximum), 2)
        Out-Line "  rep $rep/$Reps : total $total ms   write med $($writeMedians[-1]) ms   max $($writeMaxes[-1]) ms"
        Start-Sleep -Milliseconds 500
    }

    $medianTotal = Get-Median $totals
    $overhead = if ($theoretical -gt 0) { [Math]::Round((($medianTotal - $theoretical) / $theoretical) * 100, 1) } else { 0 }
    $logBytes = (Get-LogSize $script:Inv.HcTabsLog) - $logStart
    $cpuDelta = Get-CpuDelta $cpuBefore (Get-ClientCpuSnapshot)
    $clientCpu = $cpuDelta.Total

    Out-Line "  mediana: $medianTotal ms   overhead $overhead% sobre el piso   log +$logBytes bytes"

    return [pscustomobject]@{
        Frames           = $Frames
        FrameRows        = $FrameRows
        FrameSleepMs     = $FrameSleepMs
        TheoreticalMs    = $theoretical
        TotalsMs         = $totals
        MedianTotalMs    = $medianTotal
        OverheadPct      = $overhead
        WriteMedianMs    = (Get-Median $writeMedians)
        WriteMaxMs       = (($writeMaxes | Measure-Object -Maximum).Maximum)
        ClientCpuSecs    = $clientCpu
        ClientCpuByProc  = $cpuDelta.Deltas
        LogBytesDelta    = $logBytes
    }
}

# ---------------------------------------------------------------------------
# W4 - footprint: RAM of the client tree, idle CPU of the client tree.  The
#      core is shared by both clients, so it is reported apart and never added.
# ---------------------------------------------------------------------------

function Invoke-W4 {
    Out-Line ''
    Out-Line "${esc}[1mW4${esc}[0m - huella: RAM del cliente y CPU en idle ($IdleSeconds s de muestreo)"

    $before = Get-ProcessTree -Roots $RootsFor[$Sut]
    $ram = Get-RamTotal $before
    $cpuStart = Get-CpuTotal $before
    $paneStatus = try { (& hc get $script:Inv.TerminalId 2>$null | ConvertFrom-Json).status.state } catch { 'desconocido' }

    $idleWatch = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $IdleSeconds
    $idleWatch.Stop()
    $windowSeconds = [Math]::Max(0.001, $idleWatch.Elapsed.TotalSeconds)

    $after = Get-ProcessTree -Roots $RootsFor[$Sut]
    $cpuDelta = [Math]::Max(0, (Get-CpuTotal $after) - $cpuStart)
    $cores = [Environment]::ProcessorCount
    $pctOneCore = [Math]::Round(($cpuDelta / $windowSeconds) * 100, 2)
    $pctMachine = [Math]::Round($pctOneCore / $cores, 2)
    $core = Get-ProcessTree -Roots @('hc.exe') -NoDescendants

    # Attribute the idle cost per process: a live agent TUI animating in the
    # pane keeps the stream warm, and that shows up here.
    $attribution = @()
    foreach ($proc in $after) {
        $was = $before | Where-Object { $_.Id -eq $proc.Id } | Select-Object -First 1
        $delta = if ($was) { [Math]::Max(0, $proc.CpuSecs - $was.CpuSecs) } else { 0 }
        $attribution += [pscustomobject]@{
            Name      = $proc.Name
            Id        = $proc.Id
            RamMb     = $proc.RamMb
            CpuDeltaS = [Math]::Round($delta, 3)
        }
    }
    $idleNote = if ($paneStatus -eq 'working') {
        'La TUI del agente estaba animando en el pane: parte de este CPU es render de esa animacion, no idle puro.'
    } else { '' }

    $names = ($attribution | ForEach-Object { "$($_.Name)#$($_.Id)=$($_.RamMb)MB" }) -join '  '
    Out-Line "  cliente : $ram MB   ( $names )"
    Out-Line "  cpu idle: $pctOneCore % de 1 core   ($pctMachine % de $cores cores en $([Math]::Round($windowSeconds,1)) s, pane=$paneStatus)"
    foreach ($proc in ($attribution | Sort-Object CpuDeltaS -Descending)) {
        if ($proc.CpuDeltaS -gt 0) { Out-Line "      $($proc.Name)#$($proc.Id)  +$($proc.CpuDeltaS) s" }
    }
    if ($idleNote) { Out-Line "${esc}[33m      $idleNote${esc}[0m" }
    Out-Line "  hc core : $(Get-RamTotal $core) MB (compartido por los dos SUT, no entra en la comparacion)"

    return [pscustomobject]@{
        ClientRamMb    = $ram
        ClientIdlePct  = $pctOneCore
        MachineIdlePct = $pctMachine
        Cores          = $cores
        IdleSeconds    = [Math]::Round($windowSeconds, 2)
        PaneStatus     = $paneStatus
        IdleNote       = $idleNote
        CoreRamMb      = Get-RamTotal $core
        Processes      = $attribution
        CoreProcesses  = $core
    }
}

# ---------------------------------------------------------------------------
# W3 - scrollback and tab switching are perceived, not sampled: the script only
#      fills the history and prints the checklist to follow with your own eyes.
# ---------------------------------------------------------------------------

function Invoke-W3Setup {
    Out-Line ''
    Out-Line "${esc}[1mW3${esc}[0m - preparando 5200 lineas de historial para el test manual"
    $sb = [System.Text.StringBuilder]::new(5200 * 70)
    for ($i = 1; $i -le 5200; $i++) { [void]$sb.Append("scrollback line $i - the quick brown fox jumps over the lazy dog`r`n") }
    Write-Sink $sb.ToString()
    Out-Line ''
    Out-Line "${esc}[33m  Checklist W3 (a ojo):${esc}[0m"
    Out-Line '    1. Rueda arriba/abajo 5 s continuos: sin tearing ni freezing.'
    Out-Line '    2. Dejar el scroll en [+300 lines] (Shift+PageUp x20).'
    Out-Line '    3. Ctrl+Tab x10 recorriendo las 5 tabs y volviendo.'
    Out-Line '       -> first_paint de cada tab < 50 ms, sin pantalla negra.'
    Out-Line '       -> al volver a la tab scrolleada, recupera [+300 lines] sin salto.'
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

function Write-Report($Result) {
    Out-Line ''
    Out-Line "${esc}[1m===== BENCH $($Result.SutLabel) ($($Result.Sut)) =====${esc}[0m"
    foreach ($warning in $Result.Invariants.Warnings) { Out-Line "${esc}[33m  AVISO: $warning${esc}[0m" }
    Out-Line "  pane            $($Result.Invariants.PaneCols)x$($Result.Invariants.PaneRows) (buffer $($Result.Invariants.BufferRows))  terminal $($Result.Invariants.TerminalId)  pid $($Result.Invariants.PanePid)"
    Out-Line "  W1 streamed     $(($Result.W1.StreamedMs) -join ' / ') ms   mediana $($Result.W1.MedianStreamedMs) ms"
    Out-Line "  W1 burst        $(($Result.W1.BurstMs) -join ' / ') ms   mediana $($Result.W1.MedianBurstMs) ms   $($Result.W1.MbPerSec) MB/s"
    Out-Line "  W2 total        $(($Result.W2.TotalsMs) -join ' / ') ms   mediana $($Result.W2.MedianTotalMs) ms   overhead $($Result.W2.OverheadPct)%"
    Out-Line "  W2 write        mediana $($Result.W2.WriteMedianMs) ms   max $($Result.W2.WriteMaxMs) ms"
    Out-Line "  cpu cliente     W1 $($Result.W1.ClientCpuSecs) s   W2 $($Result.W2.ClientCpuSecs) s"
    Out-Line "  W4 RAM / idle   $($Result.W4.ClientRamMb) MB   $($Result.W4.ClientIdlePct) % de 1 core"
    Out-Line "  guardado        $($Result.File)"
    Out-Line ''
}

function Read-Run([string] $SutName) {
    if (-not (Test-Path -LiteralPath $OutDir)) { return $null }
    $file = Get-ChildItem -LiteralPath $OutDir -Filter "$SutName-*.json" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $file) { return $null }
    return (Get-Content -LiteralPath $file.FullName -Raw | ConvertFrom-Json)
}

function Show-Compare {
    $a = Read-Run 'A'
    $b = Read-Run 'B'
    if (-not $a -or -not $b) {
        Out-Line "${esc}[31mFalta una corrida: A=$(if ($a) { 'ok' } else { 'ausente' })  B=$(if ($b) { 'ok' } else { 'ausente' }).${esc}[0m"
        Out-Line '  Corre -Sut A dentro de Alacritty+hc-tabs y -Sut B dentro de herdr-app.'
        return
    }

    $d1 = if ($b.W1.MedianBurstMs -gt 0) { [Math]::Round((($a.W1.MedianBurstMs - $b.W1.MedianBurstMs) / $b.W1.MedianBurstMs) * 100, 1) } else { 0 }
    $d2 = if ($b.W2.MedianTotalMs -gt 0) { [Math]::Round((($a.W2.MedianTotalMs - $b.W2.MedianTotalMs) / $b.W2.MedianTotalMs) * 100, 1) } else { 0 }

    $w1Verdict = if ($a.W1.MedianBurstMs -le $b.W1.MedianBurstMs * 1.15) { 'A gana/empata (<15%)' }
    elseif ($a.W1.MedianBurstMs -gt $b.W1.MedianBurstMs * 2) { 'ConPTY#2 limita (>2x)' }
    else { 'zona gris (15%-2x)' }

    $w2Verdict = if ($a.W2.MedianTotalMs -le $a.W2.TheoreticalMs * 1.125) { 'A sigue el piso (<12.5%)' }
    elseif ($a.W2.MedianTotalMs -le $a.W2.TheoreticalMs * 1.5) { 'A con overhead visible' }
    else { 'A no sigue el ritmo' }

    $w4Verdict = if ($a.W4.ClientRamMb -lt $b.W4.ClientRamMb -and $a.W4.ClientIdlePct -lt 1) { 'A mas liviano + 0% idle' }
    elseif ($a.W4.ClientIdlePct -ge 1) { 'CPU idle > 1%' }
    else { 'herdr-app usa menos RAM' }

    $rows = @(
        [pscustomobject]@{ Metric = 'W1 burst (mediana)'; A = $a.W1.MedianBurstMs; B = $b.W1.MedianBurstMs; Unit = 'ms'; Verdict = $w1Verdict }
        [pscustomobject]@{ Metric = 'W1 delta vs B'; A = $d1; B = 0; Unit = '%'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W1 throughput'; A = $a.W1.MbPerSec; B = $b.W1.MbPerSec; Unit = 'MB/s'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W1 streamed (mediana)'; A = $a.W1.MedianStreamedMs; B = $b.W1.MedianStreamedMs; Unit = 'ms'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W2 total (mediana)'; A = $a.W2.MedianTotalMs; B = $b.W2.MedianTotalMs; Unit = 'ms'; Verdict = $w2Verdict }
        [pscustomobject]@{ Metric = 'W2 delta vs B'; A = $d2; B = 0; Unit = '%'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W2 overhead sobre piso'; A = $a.W2.OverheadPct; B = $b.W2.OverheadPct; Unit = '%'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W2 write max'; A = $a.W2.WriteMaxMs; B = $b.W2.WriteMaxMs; Unit = 'ms'; Verdict = '' }
        [pscustomobject]@{ Metric = 'CPU cliente W1'; A = $a.W1.ClientCpuSecs; B = $b.W1.ClientCpuSecs; Unit = 's'; Verdict = '' }
        [pscustomobject]@{ Metric = 'W4 RAM cliente'; A = $a.W4.ClientRamMb; B = $b.W4.ClientRamMb; Unit = 'MB'; Verdict = $w4Verdict }
        [pscustomobject]@{ Metric = 'W4 CPU idle (1 core)'; A = $a.W4.ClientIdlePct; B = $b.W4.ClientIdlePct; Unit = '%'; Verdict = '' }
    )

    Out-Line ''
    Out-Line "${esc}[1m===== A: $($a.Invariants.SutLabel)   vs   B: $($b.Invariants.SutLabel) =====${esc}[0m"
    Out-Line ('{0,-24} {1,10} {2,10} {3,7}  {4}' -f 'Metrica', 'SUT A', 'SUT B', 'Unidad', 'Veredicto')
    foreach ($row in $rows) {
        Out-Line ('{0,-24} {1,10} {2,10} {3,7}  {4}' -f $row.Metric, $row.A, $row.B, $row.Unit, $row.Verdict)
    }
    Out-Line ''
    Out-Line "  pane A: $($a.Invariants.PaneCols)x$($a.Invariants.PaneRows)   pane B: $($b.Invariants.PaneCols)x$($b.Invariants.PaneRows)"
    if ($a.Invariants.PaneCols -ne $b.Invariants.PaneCols -or $a.Invariants.PaneRows -ne $b.Invariants.PaneRows) {
        Out-Line "${esc}[33m  AVISO: la geometria no coincide. Iguala las ventanas maximizadas antes de creerle al delta.${esc}[0m"
    }
    $logTaint = @($a.W1.LogBytesDelta, $a.W2.LogBytesDelta, $b.W1.LogBytesDelta, $b.W2.LogBytesDelta) | Measure-Object -Maximum
    if ($logTaint.Maximum -gt 0) {
        Out-Line "${esc}[33m  AVISO: alguna corrida escribio log (max +$($logTaint.Maximum) bytes): repetila con HC_TABS_LOG sin definir.${esc}[0m"
    }
    Out-Line ''
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

Initialize-Sink

try {
    if ($Compare) {
        Show-Compare
        # The pane console is not where an agent shell can read the verdict.
        if ([Console]::IsOutputRedirected) { $script:OutLog | Write-Output }
        return
    }

    if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Path $OutDir -Force | Out-Null }

    $started = Get-Date
    $inv = Get-Invariants
    $script:Inv = $inv

    Out-Line ''
    Out-Line "${esc}[1m##### BENCH SUT $Sut = $($Labels[$Sut]) #####${esc}[0m"
    Out-Line "  pane $($inv.PaneCols)x$($inv.PaneRows)  terminal $($inv.TerminalId)  pid $($inv.PanePid) via $($inv.PaneResolvedBy)  reps $Reps  $($started.ToString('HH:mm:ss'))"
    foreach ($warning in $inv.Warnings) { Out-Line "${esc}[33m  AVISO: $warning${esc}[0m" }

    $w1 = if ($Only -in @('All', 'W1')) { Invoke-W1 } else { $null }
    $w2 = if ($Only -in @('All', 'W2')) { Invoke-W2 } else { $null }
    $w4 = if ($Only -in @('All', 'W4')) { Invoke-W4 } else { $null }
    if ($Scroll -and $Only -eq 'All') { Invoke-W3Setup }

    # Internal client timings, dumped by the client itself (HC_TABS_BENCH).
    $clientLatency = if ($ClientBench -and (Test-Path -LiteralPath $ClientBench)) {
        (Get-Content -LiteralPath $ClientBench -Raw).Trim()
    } else { $null }
    if ($clientLatency) {
        Out-Line ''
        Out-Line "${esc}[1mCliente interno${esc}[0m - $($clientLatency -replace "`n", ' | ')"
    }

    $result = [pscustomobject]@{
        Sut        = $Sut
        SutLabel   = $Labels[$Sut]
        StartedAt  = $started.ToString('o')
        FinishedAt = (Get-Date).ToString('o')
        Host       = [pscustomobject]@{
            Os    = [System.Environment]::OSVersion.VersionString
            Cpu   = (Get-CimInstance Win32_Processor).Name
            Cores = [Environment]::ProcessorCount
            Pwsh  = $PSVersionTable.PSVersion.ToString()
        }
        Invariants    = $inv
        ClientLatency = $clientLatency
        W1         = $w1
        W2         = $w2
        W4         = $w4
    }

    $file = Join-Path $OutDir "$Sut-$($started.ToString('yyyyMMdd-HHmmss')).json"
    $result | Add-Member -NotePropertyName File -NotePropertyValue $file
    $result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $file -Encoding utf8

    Write-Report $result
    Out-Line "Siguiente: corre -Sut $(if ($Sut -eq 'A') { 'B dentro de herdr-app' } else { 'A dentro de Alacritty+hc-tabs' }), y despues -Compare."

    if ([Console]::IsOutputRedirected) {
        [pscustomobject]@{
            sut           = $Sut
            pane          = "$($inv.PaneCols)x$($inv.PaneRows)"
            w1_streamed   = $w1.MedianStreamedMs
            w1_burst      = $w1.MedianBurstMs
            w1_mb_s       = $w1.MbPerSec
            w2_total      = $w2.MedianTotalMs
            w2_overhead   = $w2.OverheadPct
            w2_write_max  = $w2.WriteMaxMs
            cpu_w1        = $w1.ClientCpuSecs
            cpu_w2        = $w2.ClientCpuSecs
            w4_ram_mb     = $w4.ClientRamMb
            w4_idle_pct   = $w4.ClientIdlePct
            log_w1        = $w1.LogBytesDelta
            log_w2        = $w2.LogBytesDelta
            warnings      = ($inv.Warnings -join ' | ')
            file          = $file
        } | ConvertTo-Json -Compress
    }
}
finally {
    Close-Sink
}
