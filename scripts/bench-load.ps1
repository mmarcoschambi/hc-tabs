#Requires -Version 7
#
# Producer for the tab-scaling bench: fill the scrollback of a pane, then keep
# writing at a steady rate so the client has a live stream to ignore.
#
#   pwsh -File scripts\bench-load.ps1 -Lines 5000 -Loop
#
param(
    [int] $Lines = 5000,
    [int] $SleepMs = 5,
    [switch] $Loop
)

for ($i = 1; $i -le $Lines; $i++) {
    [Console]::Out.Write("load line $i - filler for the scrollback scaling test`r`n")
}
[Console]::Out.Flush()

if ($Loop) {
    $n = $Lines
    while ($true) {
        $n++
        [Console]::Out.Write("load line $n - filler for the scrollback scaling test`r`n")
        [Console]::Out.Flush()
        Start-Sleep -Milliseconds $SleepMs
    }
}
