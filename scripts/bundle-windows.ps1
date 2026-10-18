# Build a Windows distribution folder.
#
# Usage:
#   ./scripts/bundle-windows.ps1
#
# Produces dist\picViewerApp-<version>-windows-<arch>\ with the exe and icon.

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$Version = (Select-String -Path "src\theme.rs" -Pattern 'pub const APP_VERSION: &str = "(.*)";').Matches.Groups[1].Value
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x86_64" }
$Stage = "dist\picViewerApp-$Version-windows-$Arch"

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Path $Stage | Out-Null

Copy-Item "target\release\picViewerApp.exe" $Stage
Copy-Item "assets\AppIcon.icns" $Stage

# Compress the folder for distribution.
$Zip = "$Stage.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Stage -DestinationPath $Zip

Write-Host "Bundled $Stage"
Write-Host "Zip     $Zip"
