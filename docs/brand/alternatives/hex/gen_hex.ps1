# Generates the VectorCraft commands for the OxideEngine logo: a faceted hexagonal
# nut with a round hole (the "O") and a diagonal cut at the top right.
# Concept from Grok Imagine, rebuilt as vectors with VectorCraft's Pathfinder.
#
# Usage (transparent mark, then icon on a rounded dark background):
#   .\gen_logo.ps1 -Out mark.jsonl
#   vectorcraft-cli run --commands mark.jsonl --export oxide-mark.svg --export oxide-mark.vectorcraft
#   .\gen_logo.ps1 -Out icon.jsonl -Background
#   vectorcraft-cli run --commands icon.jsonl --export oxide-icon.svg --export oxide-icon.vectorcraft
param([string]$Out, [switch]$Background)

$inv = [Globalization.CultureInfo]::InvariantCulture
$cx = 256.0; $cy = 256.0
$hexR = if ($Background) { 184.0 } else { 232.0 }   # radius of the hexagon
$holeR = $hexR * 0.39                                    # radius of the hole
$gap = $hexR * 0.075                                 # width of the cut
# Tone per face, light from the top left (0 = top right, clockwise).
$tones = '#D9561E', '#A83C14', '#8A3011', '#B5451A', '#C94E1C', '#EE6A2C'

$lines = New-Object System.Collections.Generic.List[string]
function Add($cmd, $params) { $lines.Add((@{ command = $cmd; params = $params } | ConvertTo-Json -Compress -Depth 6)) }
function F($v) { [math]::Round($v, 3) }

Add 'file.new' @{ width = 512; height = 512; units = 'Pixels'; name = 'OxideEngine' }
if ($Background) {
    Add 'shape.rectangle' @{ x = 0; y = 0; width = 512; height = 512; radius = 112 }
    $i = $lines.Count - 1
    Add 'paint.setFill' @{ ids = @("`$$i.id"); color = '#141210' }
    Add 'paint.setStroke' @{ ids = @("`$$i.id"); none = $true }
}

# Centre of the cut: halfway between hole and edge, in the -60° direction (top right).
$a = -60.0 * [math]::PI / 180
$d = ($holeR + $hexR) / 2
$sx = $cx + $d * [math]::Cos($a); $sy = $cy + $d * [math]::Sin($a)
$len = $hexR * 1.15

for ($k = 0; $k -lt 6; $k++) {
    $a0 = (-90 + 60 * $k) * [math]::PI / 180
    $a1 = (-30 + 60 * $k) * [math]::PI / 180
    $anchors = @(
        @{ x = $cx; y = $cy },
        @{ x = (F ($cx + $hexR * [math]::Cos($a0))); y = (F ($cy + $hexR * [math]::Sin($a0))) },
        @{ x = (F ($cx + $hexR * [math]::Cos($a1))); y = (F ($cy + $hexR * [math]::Sin($a1))) }
    )
    Add 'path.create' @{ anchors = $anchors; closed = $true }
    $facet = $lines.Count - 1
    Add 'shape.ellipse' @{ x = (F ($cx - $holeR)); y = (F ($cy - $holeR)); width = (F (2 * $holeR)); height = (F (2 * $holeR)) }
    $hole = $lines.Count - 1
    $ids = @("`$$facet.id", "`$$hole.id")
    if ($k -eq 0) {
        Add 'shape.rectangle' @{ x = (F ($sx - $gap / 2)); y = (F ($sy - $len / 2)); width = (F $gap); height = (F $len); rotation = 30 }
        $ids += "`$$($lines.Count - 1).id"
    }
    Add 'object.pathfinder.minusFront' @{ ids = $ids; removeUnpainted = $false }
    $res = $lines.Count - 1
    Add 'paint.setFill' @{ ids = "`$$res.ids"; color = $tones[$k] }
    Add 'paint.setStroke' @{ ids = "`$$res.ids"; none = $true }
}
Add 'select.all' @{}
Add 'object.group' @{}
Set-Content -Path $Out -Value $lines -Encoding utf8


