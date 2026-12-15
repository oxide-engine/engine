# Icone dell'interfaccia (pannelli, tipi di asset, toolbar del viewport, menu):
# incluse da build.ps1. Stesse regole: tela 64x64, forme piene e arrotondate.
# Move/Rotate/Scale sono a colori (gli assi rossi, verdi, blu come i gizmo):
# l'editor le mostra come immagini, non come maschere.

# Colori degli assi, come ui::AXIS_X/Y/Z dell'editor.
$script:AxisX = '#C83A3A'; $script:AxisY = '#4AA83A'; $script:AxisZ = '#3A6AD8'
function Color([string[]]$ids, $color) { foreach ($i in $ids) { Add 'paint.setFill' @{ ids = @($i); color = $color } | Out-Null; Add 'paint.setStroke' @{ ids = @($i); none = $true } | Out-Null } }
# Un anello (cerchio o ellisse svuotati).
function Ring($cx, $cy, $rx, $ry, $w) {
    $o = Shapes @((Ell ($cx - $rx) ($cy - $ry) (2 * $rx) (2 * $ry)))
    $i = Shapes @((Ell ($cx - $rx + $w) ($cy - $ry + $w) (2 * ($rx - $w)) (2 * ($ry - $w))))
    Minus @($o[0], $i[0])
}
# Un contorno di rettangolo arrotondato.
function Frame($x, $y, $w, $h, $r, $t) {
    $o = Shapes @((Box $x $y $w $h $r))
    $i = Shapes @((Box ($x + $t) ($y + $t) ($w - 2 * $t) ($h - 2 * $t) ([math]::Max(0, $r - $t))))
    Minus @($o[0], $i[0])
}

# ---- pannelli ----------------------------------------------------------------
function Icon-viewport {
    $f = Frame 4 10 56 44 7 6
    $l = Shapes @((Circ 32 32 9))
    Unite @($f, $l[0]) | Out-Null
}
function Icon-outliner {
    Unite (Shapes @((Box 6 6 22 12 3), (Box 12 16 5 34 2), (Box 12 27 14 5 2), (Box 12 45 14 5 2), (Box 26 23 32 12 3), (Box 26 41 32 12 3))) | Out-Null
}
function Icon-details {
    Unite (Shapes @((Box 6 8 12 12 3), (Box 22 10 36 8 4), (Box 6 26 12 12 3), (Box 22 28 36 8 4), (Box 6 44 12 12 3), (Box 22 46 36 8 4))) | Out-Null
}
function Icon-content-browser {
    Unite (Shapes @((Box 6 6 23 23 5), (Box 35 6 23 23 5), (Box 6 35 23 23 5), (Box 35 35 23 23 5))) | Out-Null
}
function Icon-output-log {
    $f = Frame 4 8 56 48 7 5
    $c = Shapes @((Strip 15 24 25 32 5), (Strip 25 32 15 40 5), (Box 30 38 18 5 2.5))
    Unite (@($f) + $c) | Out-Null
}
# Console variables: la console (cornice e prompt) con due cursori.
function Icon-console-variables {
    $f = Frame 4 8 56 48 7 5
    $c = Shapes @((Strip 14 20 22 27 5), (Strip 22 27 14 34 5), (Box 28 22 22 5 2.5), (Circ 44 24.5 5.5), (Box 14 41 36 5 2.5), (Circ 24 43.5 5.5))
    Unite (@($f) + $c) | Out-Null
}
function Icon-import-settings {
    $p = Shapes @((Box 6 14 52 5 2.5), (Box 6 30 52 5 2.5), (Box 6 46 52 5 2.5), (Circ 20 16.5 7), (Circ 42 32.5 7), (Circ 28 48.5 7))
    Unite $p | Out-Null
}
function Icon-audio-mixer {
    Unite (Shapes @((Box 12 6 5 52 2.5), (Box 30 6 5 52 2.5), (Box 48 6 5 52 2.5), (Box 6 32 17 9 3), (Box 24 14 17 9 3), (Box 42 40 17 9 3))) | Out-Null
}
function Icon-live {
    # Live module: a waveform (music, controllers, signals) and a beat.
    $wave = @((Strip 4 36 13 36 5), (Strip 13 36 20 16 5), (Strip 20 16 29 54 5), (Strip 29 54 37 26 5), (Strip 37 26 43 44 5), (Strip 43 44 47 36 5), (Strip 47 36 60 36 5))
    $joints = @((Circ 13 36 2.5), (Circ 20 16 2.5), (Circ 29 54 2.5), (Circ 37 26 2.5), (Circ 43 44 2.5), (Circ 47 36 2.5))
    Unite (Shapes ($wave + $joints + @((Circ 54 12 6)))) | Out-Null
}
function Icon-patch-graph {
    # The patch graph: three nodes and the wires between them.
    $nodes = @((Box 4 7 22 20 5), (Box 4 37 22 20 5), (Box 38 22 22 20 5))
    $wires = @((Strip 24 17 30 17 5), (Strip 30 17 30 32 5), (Strip 30 32 40 32 5), (Strip 24 47 30 47 5), (Strip 30 47 30 32 5))
    Unite (Shapes ($nodes + $wires)) | Out-Null
}
function Icon-level-patches {
    # The patches of a level: a level (frame, mountains, sun).
    $f = Frame 4 8 56 48 7 6
    $m = Shapes @((Path 'M14 44 L25 28 L32 37 L38 30 L50 44 Z'), (Circ 45 21 4))
    Unite (@($f) + $m) | Out-Null
}
function Icon-level-settings {
    # The settings of a level: a level (frame, mountains) with a gear over its corner.
    $f = Frame 4 6 46 38 6 5
    $m = Shapes @((Path 'M12 36 L21 23 L27 30 L32 25 L42 36 Z'))
    $level = Unite (@($f) + $m)
    $gap = Shapes @((Circ 46 46 19))
    $cut = Minus @($level, $gap[0])
    $teeth = Unite (Shapes @((Star 46 46 16 12 8), (Circ 46 46 13)))
    $hole = Shapes @((Circ 46 46 5.5))
    $gear = Minus @($teeth, $hole[0])
    Unite @($cut, $gear) | Out-Null
}
function Icon-midi-learn {
    # MIDI learn: a knob and the light that waits for a message.
    $ring = Ring 32 34 26 26 8
    $p = Shapes @((Box 29 18 6 19 3), (Box 48 0 16 16 4))
    Unite (@($ring) + $p) | Out-Null
}
function Icon-document {
    $page = Shapes @((Path 'M12 4 L40 4 L54 18 L54 60 L12 60 Z'))
    $cut = Shapes @((Path 'M36 2 L56 2 L56 22 Z'), (Box 20 28 26 5), (Box 20 38 26 5), (Box 20 48 18 5))
    Minus (@($page[0]) + $cut) | Out-Null
}
function Icon-project-browser {
    $body = Shapes @((Box 4 18 56 40 7))
    $handle = Frame 20 6 24 18 5 5
    $b = Unite @($body[0], $handle)
    $slot = Shapes @((Box 4 32 56 4))
    Minus @($b, $slot[0]) | Out-Null
}

# ---- tipi di asset ----------------------------------------------------------
function Icon-folder {
    $all = Shapes @((Path 'M4 12 L24 12 L30 18 L60 18 L60 54 L4 54 Z'))
    $tab = Shapes @((Box 4 24 56 4))
    Minus @($all[0], $tab[0]) | Out-Null
}
function Icon-texture {
    $f = Frame 4 4 56 56 7 5
    $c = Shapes @((Box 9 9 23 23), (Box 32 32 23 23))
    Unite (@($f) + $c) | Out-Null
}
function Icon-hdr {
    $f = Frame 4 4 56 56 7 5
    # Metà più luminosa: il triangolo pieno, con il sole.
    $c = Shapes @((Path 'M9 55 L55 9 L55 55 Z'))
    $sun = Shapes @((Circ 22 22 8))
    Unite (@($f, $c[0], $sun[0])) | Out-Null
}
function Icon-shader {
    Unite (Shapes @((Strip 22 16 8 32 6), (Strip 8 32 22 48 6), (Strip 42 16 56 32 6), (Strip 56 32 42 48 6), (Strip 36 10 28 54 6))) | Out-Null
}
function Icon-buffer {
    Unite (Shapes @((Box 6 8 52 12 6), (Box 6 26 52 12 6), (Box 6 44 52 12 6))) | Out-Null
}

# ---- toolbar del viewport ---------------------------------------------------
function Icon-play { Shapes @((Path 'M16 8 L54 32 L16 56 Z')) | Out-Null }
function Icon-pause { Unite (Shapes @((Box 14 8 13 48 3), (Box 37 8 13 48 3))) | Out-Null }
function Icon-stop { Shapes @((Box 10 10 44 44 6)) | Out-Null }
function Icon-restart {
    $r = Ring 32 34 22 22 7
    $gap = Shapes @((Path 'M32 34 L60 4 L64 4 L64 30 Z'))
    $arc = Minus @($r, $gap[0])
    $head = Shapes @((Path 'M44 4 L60 20 L40 24 Z'))
    Unite @($arc, $head[0]) | Out-Null
}
# Frecce degli assi: X a destra, Y in alto, Z verso chi guarda (in basso a sinistra).
function Icon-move {
    $x = Shapes @((Strip 26 38 48 38 6), (Path 'M46 30 L60 38 L46 46 Z')); Color $x $AxisX
    $y = Shapes @((Strip 26 38 26 16 6), (Path 'M18 18 L26 4 L34 18 Z')); Color $y $AxisY
    $z = Shapes @((Strip 26 38 13 51 6), (Path 'M6 46 L4 60 L18 58 Z')); Color $z $AxisZ
    $c = Shapes @((Circ 26 38 5)); Color $c '#D0D0D0'
}
function Icon-rotate {
    $z = Ring 32 32 27 27 5; Color @($z) $AxisZ
    $x = Ring 32 32 11 27 5; Color @($x) $AxisX
    $y = Ring 32 32 27 11 5; Color @($y) $AxisY
}
function Icon-scale {
    $x = Shapes @((Strip 24 40 50 40 6), (Box 48 32 14 14 2)); Color $x $AxisX
    $y = Shapes @((Strip 24 40 24 14 6), (Box 17 2 14 14 2)); Color $y $AxisY
    $z = Shapes @((Strip 24 40 12 52 6), (Box 2 48 14 14 2)); Color $z $AxisZ
    $c = Shapes @((Box 19 35 10 10 2)); Color $c '#D0D0D0'
}
function Icon-snap-grid {
    $f = Frame 6 6 52 52 4 5
    $l = Shapes @((Box 22 6 5 52), (Box 37 6 5 52), (Box 6 22 52 5), (Box 6 37 52 5))
    Unite (@($f) + $l) | Out-Null
}
function Icon-snap-angle {
    $a = Shapes @((Box 6 52 52 6 3), (Strip 9 55 46 12 6))
    $arc = Ring 9 55 30 30 5
    $keep = Shapes @((Path 'M9 55 L50 55 L50 18 Z'))
    $part = Add 'object.pathfinder.intersect' @{ ids = @($arc, $keep[0]); removeUnpainted = $false }
    Unite (@($a[0], $a[1], "`$$part.ids.0")) | Out-Null
}
function Icon-snap-scale {
    $outer = Frame 4 4 56 56 5 5
    $inner = Shapes @((Box 14 30 20 20 3), (Strip 26 38 48 16 6), (Path 'M38 10 L54 10 L54 26 Z'))
    Unite (@($outer) + $inner) | Out-Null
}
function Icon-lit {
    $ball = Shapes @((Circ 32 32 26))
    $shade = Shapes @((Circ 44 44 24))
    Minus @($ball[0], $shade[0]) | Out-Null
}
function Icon-unlit { Shapes @((Circ 32 32 26)) | Out-Null }
function Icon-wireframe {
    $hex = Shapes @((Poly 32 32 28 6 0))
    $hole = Shapes @((Poly 32 32 22 6 0))
    $h = Minus @($hex[0], $hole[0])
    $y = Shapes @((Strip 32 32 32 56 5), (Strip 32 32 12 20 5), (Strip 32 32 52 20 5))
    Unite (@($h) + $y) | Out-Null
}
function Icon-visualize {
    $eye = Shapes @((Path 'M2 32 C14 12 50 12 62 32 C50 52 14 52 2 32 Z'))
    $hole = Shapes @((Circ 32 32 13))
    $e = Minus @($eye[0], $hole[0])
    $pupil = Shapes @((Circ 32 32 7))
    Unite @($e, $pupil[0]) | Out-Null
}
# Velocità della camera: un tachimetro con la lancetta.
function Icon-camera-speed {
    $r = Ring 32 38 28 28 7
    $cut = Shapes @((Path 'M0 50 L64 50 L64 70 L0 70 Z'))
    $arc = Minus @($r, $cut[0])
    $n = Shapes @((Strip 32 38 48 20 6), (Circ 32 38 6.5))
    Unite (@($arc) + $n) | Out-Null
}
# Qualità della vista: uno schermo con i pixel da grandi a piccoli.
function Icon-view-quality {
    $f = Frame 3 6 58 42 7 5
    $c = Shapes @((Box 24 48 16 6), (Box 16 53 32 6 3), (Box 13 16 14 14), (Box 13 32 7 7), (Box 30 16 9 9), (Box 30 28 6 6), (Box 42 16 5 5), (Box 42 24 4 4))
    Unite (@($f) + $c) | Out-Null
}
# Facet: la geometria a cluster di triangoli.
function Icon-facet {
    Unite (Shapes @((Path 'M32 4 L46 28 L18 28 Z'), (Path 'M16 32 L30 56 L2 56 Z'), (Path 'M48 32 L62 56 L34 56 Z'), (Path 'M20 30 L44 30 L32 52 Z'))) | Out-Null
}
# Patina: la luce che rimbalza (sole e onde).
function Icon-patina {
    $sun = Shapes @((Circ 18 46 10))
    $a = Ring 18 46 26 26 5; $b = Ring 18 46 40 40 5
    $keep = Shapes @((Box 18 0 46 46))
    $ia = Add 'object.pathfinder.intersect' @{ ids = @($a, $keep[0]); removeUnpainted = $false }
    $keep2 = Shapes @((Box 18 0 46 46))
    $ib = Add 'object.pathfinder.intersect' @{ ids = @($b, $keep2[0]); removeUnpainted = $false }
    Unite (@($sun[0], "`$$ia.ids.0", "`$$ib.ids.0")) | Out-Null
}

# ---- preferenze e Help --------------------------------------------------------
function Icon-appearance {
    $p = Shapes @((Circ 32 32 28))
    $holes = Shapes @((Circ 20 22 5), (Circ 34 16 5), (Circ 46 26 5), (Circ 40 44 9))
    Minus (@($p[0]) + $holes) | Out-Null
}
function Icon-startup {
    $r = Ring 32 34 24 24 6
    $gap = Shapes @((Box 24 0 16 24))
    $arc = Minus @($r, $gap[0])
    $bar = Shapes @((Box 28.5 4 7 28 3.5))
    Unite @($arc, $bar[0]) | Out-Null
}
function Icon-language {
    $outer = Ring 32 32 27 27 5
    $mer = Ring 32 32 12 27 4
    $lines = Shapes @((Box 6 29.5 52 5), (Box 10 17 44 4), (Box 10 43 44 4))
    $ring = Shapes @((Circ 32 32 27))
    $l = Unite (@($mer) + $lines)
    $clip = Add 'object.pathfinder.intersect' @{ ids = @($l, $ring[0]); removeUnpainted = $false }
    Unite @($outer, "`$$clip.ids.0") | Out-Null
}
function Icon-keyboard {
    $k = Shapes @((Box 2 14 60 38 6))
    $keys = @()
    foreach ($x in 8, 19, 30, 41, 52) { $keys += Box ($x - 3) 20 8 7 1.5 }
    foreach ($x in 8, 19, 30, 41, 52) { $keys += Box ($x - 3) 30 8 7 1.5 }
    $keys += Box 14 40 36 6 1.5
    $keys = Shapes $keys
    Minus (@($k[0]) + $keys) | Out-Null
}
function Icon-info {
    $c = Shapes @((Circ 32 32 28))
    $i = Shapes @((Circ 32 18 4.5), (Box 28 27 8 24 3))
    Minus (@($c[0]) + $i) | Out-Null
}

$script:UiIcons = 'viewport', 'outliner', 'details', 'content-browser', 'output-log', 'console-variables', 'import-settings', 'audio-mixer', 'document',
'project-browser', 'folder', 'texture', 'hdr', 'shader', 'buffer', 'play', 'pause', 'stop', 'restart', 'move', 'rotate', 'scale',
'snap-grid', 'snap-angle', 'snap-scale', 'lit', 'unlit', 'wireframe', 'visualize', 'camera-speed', 'view-quality', 'facet', 'patina', 'appearance', 'startup',
'language', 'keyboard', 'info', 'live', 'patch-graph', 'level-patches', 'level-settings', 'midi-learn'
