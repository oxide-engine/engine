# Funzioni comuni agli script del marchio: si includono con ". $PSScriptRoot\common.ps1".
# Costruiscono una lista di comandi VectorCraft (JSON Lines) per `vectorcraft-cli run`;
# "$N.campo" rimanda al risultato del passo N.

$script:lines = New-Object System.Collections.Generic.List[string]

# Colori del marchio.
$script:Brand = @{
    Orange = '#DB4316'   # ruggine, il colore del segno
    Ink    = '#1A1715'   # testo su fondi chiari
    Paper  = '#F2EEEA'   # testo su fondi scuri
    Dark   = '#121110'   # fondo scuro dell'icona e della splash
    Black  = '#111111'   # versione monocromatica nera
    White  = '#FFFFFF'
}

function Add($cmd, $params) {
    $script:lines.Add((@{ command = $cmd; params = $params } | ConvertTo-Json -Compress -Depth 6))
    return $script:lines.Count - 1
}
function F($v) { [math]::Round($v, 3) }

function Fill($step, $field, $color) {
    # Assegnazione dentro i rami: un `if` usato come espressione srotolerebbe l'array di un elemento.
    if ($field -eq 'id') { $ids = @("`$$step.id") } else { $ids = "`$$step.$field" }
    Add 'paint.setFill' @{ ids = $ids; color = $color } | Out-Null
    Add 'paint.setStroke' @{ ids = $ids; none = $true } | Out-Null
}

function Rect($x, $y, $w, $h, $color, $radius = 0) {
    $p = @{ x = (F $x); y = (F $y); width = (F $w); height = (F $h) }
    if ($radius -gt 0) { $p.radius = $radius }
    $r = Add 'shape.rectangle' $p
    Fill $r 'id' $color
}

# Il monogramma OE centrato in (cx, cy) con raggio R. Misure in unità del concept
# (disco = 237): foro tondo e quattro feritoie che lasciano tre bracci, la E.
function Mark($cx, $cy, $R, $color) {
    $k = $R / 237.0
    $d = Add 'shape.ellipse' @{ x = (F ($cx - $R)); y = (F ($cy - $R)); width = (F (2 * $R)); height = (F (2 * $R)) }
    $hr = 126 * $k
    $h = Add 'shape.ellipse' @{ x = (F ($cx - $hr)); y = (F ($cy - $hr)); width = (F (2 * $hr)); height = (F (2 * $hr)) }
    $ids = @("`$$d.id", "`$$h.id")
    # [y alto, y basso, x destra] rispetto al centro; le feritoie partono dal centro e si fondono col foro.
    foreach ($s in @(@(-126, -100, 156), @(-58, -30, 188), @(30, 58, 188), @(100, 126, 156))) {
        $r = Add 'shape.rectangle' @{ x = (F $cx); y = (F ($cy + $s[0] * $k)); width = (F ($s[2] * $k)); height = (F (($s[1] - $s[0]) * $k)) }
        $ids += "`$$r.id"
    }
    $m = Add 'object.pathfinder.minusFront' @{ ids = $ids; removeUnpainted = $false }
    Fill $m 'ids' $color
}

# Metriche della scritta "OxideEngine" in Lato Bold + Light, misurate dopo la conversione in
# tracciati a corpo 200: inchiostro da x 7.5 a 1108, da 148.6 sopra la linea di base a 37.1 sotto.
$script:Word = @{ Left = 7.5 / 200; Width = 1100.5 / 200; Ascent = 148.6 / 200; Descent = 37.1 / 200; Cap = 0.7165 }

# La scritta con la linea di base in (x, y), convertita in tracciati: lo SVG non dipende dal font.
function Wordmark($x, $baseline, $size, $color) {
    $t = Add 'text.create' @{ x = (F $x); y = (F $baseline); text = 'OxideEngine'; size = (F $size); font = 'Lato'; style = 'Bold'; color = $color }
    Add 'text.setRangeStyle' @{ id = "`$$t.id"; start = 5; end = 11; style = 'Light' } | Out-Null
    Add 'select.set' @{ ids = @("`$$t.id") } | Out-Null
    Add 'type.createOutlines' @{} | Out-Null
}

# Testo semplice (per esempio la riga sotto la scritta nella splash), convertito in tracciati.
function Text($x, $baseline, $text, $size, $style, $color, $tracking = 0) {
    $t = Add 'text.create' @{ x = (F $x); y = (F $baseline); text = $text; size = (F $size); font = 'Lato'; style = $style; color = $color }
    if ($tracking) { Add 'text.setStyle' @{ ids = @("`$$t.id"); tracking = $tracking } | Out-Null }
    Add 'select.set' @{ ids = @("`$$t.id") } | Out-Null
    Add 'type.createOutlines' @{} | Out-Null
}

function Save($path) {
    Add 'select.all' @{} | Out-Null
    Add 'object.group' @{} | Out-Null
    Set-Content -Path $path -Value $script:lines -Encoding utf8
}
