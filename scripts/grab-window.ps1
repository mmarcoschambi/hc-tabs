#Requires -Version 7
#
# Grab one visible window to a PNG, for bench evidence (flicker, tearing, tab
# switching) instead of a verbal description.
#
#   pwsh -File scripts\grab-window.ps1 -Process herdr-app
#   pwsh -File scripts\grab-window.ps1 -Process alacritty -Path C:\temp\a.png
#
# PrintWindow is tried first (it works with an occluded window), and the screen
# is copied instead when the result comes back blank, which is the usual answer
# for GPU-composited surfaces.  The window is maximized and brought to the
# front before the copy: pixels from an occluded window are worthless.
#
param(
    [Parameter(Mandatory)] [string] $Process,
    [string] $Path = (Join-Path $PSScriptRoot 'bench-results\window.png'),
    [switch] $NoFront,
    [switch] $NoMaximize
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

if (-not ('Grab.W' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace Grab {
    public static class W {
        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool GetWindowRect(IntPtr h, out RECT r);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool SetForegroundWindow(IntPtr h);

        [DllImport("user32.dll", SetLastError = true)]
        public static extern bool ShowWindow(IntPtr h, int cmd);

        [StructLayout(LayoutKind.Sequential)]
        public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    }
}
'@
}

function Test-Blank([System.Drawing.Bitmap] $Bitmap) {
    $samples = 0
    $dark = 0
    for ($x = 5; $x -lt $Bitmap.Width; $x += [Math]::Max(1, [int]($Bitmap.Width / 12))) {
        for ($y = 5; $y -lt $Bitmap.Height; $y += [Math]::Max(1, [int]($Bitmap.Height / 12))) {
            $c = $Bitmap.GetPixel($x, $y)
            $samples++
            if ($c.R -lt 8 -and $c.G -lt 8 -and $c.B -lt 8) { $dark++ }
        }
    }
    return ($samples -gt 0 -and $dark -eq $samples)
}

$target = Get-Process -Name $Process -ErrorAction SilentlyContinue |
    Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $target) { throw "No encontre una ventana visible para '$Process'." }

$hwnd = $target.MainWindowHandle
if (-not $NoMaximize) { [void][Grab.W]::ShowWindow($hwnd, 3) }
if (-not $NoFront) {
    [void][Grab.W]::SetForegroundWindow($hwnd)
    Start-Sleep -Milliseconds 400
}

$rect = [Grab.W+RECT]::new()
[void][Grab.W]::GetWindowRect($hwnd, [ref]$rect)
$width = $rect.Right - $rect.Left
$height = $rect.Bottom - $rect.Top
if ($width -le 0 -or $height -le 0) { throw "Ventana sin tamaño util ($width x $height)." }

$bitmap = [System.Drawing.Bitmap]::new($width, $height)
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$hdc = $graphics.GetHdc()
[void][Grab.W]::PrintWindow($hwnd, $hdc, 2)
$graphics.ReleaseHdc($hdc)
$graphics.Dispose()

$mode = 'PrintWindow'
if (Test-Blank $bitmap) {
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bitmap.Size)
    $graphics.Dispose()
    $mode = 'CopyFromScreen'
}

$dir = Split-Path -Parent $Path
if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
$bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
$bitmap.Dispose()

[pscustomobject]@{
    process = $Process
    hwnd    = $hwnd
    width   = $width
    height  = $height
    mode    = $mode
    path    = $Path
} | ConvertTo-Json -Compress
