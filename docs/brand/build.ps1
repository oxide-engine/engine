# Rigenera tutti i file del marchio OxideEngine con VectorCraft (vectorcraft-cli).
#   mark\   il monogramma in ogni combinazione di colore e fondo (SVG, PNG 512, sorgente .vectorcraft)
#   icon\   icona dell'app: PNG 256/512 e oxide.ico (16-256)
$ErrorActionPreference = 'Stop'
$vc = 'C:\Program Files\VectorCraft\vectorcraft-cli.exe'
$here = $PSScriptRoot
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-brand'
New-Item -ItemType Directory -Force $tmp, "$here\mark", "$here\icon" | Out-Null

. "$here\common.ps1"
$orange = $Brand.Orange; $black = $Brand.Black; $white = $Brand.White
# [nome, colore del segno, fondo]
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
    if ($LASTEXITCODE) { throw "VectorCraft non ha generato $name" }
}

# Icona: l'arancione su fondo scuro arrotondato, a ogni dimensione.
$src = "$here\mark\oxide-mark-orange-on-dark.svg"
$icoSizes = 16, 24, 32, 48, 64, 128, 256
foreach ($z in $icoSizes + 512) {
    & $vc convert $src "$tmp\ico-$z.png" --ppi (72.0 * $z / 512) | Out-Null
}
Copy-Item "$tmp\ico-256.png" "$here\icon\oxide-icon-256.png"
Copy-Item "$tmp\ico-512.png" "$here\icon\oxide-icon-512.png"
# .ico con voci PNG, il formato che Windows accetta da Vista in poi.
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

# Quello che usa l'editor: l'icona dell'eseguibile e il segno della barra del titolo (128 px,
# disegnato a 38 px logici: nitido fino al 300%).
$assets = Join-Path $here '..\..\crates\oxide_editor\assets\brand'
New-Item -ItemType Directory -Force $assets | Out-Null
Copy-Item "$here\icon\oxide.ico" "$assets\oxide.ico"
& $vc convert "$here\mark\oxide-mark-orange.svg" "$assets\mark.png" --ppi (72.0 * 128 / 512) | Out-Null
# La scritta per la finestra About dell'editor (su fondo scuro). Il file si
# genera più sotto con le altre scritte: si copia alla fine dello script.

# Logo con la scritta, in tre impaginazioni e in ogni combinazione di colore e fondo.
New-Item -ItemType Directory -Force "$here\wordmark" | Out-Null
# [nome, colore del segno, colore del testo, fondo]
$wordVariants = @(
    @('orange', $orange, $Brand.Ink, 'none'),        # per fondi chiari
    @('orange-light', $orange, $Brand.Paper, 'none'), # per fondi scuri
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
        # La sola scritta non ha il segno: le varianti che differiscono solo per il segno si saltano.
        if ($layout -eq 'text' -and $v[0] -match '^orange-on-(white|black)$') { continue }
        $name = "oxide-$layout-$($v[0])" -replace '-text-orange', '-text'
        & "$here\gen_wordmark.ps1" -Out "$tmp\$name.jsonl" -Layout $layout -MarkColor $v[1] -TextColor $v[2] -Bg $v[3]
        & $vc run --commands "$tmp\$name.jsonl" --export "$here\wordmark\$name.svg" --export "$here\wordmark\$name.png" | Out-Null
        if ($LASTEXITCODE) { throw "VectorCraft non ha generato $name" }
    }
}

# La scritta orizzontale chiara, per la finestra About dell'editor.
Copy-Item "$here\wordmark\oxide-horizontal-orange-light.png" (Join-Path $assets 'wordmark.png')
