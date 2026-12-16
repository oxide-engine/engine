# Functions shared by the brand scripts: included with ". $PSScriptRoot\common.ps1".
# They build a list of VectorCraft commands (JSON Lines) for `vectorcraft-cli run`;
# "$N.field" refers to the result of step N.

$script:lines = New-Object System.Collections.Generic.List[string]

# Brand colours.
$script:Brand = @{
    Orange = '#DB4316'   # rust, the colour of the mark
    Ink    = '#1A1715'   # text on light backgrounds
    Paper  = '#F2EEEA'   # text on dark backgrounds
    Dark   = '#121110'   # dark background of the icon and the splash
    Black  = '#111111'   # black monochrome version
    White  = '#FFFFFF'
}

function Add($cmd, $params) {
    $script:lines.Add((@{ command = $cmd; params = $params } | ConvertTo-Json -Compress -Depth 6))
    return $script:lines.Count - 1
}
function F($v) { [math]::Round($v, 3) }

function Fill($step, $field, $color) {
    # Assignment inside the branches: an `if` used as an expression would unroll a one-element array.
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

# The OE monogram centred at (cx, cy) with radius R. Measures in concept units
# (disc = 237): a round hole and four slots that leave three arms, the E.
function Mark($cx, $cy, $R, $color) {
    $k = $R / 237.0
    $d = Add 'shape.ellipse' @{ x = (F ($cx - $R)); y = (F ($cy - $R)); width = (F (2 * $R)); height = (F (2 * $R)) }
    $hr = 126 * $k
    $h = Add 'shape.ellipse' @{ x = (F ($cx - $hr)); y = (F ($cy - $hr)); width = (F (2 * $hr)); height = (F (2 * $hr)) }
    $ids = @("`$$d.id", "`$$h.id")
    # [top y, bottom y, right x] relative to the centre; the slots start at the centre and merge with the hole.
    foreach ($s in @(@(-126, -100, 156), @(-58, -30, 188), @(30, 58, 188), @(100, 126, 156))) {
        $r = Add 'shape.rectangle' @{ x = (F $cx); y = (F ($cy + $s[0] * $k)); width = (F ($s[2] * $k)); height = (F (($s[1] - $s[0]) * $k)) }
        $ids += "`$$r.id"
    }
    $m = Add 'object.pathfinder.minusFront' @{ ids = $ids; removeUnpainted = $false }
    Fill $m 'ids' $color
}

# Metrics of the "OxideEngine" wordmark in Lato Bold + Light, measured after converting to
# outlines at size 200: ink from x 7.5 to 1108, from 148.6 above the baseline to 37.1 below.
$script:Word = @{ Left = 7.5 / 200; Width = 1100.5 / 200; Ascent = 148.6 / 200; Descent = 37.1 / 200; Cap = 0.7165 }

# The wordmark with its baseline at (x, y), converted to outlines: the SVG does not depend on the font.
function Wordmark($x, $baseline, $size, $color) {
    $t = Add 'text.create' @{ x = (F $x); y = (F $baseline); text = 'OxideEngine'; size = (F $size); font = 'Lato'; style = 'Bold'; color = $color }
    Add 'text.setRangeStyle' @{ id = "`$$t.id"; start = 5; end = 11; style = 'Light' } | Out-Null
    Add 'select.set' @{ ids = @("`$$t.id") } | Out-Null
    Add 'type.createOutlines' @{} | Out-Null
}

# Plain text (for example the line under the wordmark in the splash), converted to outlines.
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
