#Requires -Version 7
#
# Switch tabs in a running hc-tabs window from an agent shell, without a UI
# driver, and prove which pane the client ended up attached to.
#
# The client logs `do_attach: addr=<pane>` on every switch (HC_TABS_LOG), so each
# key press is verified against the log instead of assumed: if the window did not
# have focus, no new attach line appears and the script stops.
#
#   pwsh -File scripts\bench-tab.ps1 -Until t36
#   pwsh -File scripts\bench-tab.ps1 -Times 3 -Prev
#
param(
    [string] $Process = 'alacritty',
    [int] $Times = 1,
    [int] $MaxPresses = 12,
    [string] $Until,
    [switch] $Prev,
    [string] $Log = (Join-Path $env:LOCALAPPDATA 'hc-tabs\hc-tabs.log')
)

$ErrorActionPreference = 'Stop'

if (-not ('TabKey.W' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace TabKey {
    public static class W {
        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool SetForegroundWindow(IntPtr h);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool ShowWindow(IntPtr h, int cmd);

        [DllImport("user32.dll")]
        public static extern void keybd_event(byte vk, byte scan, uint flags, IntPtr extra);

        [DllImport("user32.dll")]
        public static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        public static extern void SwitchToThisWindow(IntPtr h, bool alt_tab);
    }
}
'@
}

function Get-LastAttach {
    if (-not (Test-Path -LiteralPath $Log)) { return $null }
    $line = Get-Content -LiteralPath $Log -Tail 40 | Where-Object { $_ -match 'do_attach: addr=(\S+)' } | Select-Object -Last 1
    if (-not $line) { return $null }
    return ([regex]::Match($line, 'do_attach: addr=(\S+),').Groups[1].Value)
}

$target = Get-Process -Name $Process -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $target) { throw "No encontre una ventana visible para '$Process'." }

[void][TabKey.W]::ShowWindow($target.MainWindowHandle, 3)
[void][TabKey.W]::SetForegroundWindow($target.MainWindowHandle)
Start-Sleep -Milliseconds 300
if ([TabKey.W]::GetForegroundWindow() -ne $target.MainWindowHandle) {
    [TabKey.W]::SwitchToThisWindow($target.MainWindowHandle, $true)
    Start-Sleep -Milliseconds 500
}
# Never type into an unverified window: the keystrokes would land somewhere else.
if ([TabKey.W]::GetForegroundWindow() -ne $target.MainWindowHandle) {
    throw "No pude poner '$Process' en primer plano (foco en hwnd $([TabKey.W]::GetForegroundWindow())). No mando teclas a ciegas."
}
Write-Output "foco verificado en $Process (hwnd $($target.MainWindowHandle))" 

$VK_CONTROL = 0x11
$VK_SHIFT = 0x10
$VK_TAB = 0x09
$KEYUP = 0x0002

$presses = 0
$limit = if ($Until) { $MaxPresses } else { $Times }
while ($presses -lt $limit) {
    $before = Get-LastAttach
    if ($Prev) {
        [TabKey.W]::keybd_event($VK_CONTROL, 0, 0, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_SHIFT, 0, 0, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_TAB, 0, 0, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_TAB, 0, $KEYUP, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_SHIFT, 0, $KEYUP, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_CONTROL, 0, $KEYUP, [IntPtr]::Zero)
    } else {
        [TabKey.W]::keybd_event($VK_CONTROL, 0, 0, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_TAB, 0, 0, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_TAB, 0, $KEYUP, [IntPtr]::Zero)
        [TabKey.W]::keybd_event($VK_CONTROL, 0, $KEYUP, [IntPtr]::Zero)
    }
    $presses++
    Start-Sleep -Milliseconds 500

    $after = Get-LastAttach
    if ($after -eq $before) {
        throw "La tecla no llego al cliente (ultimo attach sigue en '$after'). Reviso el foco antes de seguir."
    }
    Write-Output "press $presses -> attached to $after"
    if ($Until -and $after -eq $Until) {
        Write-Output "OK: cliente renderizando $Until tras $presses pulsacion(es)."
        exit 0
    }
}

if ($Until) {
    throw "No llegue a '$Until' en $MaxPresses pulsaciones (ultimo: '$(Get-LastAttach)')."
}
