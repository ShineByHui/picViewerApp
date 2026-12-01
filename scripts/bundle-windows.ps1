# Build a Windows distribution folder.
#
# Usage:
#   ./scripts/bundle-windows.ps1
#
# Produces dist\picViewerApp-<version>-windows-<arch>\ containing the versioned
# executable and the app icon.

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$Version = (Select-String -Path "Cargo.toml" -Pattern '^version = "(.*)"').Matches.Groups[1].Value
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x86_64" }
$Stage = "dist\picViewerApp-$Version-windows-$Arch"
$ExeName = "picViewerApp-$Version.exe"

cargo build --release --offline
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Path $Stage | Out-Null

# Cargo always emits target\release\picViewerApp.exe (the [[bin]] name is fixed),
# so the version is attached when staging, not at build time. The icon itself is
# compiled into the exe by build.rs (assets/app.rc + assets/icon.ico).
Copy-Item "target\release\picViewerApp.exe" (Join-Path $Stage $ExeName)
Copy-Item "assets\icon.ico" $Stage

# Compress the folder for distribution.
$Zip = "$Stage.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Stage -DestinationPath $Zip

Write-Host "Bundled $Stage"
Write-Host "Exe     $(Join-Path $Stage $ExeName)"
Write-Host "Zip     $Zip"
