# Render assets/icon.svg into assets/icon.ico.
#
# The artwork is authored as SVG; Windows needs a multi-size .ico (and an .rc
# resource for the exe icon). This script reproduces the SVG geometry with GDI+
# so the icon can be regenerated on any Windows box without extra tooling.
#
# Usage:
#   .\scripts\make-icon.ps1

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $Root

$IconPath = Join-Path $Root "assets\icon.ico"
$PreviewPath = Join-Path $Root "assets\icon.png"
$Sizes = @(16, 20, 24, 32, 40, 48, 64, 128, 256)
$Basis = 1024.0

function New-RoundedPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $path = [System.Drawing.Drawing2D.GraphicsPath]::new()
    $d = 2 * $r
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function New-Brush([string]$from, [string]$to, [double]$x1, [double]$y1, [double]$x2, [double]$y2) {
    return [System.Drawing.Drawing2D.LinearGradientBrush]::new(
        [System.Drawing.PointF]::new([float]$x1, [float]$y1),
        [System.Drawing.PointF]::new([float]$x2, [float]$y2),
        [System.Drawing.ColorTranslator]::FromHtml($from),
        [System.Drawing.ColorTranslator]::FromHtml($to))
}

function Render-Icon([int]$Size, [string]$Path) {
    $supersample = 4
    $px = $Size * $supersample
    $scale = $px / $Basis

    $canvas = [System.Drawing.Bitmap]::new($px, $px, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($canvas)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    # Rounded shell, matching the SVG clip path.
    $shell = New-RoundedPath 0 0 $px $px (224 * $scale)
    $g.SetClip($shell)
    $g.FillPath((New-Brush "#353A43" "#141519" 0 0 $px $px), $shell)

    # Sun.
    $sunR = 92 * $scale
    $sunBrush = New-Brush "#FFDE9B" "#FFA726" 0 ((330 - 92) * $scale) 0 ((330 + 92) * $scale)
    $g.FillEllipse($sunBrush,
        [System.Drawing.RectangleF]::new((700 * $scale) - $sunR, (330 * $scale) - $sunR, 2 * $sunR, 2 * $sunR))

    # Ridges, back to front.
    $far = [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new(40 * $scale, 1024 * $scale),
        [System.Drawing.PointF]::new(392 * $scale, 452 * $scale),
        [System.Drawing.PointF]::new(744 * $scale, 1024 * $scale))
    $g.FillPolygon((New-Brush "#3F8794" "#275864" 0 (452 * $scale) 0 (1024 * $scale)), $far)

    $near = [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new(296 * $scale, 1024 * $scale),
        [System.Drawing.PointF]::new(612 * $scale, 596 * $scale),
        [System.Drawing.PointF]::new(928 * $scale, 1024 * $scale))
    $g.FillPolygon((New-Brush "#7BDCC7" "#37A093" 0 (596 * $scale) 0 (1024 * $scale)), $near)

    $g.ResetClip()

    # Hairline highlight along the rounded edge.
    $inset = 6 * $scale
    $edge = New-RoundedPath $inset $inset ($px - 2 * $inset) ($px - 2 * $inset) (218 * $scale)
    $pen = [System.Drawing.Pen]::new([System.Drawing.Color]::FromArgb(26, 255, 255, 255), [float](12 * $scale))
    $g.DrawPath($pen, $edge)

    if ($Size -eq $px) {
        $canvas.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } else {
        $small = [System.Drawing.Bitmap]::new($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $scaled = [System.Drawing.Graphics]::FromImage($small)
        $scaled.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $scaled.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $scaled.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $scaled.Clear([System.Drawing.Color]::Transparent)
        $scaled.DrawImage($canvas, [System.Drawing.Rectangle]::new(0, 0, $Size, $Size))
        $scaled.Dispose()
        $small.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
        $small.Dispose()
    }

    $pen.Dispose()
    $edge.Dispose()
    $shell.Dispose()
    $g.Dispose()
    $canvas.Dispose()
}

$temp = Join-Path $env:TEMP ("picviewer-icon-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $temp | Out-Null

$entries = @()
foreach ($size in $Sizes) {
    $file = Join-Path $temp "icon-$size.png"
    Render-Icon $size $file
    $entries += [pscustomobject]@{ Size = $size; Path = $file; Bytes = [System.IO.File]::ReadAllBytes($file) }
}

# A single PNG keeps the artwork available for docs and future .icns builds.
Render-Icon 256 $PreviewPath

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

Remove-Item -Recurse -Force $temp

$sizeKb = [math]::Round((Get-Item $IconPath).Length / 1KB, 1)
Write-Host "Wrote $IconPath ($sizeKb KB, $($Sizes -join '/'))"
Write-Host "Wrote $PreviewPath (256 px preview)"
