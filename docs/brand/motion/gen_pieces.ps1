# Genera con VectorCraft i pezzi SVG delle animazioni, ognuno su una tela 1920x1080:
# in EffectCraft ogni pezzo diventa un livello con le coordinate della composizione.
#   reveal-*   l'apparizione del logo su nero: disco, foro, quattro feritoie, "Oxide", "Engine"
#   splash-*   la splash dell'editor: segno fantasma, logo con scritta
param([string]$OutDir = (Join-Path $PSScriptRoot 'pieces'))
$ErrorActionPreference = 'Stop'
$vc = 'C:\Program Files\VectorCraft\vectorcraft-cli.exe'
. "$PSScriptRoot\..\common.ps1"
New-Item -ItemType Directory -Force $OutDir | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-motion'
New-Item -ItemType Directory -Force $tmp | Out-Null

# Avanzamento di "Oxide" in Lato Bold, per corpo: "Engine" parte da lì.
$OxideAdvance = 534.1 / 200

function Piece($name, [scriptblock]$draw) {
    $script:lines.Clear()
    Add 'file.new' @{ width = 1920; height = 1080; units = 'Pixels'; name = $name } | Out-Null
    & $draw
    Save "$tmp\$name.jsonl"
    & $vc run --commands "$tmp\$name.jsonl" --export "$OutDir\$name.svg" | Out-Null
    if ($LASTEXITCODE) { throw "VectorCraft non ha generato $name" }
}

# --- Apparizione del logo -------------------------------------------------------------
# Impaginazione orizzontale centrata: disco D=300, scritta a corpo 204, spazio 82.
$D = 300; $size = 204; $gap = 82
$total = $D + $gap + $Word.Width * $size
$x0 = (1920 - $total) / 2
$M = @(($x0 + $D / 2), 540)                       # centro del segno nella posizione finale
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

# --- Splash dell'editor ---------------------------------------------------------------
Piece 'splash-ghost' { Mark 1480 560 640 '#1D1916' }
# Logo con scritta allineato a sinistra: disco D=220 con centro in (290, 470), scritta a corpo 150.
$sD = 220; $sSize = 150; $sGap = 60
$sx = 180; $sy = 470
$sTx = $sx + $sD + $sGap - $Word.Left * $sSize
$sBase = $sy + $Word.Cap * $sSize / 2
Piece 'splash-lockup' {
    Mark ($sx + $sD / 2) $sy ($sD / 2) $Brand.Orange
    Wordmark $sTx $sBase $sSize $Brand.Paper
}
# Sotto la scritta, alla linea di base $sBase + 96, l'editor scrive la versione.
Remove-Item "$OutDir\splash-track.svg", "$OutDir\splash-tagline.svg" -ErrorAction SilentlyContinue

# Le coordinate che lo script di EffectCraft usa per ancorare i movimenti.
@{ markCenter = $M; textX = $tx; baseline = $base; slots = $slots; k = $k; markD = $D } |
    ConvertTo-Json -Depth 4 | Set-Content "$OutDir\layout.json"
