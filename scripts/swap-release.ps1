#Requires -Version 7
#
# Build the latest source and put it at target\release\hc-tabs.exe without closing
# the window that is running the previous build.
#
# `Copy-Item -Force` alone cannot do it: Windows opens a running image with
# FILE_SHARE_DELETE but not FILE_SHARE_WRITE, so writing over the file is denied
# while *renaming* it is allowed. The running process keeps executing from the
# renamed file (its image is already mapped), and the next launch picks up the
# new bytes. That is why the swap is: move the old image aside, then copy.
#
#   pwsh -File scripts\swap-release.ps1              # build to target\next, then swap
#   pwsh -File scripts\swap-release.ps1 -NoBuild     # swap what target\next already has
#   pwsh -File scripts\swap-release.ps1 -NoBuild -From target\pending\hc-tabs.exe
#
param(
    [switch] $NoBuild,
    [string] $From,
    [string] $TargetDir = 'target\next',
    [string] $Dest = 'target\release\hc-tabs.exe'
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not $NoBuild) {
        Write-Host "building release into $TargetDir ..."
        $env:CARGO_TARGET_DIR = Join-Path $root $TargetDir
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE); nothing was swapped" }
        Remove-Item Env:\CARGO_TARGET_DIR
    }

    if (-not $From) { $From = Join-Path $TargetDir 'release\hc-tabs.exe' }
    $source = Join-Path $root $From
    $dest = Join-Path $root $Dest
    if (-not (Test-Path $source)) { throw "no build at $source" }
    if (-not (Test-Path $dest)) { throw "no client binary at $dest to replace" }

    # Is the destination the image of a process that is still running?
    $locked = $false
    try {
        $handle = [System.IO.File]::Open($dest, 'Open', 'ReadWrite', 'None')
        $handle.Close()
    } catch {
        $locked = $true
    }

    if ($locked) {
        # A free name next to it: an earlier .old may still be someone's image.
        $backup = "$dest.old"
        for ($n = 1; Test-Path $backup; $n++) { $backup = "$dest.old$n" }
        Move-Item $dest $backup -Force
        Write-Host "running image moved to $(Split-Path -Leaf $backup); that window keeps working"
    } else {
        $backup = $null
    }

    Copy-Item $source $dest -Force
    Write-Host "swapped in $(Split-Path -Leaf $source) ($((Get-Item $dest).Length) bytes)"
    Write-Host "new launches use it; restart the client to run it in the window you have open now"
    if ($backup) { Write-Host "delete $(Split-Path -Leaf $backup) after that restart" }
} finally {
    Pop-Location
}
