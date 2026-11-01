# Render assets/icon.svg into assets/icon.ico and assets/icon.png.
#
# The SVG is the single source of truth for the app icon. Windows needs a
# multi-size .ico (plus the .rc resource that build.rs compiles into the exe),
# so this script rasterizes the SVG at each size and packs the PNGs into an
# ICONDIR. macOS uses scripts/make-icon.sh to build assets/AppIcon.icns.
#
# Requires one SVG rasterizer on PATH:
#   * Inkscape (preferred: renders SVG exactly)
#   * ImageMagick 7 (`magick`)
#
# Usage:
#   .\scripts\make-icon.ps1

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$SvgPath = Join-Path $Root "assets\icon.svg"
$IconPath = Join-Path $Root "assets\icon.ico"
$PreviewPath = Join-Path $Root "assets\icon.png"
$Sizes = @(16, 20, 24, 32, 40, 48, 64, 128, 256)

if (-not (Test-Path $SvgPath)) {
    throw "Missing $SvgPath"
}

$HasInkscape = $null -ne (Get-Command inkscape -ErrorAction SilentlyContinue)
$HasMagick = $null -ne (Get-Command magick -ErrorAction SilentlyContinue)
if (-not $HasInkscape -and -not $HasMagick) {
    throw "No SVG rasterizer found. Install Inkscape or ImageMagick 7 and put it on PATH."
}

function Render-Png([int]$Size, [string]$Path) {
    if ($HasInkscape) {
        & inkscape $SvgPath --export-type=png --export-filename=$Path --export-width=$Size --export-height=$Size | Out-Null
    } else {
        & magick -background none -density 2400 $SvgPath -resize "${Size}x${Size}" $Path
    }
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $Path)) {
        throw "Failed to render the ${Size}px icon"
    }
}

$temp = Join-Path $env:TEMP ("picviewer-icon-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $temp | Out-Null

try {
    $entries = @()
    foreach ($size in $Sizes) {
        $file = Join-Path $temp "icon-$size.png"
        Render-Png $size $file
        $entries += [pscustomobject]@{ Size = $size; Path = $file; Bytes = [System.IO.File]::ReadAllBytes($file) }
    }

    # A single PNG keeps the artwork available for docs and future .icns builds.
    Copy-Item (Join-Path $temp "icon-256.png") $PreviewPath -Force

    # ICONDIR + ICONDIRENTRY records, each icon stored as embedded PNG (Vista+).
    $stream = [System.IO.MemoryStream]::new()
    $writer = [System.IO.BinaryWriter]::new($stream)
    $writer.Write([UInt16]0)
    $writer.Write([UInt16]1)
    $writer.Write([UInt16]$entries.Count)

    $offset = 6 + (16 * $entries.Count)
    foreach ($entry in $entries) {
        $dimension = if ($entry.Size -ge 256) { 0 } else { $entry.Size }
        $writer.Write([byte]$dimension)
        $writer.Write([byte]$dimension)
        $writer.Write([byte]0)
        $writer.Write([byte]0)
        $writer.Write([UInt16]1)
        $writer.Write([UInt16]32)
        $writer.Write([UInt32]$entry.Bytes.Length)
        $writer.Write([UInt32]$offset)
        $offset += $entry.Bytes.Length
    }
    foreach ($entry in $entries) {
        $writer.Write($entry.Bytes)
    }
    $writer.Flush()
    [System.IO.File]::WriteAllBytes($IconPath, $stream.ToArray())
    $writer.Dispose()
    $stream.Dispose()

    $sizeKb = [math]::Round((Get-Item $IconPath).Length / 1KB, 1)
    Write-Host "Wrote $IconPath ($sizeKb KB, $($Sizes -join '/'))"
    Write-Host "Wrote $PreviewPath (256 px preview)"
} finally {
    Remove-Item -Recurse -Force $temp
}
