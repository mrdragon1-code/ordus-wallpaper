# Genera assets/ordus.ico (cerchio con sfumatura angolare, 16-256 px, PNG incorporati).
# Uso: powershell -File assets/make-icon.ps1
Add-Type -AssemblyName System.Drawing

function New-IconPng([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $center = ($size - 1) / 2.0
    $radius = $size / 2.0 - $size / 32.0
    for ($y = 0; $y -lt $size; $y++) {
        for ($x = 0; $x -lt $size; $x++) {
            $dx = $x - $center; $dy = $y - $center
            $distance = [Math]::Sqrt($dx * $dx + $dy * $dy)
            $edge = [Math]::Max(0.0, [Math]::Min(1.0, ($radius + 0.5 - $distance)))
            if ($edge -le 0) { continue }
            $angle = [Math]::Atan2($dy, $dx)
            # Più chiaro verso il bordo, per dare volume.
            $shade = 0.75 + 0.25 * ($distance / $radius)
            $r = [int]((0.5 + 0.5 * [Math]::Cos($angle)) * 200 * $shade + 40)
            $g = [int]((0.5 + 0.5 * [Math]::Cos($angle + 2.1)) * 200 * $shade + 40)
            $b = [int]((0.5 + 0.5 * [Math]::Cos($angle + 4.2)) * 200 * $shade + 40)
            $bmp.SetPixel($x, $y, [System.Drawing.Color]::FromArgb([int]($edge * 255), [Math]::Min(255, $r), [Math]::Min(255, $g), [Math]::Min(255, $b)))
        }
    }
    $stream = New-Object System.IO.MemoryStream
    $bmp.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    return , $stream.ToArray()
}

$sizes = 16, 24, 32, 48, 64, 128, 256
$images = foreach ($s in $sizes) { , (New-IconPng $s) }

$out = New-Object System.IO.MemoryStream
$writer = New-Object System.IO.BinaryWriter $out
$writer.Write([uint16]0); $writer.Write([uint16]1); $writer.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $s = $sizes[$i]
    $dim = if ($s -ge 256) { 0 } else { $s }
    $writer.Write([byte]$dim); $writer.Write([byte]$dim); $writer.Write([byte]0); $writer.Write([byte]0)
    $writer.Write([uint16]1); $writer.Write([uint16]32)
    $writer.Write([uint32]$images[$i].Length); $writer.Write([uint32]$offset)
    $offset += $images[$i].Length
}
foreach ($img in $images) { $writer.Write($img) }
$writer.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $PSScriptRoot "ordus.ico"), $out.ToArray())
Write-Host "Creato assets/ordus.ico ($($out.Length) byte)"
