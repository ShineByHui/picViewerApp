# Build the Windows installer (single .exe) with Inno Setup.
#
# Independent of scripts/bundle-windows.ps1: that one produces the portable
# folder + .zip, this one produces dist\picViewerApp-<version>-win64.exe.
#
# Usage:
#   .\scripts\bundle-windows-installer.ps1               # release build + installer
#   .\scripts\bundle-windows-installer.ps1 -SkipBuild    # reuse target\release\picViewerApp.exe
#   .\scripts\bundle-windows-installer.ps1 -IsccPath "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
#
# Requires Inno Setup 6.3+ (6.7.x tested; 7.x is source compatible):
#   winget install --id JRSoftware.InnoSetup -e -s winget
#   or https://jrsoftware.org/isdl.php
#
# The installer itself is described by scripts/picViewerApp.iss; everything
# script-side (paths, extension list) lives there.

param(
    [switch]$SkipBuild,
    [string]$IsccPath
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

function Find-Iscc {
    param([string]$Explicit)

    if ($Explicit) {
        if (Test-Path $Explicit) { return $Explicit }
        throw "ISCC.exe not found at $Explicit"
    }

    $candidates = @()
    if ($env:LOCALAPPDATA) {
        $candidates += (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 7\ISCC.exe")
        $candidates += (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    }
    if ($env:ProgramFiles) {
        $candidates += (Join-Path $env:ProgramFiles "Inno Setup 7\ISCC.exe")
        $candidates += (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 7\ISCC.exe")
        $candidates += (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe")
    }

    # Fall back to the uninstall keys, which cover custom install locations.
    $keys = @()
    foreach ($product in @("Inno Setup 7_is1", "Inno Setup 6_is1")) {
        foreach ($hive in @("HKLM:", "HKCU:")) {
            $keys += "$hive\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$product"
            $keys += "$hive\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$product"
        }
    }
    foreach ($key in $keys) {
        if (Test-Path $key) {
            $location = (Get-ItemProperty -Path $key -Name "InstallLocation" -ErrorAction SilentlyContinue).InstallLocation
            if ($location) { $candidates += (Join-Path $location "ISCC.exe") }
        }
    }

    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path $candidate)) { return $candidate }
    }

    $onPath = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }

    return $null
}

$Iscc = Find-Iscc -Explicit $IsccPath
if (-not $Iscc) {
    Write-Error "Inno Setup not found. Install it with 'winget install --id JRSoftware.InnoSetup -e -s winget' (or from https://jrsoftware.org/isdl.php) and re-run."
    exit 1
}
Write-Host "ISCC    $Iscc"

$Version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.*)"').Matches.Groups[1].Value
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x86_64" }
$InnoArch = if ($Arch -eq "arm64") { "winarm64" } else { "win64" }

if (-not $SkipBuild) {
    cargo build --release --offline
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}

if (-not (Test-Path "target\release\picViewerApp.exe")) {
    throw "target\release\picViewerApp.exe is missing; run without -SkipBuild"
}

# Stage the file set Inno Setup packs. The exe is deliberately NOT versioned:
# the Start Menu shortcut and the ProgID registry value must keep pointing at
# the same path across upgrades (the portable bundle does the opposite).
$Stage = "dist\installer-stage"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Path $Stage | Out-Null

Copy-Item "target\release\picViewerApp.exe" (Join-Path $Stage "picViewerApp.exe")
Copy-Item "LICENSE" $Stage
Copy-Item "THIRD_PARTY_NOTICES.md" $Stage

if (-not (Test-Path "dist")) { New-Item -ItemType Directory -Path "dist" | Out-Null }

# A stale installer from a previous run must not be mistaken for the new one.
$Setup = Join-Path $Root "dist\picViewerApp-$Version-$InnoArch.exe"
if (Test-Path $Setup) { Remove-Item -Force $Setup }

& $Iscc `
    "/DMyAppVersion=$Version" `
    "/DOutputDir=$Root\dist" `
    "/DMyArch=$InnoArch" `
    (Join-Path $Root "scripts\picViewerApp.iss")

if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {
    throw "ISCC failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path $Setup)) {
    throw "ISCC did not produce $Setup; read the compiler output above"
}

Write-Host ""
Write-Host "Setup   $Setup"
Write-Host "Staged  $Stage"
