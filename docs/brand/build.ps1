# Regenerates all the OxideEngine brand files with VectorCraft (vectorcraft-cli).
#   mark\   the monogram in every colour and background combination (SVG, PNG 512, .vectorcraft source)
#   icon\   app icon: PNG 256/512 and oxide.ico (16-256)
$ErrorActionPreference = 'Stop'
$vc = 'C:\Program Files\VectorCraft\vectorcraft-cli.exe'
$here = $PSScriptRoot
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-brand'
New-Item -ItemType Directory -Force $tmp, "$here\mark", "$here\icon" | Out-Null

. "$here\common.ps1"
$orange = $Brand.Orange; $black = $Brand.Black; $white = $Brand.White
# [name, mark colour, background]
$variants = @(
    @('orange', $orange, 'none'),
    @('black', $black, 'none'),
    @('white', $white, 'none'),
    @('orange-on-dark', $orange, 'icon'),
    @('white-on-dark', $white, 'icon'),
    @('orange-on-white', $orange, 'white'),
    @('black-on-white', $black, 'white'),
    @('orange-on-black', $orange, 'black'),
    @('white-on-black', $white, 'black')
)
foreach ($v in $variants) {
    $name = "oxide-mark-$($v[0])"
    & "$here\gen_logo.ps1" -Out "$tmp\$name.jsonl" -Color $v[1] -Bg $v[2]
    & $vc run --commands "$tmp\$name.jsonl" --export "$here\mark\$name.svg" --export "$here\mark\$name.png" --export "$here\mark\$name.vectorcraft" | Out-Null
    if ($LASTEXITCODE) { throw "VectorCraft did not generate $name" }
}

# Icon: the orange one on a rounded dark background, at every size.
$src = "$here\mark\oxide-mark-orange-on-dark.svg"
$icoSizes = 16, 24, 32, 48, 64, 128, 256
foreach ($z in $icoSizes + 512) {
    & $vc convert $src "$tmp\ico-$z.png" --ppi (72.0 * $z / 512) | Out-Null
}
Copy-Item "$tmp\ico-256.png" "$here\icon\oxide-icon-256.png"
Copy-Item "$tmp\ico-512.png" "$here\icon\oxide-icon-512.png"
# .ico with PNG entries, the format Windows accepts from Vista on.
$data = $icoSizes | ForEach-Object { , [IO.File]::ReadAllBytes("$tmp\ico-$_.png") }
$ms = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $ms
$w.Write([UInt16]0); $w.Write([UInt16]1); $w.Write([UInt16]$icoSizes.Count)
$off = 6 + 16 * $icoSizes.Count
for ($i = 0; $i -lt $icoSizes.Count; $i++) {
    $dim = if ($icoSizes[$i] -ge 256) { 0 } else { $icoSizes[$i] }
    $w.Write([byte]$dim); $w.Write([byte]$dim); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([UInt16]1); $w.Write([UInt16]32); $w.Write([UInt32]$data[$i].Length); $w.Write([UInt32]$off)
    $off += $data[$i].Length
}
foreach ($d in $data) { $w.Write($d) }
$w.Flush(); [IO.File]::WriteAllBytes("$here\icon\oxide.ico", $ms.ToArray())

# What the editor uses: the executable's icon and the mark of the title bar (128 px,
# drawn at 38 logical px: sharp up to 300%).
$assets = Join-Path $here '..\..\crates\oxide_editor\assets\brand'
New-Item -ItemType Directory -Force $assets | Out-Null
Copy-Item "$here\icon\oxide.ico" "$assets\oxide.ico"
& $vc convert "$here\mark\oxide-mark-orange.svg" "$assets\mark.png" --ppi (72.0 * 128 / 512) | Out-Null
# The wordmark for the editor's About window (on a dark background). The file is
# generated further down with the other wordmarks: it is copied at the end of the script.

# Logo with the wordmark, in three layouts and in every colour and background combination.
New-Item -ItemType Directory -Force "$here\wordmark" | Out-Null
# [name, mark colour, text colour, background]
$wordVariants = @(
    @('orange', $orange, $Brand.Ink, 'none'),        # for light backgrounds
    @('orange-light', $orange, $Brand.Paper, 'none'), # for dark backgrounds
    @('black', $black, $black, 'none'),
    @('white', $white, $white, 'none'),
    @('orange-on-dark', $orange, $Brand.Paper, 'dark'),
    @('orange-on-white', $orange, $Brand.Ink, 'white'),
    @('black-on-white', $black, $black, 'white'),
    @('orange-on-black', $orange, $white, 'black'),
    @('white-on-black', $white, $white, 'black')
)
foreach ($layout in 'horizontal', 'stacked', 'text') {
    foreach ($v in $wordVariants) {
        # The wordmark alone has no mark: variants that differ only by the mark are skipped.
        if ($layout -eq 'text' -and $v[0] -match '^orange-on-(white|black)$') { continue }
        $name = "oxide-$layout-$($v[0])" -replace '-text-orange', '-text'
        & "$here\gen_wordmark.ps1" -Out "$tmp\$name.jsonl" -Layout $layout -MarkColor $v[1] -TextColor $v[2] -Bg $v[3]
        & $vc run --commands "$tmp\$name.jsonl" --export "$here\wordmark\$name.svg" --export "$here\wordmark\$name.png" | Out-Null
        if ($LASTEXITCODE) { throw "VectorCraft did not generate $name" }
    }
}

# The light horizontal wordmark, for the editor's About window.
Copy-Item "$here\wordmark\oxide-horizontal-orange-light.png" (Join-Path $assets 'wordmark.png')
