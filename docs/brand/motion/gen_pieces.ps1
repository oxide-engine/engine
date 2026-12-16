# Generates the SVG pieces of the animations with VectorCraft, each on a 1920x1080 canvas:
# in EffectCraft every piece becomes a layer with the coordinates of the composition.
#   reveal-*   the logo reveal on black: disc, hole, four slots, "Oxide", "Engine"
#   splash-*   the editor splash: ghost mark, logo with wordmark
param([string]$OutDir = (Join-Path $PSScriptRoot 'pieces'))
$ErrorActionPreference = 'Stop'
$vc = 'C:\Program Files\VectorCraft\vectorcraft-cli.exe'
. "$PSScriptRoot\..\common.ps1"
New-Item -ItemType Directory -Force $OutDir | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-motion'
New-Item -ItemType Directory -Force $tmp | Out-Null

# Advance of "Oxide" in Lato Bold, per size: "Engine" starts from there.
$OxideAdvance = 534.1 / 200

function Piece($name, [scriptblock]$draw) {
    $script:lines.Clear()
    Add 'file.new' @{ width = 1920; height = 1080; units = 'Pixels'; name = $name } | Out-Null
    & $draw
    Save "$tmp\$name.jsonl"
    & $vc run --commands "$tmp\$name.jsonl" --export "$OutDir\$name.svg" | Out-Null
    if ($LASTEXITCODE) { throw "VectorCraft did not generate $name" }
}

# --- Logo reveal -------------------------------------------------------------
# Centred horizontal layout: disc D=300, wordmark at size 204, gap 82.
$D = 300; $size = 204; $gap = 82
$total = $D + $gap + $Word.Width * $size
$x0 = (1920 - $total) / 2
$M = @(($x0 + $D / 2), 540)                       # centre of the mark in its final position
$k = ($D / 2) / 237.0
$base = 540 + $Word.Cap * $size / 2
$tx = $x0 + $D + $gap - $Word.Left * $size

Piece 'reveal-disc' {
    $d = Add 'shape.ellipse' @{ x = (F ($M[0] - $D / 2)); y = (F ($M[1] - $D / 2)); width = $D; height = $D }
    Fill $d 'id' $Brand.Orange
}
Piece 'reveal-hole' {
    $hr = 126 * $k
    $h = Add 'shape.ellipse' @{ x = (F ($M[0] - $hr)); y = (F ($M[1] - $hr)); width = (F (2 * $hr)); height = (F (2 * $hr)) }
    Fill $h 'id' '#000000'
}
$slots = @(@(-126, -100, 156), @(-58, -30, 188), @(30, 58, 188), @(100, 126, 156))
for ($i = 0; $i -lt 4; $i++) {
    $sl = $slots[$i]
    Piece "reveal-slot$($i + 1)" {
        Rect $M[0] ($M[1] + $sl[0] * $k) ($sl[2] * $k) (($sl[1] - $sl[0]) * $k) '#000000'
    }
}
Piece 'reveal-oxide' { Text $tx $base 'Oxide' $size 'Bold' $Brand.Paper }
Piece 'reveal-engine' { Text ($tx + $OxideAdvance * $size) $base 'Engine' $size 'Light' $Brand.Paper }

# --- Editor splash ---------------------------------------------------------------
Piece 'splash-ghost' { Mark 1480 560 640 '#1D1916' }
# Left-aligned logo with wordmark: disc D=220 centred at (290, 470), wordmark at size 150.
$sD = 220; $sSize = 150; $sGap = 60
$sx = 180; $sy = 470
$sTx = $sx + $sD + $sGap - $Word.Left * $sSize
$sBase = $sy + $Word.Cap * $sSize / 2
Piece 'splash-lockup' {
    Mark ($sx + $sD / 2) $sy ($sD / 2) $Brand.Orange
    Wordmark $sTx $sBase $sSize $Brand.Paper
}
# Under the wordmark, at the baseline $sBase + 96, the editor writes the version.
Remove-Item "$OutDir\splash-track.svg", "$OutDir\splash-tagline.svg" -ErrorAction SilentlyContinue

# The coordinates the EffectCraft script uses to anchor the movements.
@{ markCenter = $M; textX = $tx; baseline = $base; slots = $slots; k = $k; markD = $D } |
    ConvertTo-Json -Depth 4 | Set-Content "$OutDir\layout.json"
