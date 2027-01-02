# Regenerates the editor icons (Outliner, tabs, Content Browser) with VectorCraft.
# OE brand style: filled, rounded shapes cut with the Pathfinder, one colour only
# (the editor tints them itself: the SVG works as a mask). 64x64 canvas.
#
# Usage:  .\docs\brand\icons\build.ps1
# Writes the SVGs to crates\oxide_editor\assets\icons\ (embedded by the editor, see src/icons.rs).
# For a new icon: a function below, a line in $icons, a line in ICONS of icons.rs.
param([string[]]$Only)
$ErrorActionPreference = 'Stop'
$vc = 'C:\Program Files\VectorCraft\vectorcraft-cli.exe'
$here = $PSScriptRoot
$out = Join-Path $here '..\..\..\crates\oxide_editor\assets\icons'
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-icons'
New-Item -ItemType Directory -Force $out, $tmp | Out-Null
. "$here\..\common.ps1"

# ---- primitives: they return the reference "$N.id" ----------------------------
function Id($step) { "`$$step.id" }
function Ell($x, $y, $w, $h) { Id (Add 'shape.ellipse' @{ x = (F $x); y = (F $y); width = (F $w); height = (F $h) }) }
function Circ($cx, $cy, $r) { Ell ($cx - $r) ($cy - $r) (2 * $r) (2 * $r) }
function Box($x, $y, $w, $h, $r = 0, $rot = 0) {
    $p = @{ x = (F $x); y = (F $y); width = (F $w); height = (F $h) }
    if ($r -gt 0) { $p.radius = $r }
    if ($rot -ne 0) { $p.rotation = [double]$rot }
    Id (Add 'shape.rectangle' $p)
}
function Path($d) { Id (Add 'path.create' @{ anchors = @(); d = $d }) }
# A strip of width w from (x1, y1) to (x2, y2).
function Strip($x1, $y1, $x2, $y2, $w) {
    $dx = $x2 - $x1; $dy = $y2 - $y1; $len = [math]::Sqrt($dx * $dx + $dy * $dy)
    $nx = - $dy / $len * $w / 2; $ny = $dx / $len * $w / 2
    $pts = @(($x1 + $nx), ($y1 + $ny), ($x2 + $nx), ($y2 + $ny), ($x2 - $nx), ($y2 - $ny), ($x1 - $nx), ($y1 - $ny)) | ForEach-Object { F $_ }
    Path ([string]::Format([Globalization.CultureInfo]::InvariantCulture, 'M{0} {1} L{2} {3} L{4} {5} L{6} {7} Z', [object[]]$pts))
}
function Star($cx, $cy, $r1, $r2, $n, $rot = 0) { Id (Add 'shape.star' @{ cx = $cx; cy = $cy; radius1 = $r1; radius2 = $r2; points = $n; rotation = $rot }) }
function Poly($cx, $cy, $r, $n, $rot = 0) { Id (Add 'shape.polygon' @{ cx = $cx; cy = $cy; radius = $r; sides = $n; rotation = $rot }) }
# The result of a Pathfinder (one object) is reused with "$N.ids.0".
function Unite([string[]]$ids) { "`$$((Add 'object.pathfinder.unite' @{ ids = $ids; removeUnpainted = $false })).ids.0" }
function Minus([string[]]$ids) { "`$$((Add 'object.pathfinder.minusFront' @{ ids = $ids; removeUnpainted = $false })).ids.0" }
function Paint($ref) {
    Add 'paint.setFill' @{ ids = $ref; color = '#FFFFFF' } | Out-Null
    Add 'paint.setStroke' @{ ids = $ref; none = $true } | Out-Null
}
# Shapes are created with a default fill and stroke: before the Pathfinder they are all painted.
function Shapes([string[]]$ids) { foreach ($i in $ids) { Add 'paint.setFill' @{ ids = @($i); color = '#FFFFFF' } | Out-Null; Add 'paint.setStroke' @{ ids = @($i); none = $true } | Out-Null }; return , $ids }

# ---- the icons ----------------------------------------------------------------
function Icon-camera {
    $s = Shapes @((Box 6 20 36 26 6), (Path 'M40 28 L58 18 L58 48 L40 38 Z'), (Circ 15 13 7), (Circ 31 13 7))
    $body = Unite $s
    $lens = Shapes @((Circ 24 33 6))
    Minus @($body, $lens[0]) | Out-Null
}
function Icon-light-point {
    $parts = @((Circ 32 32 12))
    foreach ($a in 0, 45, 90, 135, 180, 225, 270, 315) {
        $rad = $a * [math]::PI / 180
        $parts += Box (32 + 22 * [math]::Sin($rad) - 3) (32 - 22 * [math]::Cos($rad) - 6) 6 12 3 $a
    }
    Unite (Shapes $parts) | Out-Null
}
function Icon-light-directional {
    $parts = @((Circ 18 18 12))
    foreach ($o in -12, 0, 12) {
        # Three parallel rays towards the bottom right.
        $parts += Box (39 + $o * 0.7 - 3) (39 - $o * 0.7 - 15) 6 30 3 -45
    }
    Unite (Shapes $parts) | Out-Null
}
function Icon-light-spot {
    $housing = Shapes @((Box 22 4 20 14 4))
    $cone = Shapes @((Path 'M24 20 L40 20 L58 58 L6 58 Z'))
    $inner = Shapes @((Path 'M28 26 L36 26 L49 52 L15 52 Z'))
    $c = Minus @($cone[0], $inner[0])
    Unite @($housing[0], $c) | Out-Null
}
function Icon-light-pattern {
    # The same lamp, and the light of a window with four panes.
    $housing = Shapes @((Box 22 4 20 12 4))
    $cone = Shapes @((Path 'M25 20 L39 20 L58 58 L6 58 Z'))
    $bars = Shapes @((Strip 32 16 32 62 5), (Strip 2 40 62 40 5))
    $c = Minus (@($cone[0]) + $bars)
    Unite @($housing[0], $c) | Out-Null
}
function Icon-mesh {
    $hex = Shapes @((Poly 32 32 28 6 0))
    # The Y that separates the three faces of the cube, from the centre towards three vertices.
    $y = Shapes @((Strip 32 32 32 62 4), (Strip 32 32 6 17 4), (Strip 32 32 58 17 4))
    Minus (@($hex[0]) + $y) | Out-Null
}
function Icon-scene {
    # A level: a frame with mountains and a sun.
    $frame = Shapes @((Box 4 8 56 48 8))
    $hole = Shapes @((Box 10 14 44 36 4))
    $f = Minus @($frame[0], $hole[0])
    $land = Shapes @((Path 'M10 50 L24 30 L32 40 L40 28 L54 50 Z'), (Circ 22 23 5))
    Unite (@($f) + $land) | Out-Null
}
function Icon-group {
    # A folder: the slit separates the tab from the body. Minus Front removes
    # the shapes created later from the one created first.
    $all = Shapes @((Path 'M6 14 L24 14 L30 20 L58 20 L58 52 L6 52 Z'))
    $tab = Shapes @((Box 6 26 52 4))
    Minus @($all[0], $tab[0]) | Out-Null
}
function Icon-empty {
    $ring = Shapes @((Circ 32 32 24))
    $hole = Shapes @((Circ 32 32 18))
    $r = Minus @($ring[0], $hole[0])
    $axes = Shapes @((Box 30 18 4 28 2), (Box 18 30 28 4 2))
    Unite (@($r) + $axes) | Out-Null
}
function Icon-particles {
    Unite (Shapes @((Star 26 30 22 6 4 0), (Star 48 14 11 3 4 0), (Star 48 48 8 2.5 4 0), (Circ 12 52 4))) | Out-Null
}
function Icon-audio {
    $speaker = Shapes @((Path 'M6 24 L18 24 L32 10 L32 54 L18 40 L6 40 Z'))
    $outer = Shapes @((Circ 32 32 26)); $outerHole = Shapes @((Circ 32 32 21))
    $mid = Shapes @((Circ 32 32 15)); $midHole = Shapes @((Circ 32 32 10))
    $w1 = Minus @($outer[0], $outerHole[0])
    $w2 = Minus @($mid[0], $midHole[0])
    $waves = Unite @($w1, $w2)
    # Only the right half of the waves.
    $keep = Shapes @((Box 37 0 27 64))
    $half = Add 'object.pathfinder.intersect' @{ ids = @($waves, $keep[0]); removeUnpainted = $false }
    Unite @($speaker[0], "`$$half.ids.0") | Out-Null
}
function Icon-decal {
    # A sticker with a folded corner.
    $sheet = Shapes @((Path 'M8 8 L56 8 L56 40 L40 56 L8 56 Z'))
    $fold = Shapes @((Path 'M56 40 L40 40 L40 56 Z'))
    $gap = Shapes @((Path 'M58 38 L38 38 L38 58 L58 58 Z'))
    $s = Minus @($sheet[0], $gap[0])
    Unite @($s, $fold[0]) | Out-Null
}
function Icon-probe {
    # Reflective sphere: a disc with the highlight cut out and a ring around it.
    $ball = Shapes @((Circ 32 32 18))
    $shine = Shapes @((Ell 20 20 10 7))
    $b = Minus @($ball[0], $shine[0])
    $ring = Shapes @((Ell 4 26 56 12)); $ringHole = Shapes @((Ell 8 28.5 48 7))
    $r = Minus @($ring[0], $ringHole[0])
    $front = Shapes @((Box 0 32 64 32))
    $lower = Add 'object.pathfinder.intersect' @{ ids = @($r, $front[0]); removeUnpainted = $false }
    Unite @($b, "`$$lower.ids.0") | Out-Null
}
function Icon-fog {
    Unite (Shapes @((Box 6 14 40 7 3.5), (Box 16 28 42 7 3.5), (Box 6 42 36 7 3.5), (Box 48 14 10 7 3.5), (Box 46 42 12 7 3.5))) | Out-Null
}
function Icon-render-settings {
    $gear = Shapes @((Star 32 32 28 21 10 0), (Circ 32 32 22))
    $g = Unite $gear
    $hole = Shapes @((Circ 32 32 9))
    Minus @($g, $hole[0]) | Out-Null
}

function Icon-material {
    # A material sphere: a disc with the highlight cut out and the crescent shadow at the bottom.
    $ball = Shapes @((Circ 32 32 26))
    $shine = Shapes @((Ell 15 13 17 11))
    $b = Minus @($ball[0], $shine[0])
    $rim = Shapes @((Circ 32 32 26)); $rimCut = Shapes @((Circ 27 26 24))
    $crescent = Minus @($rim[0], $rimCut[0])
    $gap = Shapes @((Circ 28.5 27.5 24.5)); $gapCut = Shapes @((Circ 27 26 24))
    $slit = Minus @($gap[0], $gapCut[0])
    $body = Minus @($b, $slit)
    Unite @($body, $crescent) | Out-Null
}
function Icon-material-instance {
    # Two spheres: the front one is the instance, separated from the parent by a slit.
    $parent = Shapes @((Circ 25 25 20))
    $gap = Shapes @((Circ 43 43 18))
    $p = Minus @($parent[0], $gap[0])
    $child = Shapes @((Circ 43 43 14))
    $shine = Shapes @((Ell 35 35 9 6))
    $c = Minus @($child[0], $shine[0])
    Unite @($p, $c) | Out-Null
}
function Icon-material-function {
    # A graph node with a sphere inside: a frame, two pins, the material in the middle.
    $frame = Shapes @((Box 8 10 48 44 9))
    $hole = Shapes @((Box 14 16 36 32 4))
    $f = Minus @($frame[0], $hole[0])
    $parts = Shapes @((Circ 32 32 10), (Circ 8 32 6), (Circ 56 32 6))
    Unite (@($f) + $parts) | Out-Null
}

$icons = 'camera', 'light-point', 'light-directional', 'light-spot', 'light-pattern', 'mesh', 'scene', 'group', 'empty',
'particles', 'audio', 'decal', 'probe', 'fog', 'render-settings',
'material', 'material-instance', 'material-function'
. "$here\icons-ui.ps1"
$icons += $UiIcons
. "$here\icons-terrain.ps1"
$icons += $TerrainIcons
. "$here\icons-stage.ps1"
$icons += $StageIcons
. "$here\icons-outputs.ps1"
$icons += $OutputIcons
. "$here\icons-find.ps1"
$icons += $FindIcons
. "$here\icons-project.ps1"
$icons += $ProjectIcons
. "$here\icons-content-view.ps1"
$icons += $ContentViewIcons
. "$here\icons-particles.ps1"
$icons += $ParticleIcons
. "$here\icons-splat.ps1"
$icons += $SplatIcons
. "$here\icons-templates.ps1"
$icons += $TemplateIcons
. "$here\icons-track.ps1"
$icons += $TrackIcons
. "$here\icons-wave.ps1"
$icons += $WaveIcons
. "$here\icons-blender.ps1"
$icons += $BlenderIcons
. "$here\icons-physics.ps1"
$icons += $PhysicsIcons
. "$here\icons-shapes.ps1"
$icons += $ShapeIcons
. "$here\icons-visualize.ps1"
$icons += $VisualizeIcons
. "$here\icons-cameraman.ps1"
$icons += $CameramanIcons
. "$here\icons-camera-rail.ps1"
$icons += $CameraRailIcons
. "$here\icons-viewport.ps1"
$icons += $ViewportIcons
. "$here\icons-material.ps1"
$icons += $MaterialIcons
. "$here\icons-weather.ps1"
$icons += $WeatherIcons
# With -Only only the listed icons are regenerated.
if ($Only) { $icons = $icons | Where-Object { $Only -contains $_ } }
foreach ($name in $icons) {
    $script:lines = New-Object System.Collections.Generic.List[string]
    Add 'file.new' @{ width = 64; height = 64; units = 'Pixels'; name = $name } | Out-Null
    & "Icon-$name"
    $jsonl = Join-Path $tmp "$name.jsonl"
    Set-Content -Path $jsonl -Value $script:lines -Encoding utf8
    & $vc run --commands $jsonl --export (Join-Path $out "$name.svg") --export (Join-Path $tmp "$name.png") | Out-Null
    if ($LASTEXITCODE) { throw "VectorCraft did not generate $name" }
}
Write-Output "icone scritte in $((Resolve-Path $out).Path); anteprime PNG in $tmp"
