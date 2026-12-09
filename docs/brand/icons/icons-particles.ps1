# The icons of the particle modules (Effect Editor) and of moving a module in
# its stack. Dot-sourced by build.ps1: same primitives, same 64x64 canvas.
$ParticleIcons = 'fx-spawn-rate', 'fx-burst', 'fx-lifetime', 'fx-mesh-surface', 'fx-rotation', 'fx-gravity', 'fx-drag',
'fx-turbulence', 'fx-attractor', 'fx-vortex', 'fx-vector-field', 'fx-collision', 'fx-sprite', 'fx-ribbon', 'move-up', 'move-down'

function Icon-fx-spawn-rate {
    # An emitter and the particles leaving it, one after the other.
    Unite (Shapes @((Circ 12 32 10), (Circ 31 32 6), (Circ 45 32 5), (Circ 57 32 4))) | Out-Null
}
function Icon-fx-burst {
    $star = Shapes @((Star 32 32 30 13 8 0))
    $core = Shapes @((Circ 32 32 6))
    Minus @($star[0], $core[0]) | Out-Null
}
function Icon-fx-lifetime {
    # An hourglass.
    $glass = Shapes @((Path 'M12 4 L52 4 L52 12 L37 30 L37 34 L52 52 L52 60 L12 60 L12 52 L27 34 L27 30 L12 12 Z'))
    $hollow = Shapes @((Path 'M20 10 L44 10 L32 25 Z'))
    Minus @($glass[0], $hollow[0]) | Out-Null
}
function Icon-fx-mesh-surface {
    # A triangle of a mesh, with particles leaving its sides.
    $tri = Shapes @((Path 'M32 18 L60 60 L4 60 Z'))
    $inner = Shapes @((Path 'M32 30 L50 54 L14 54 Z'))
    $edge = Minus @($tri[0], $inner[0])
    $dots = Shapes @((Circ 32 6 5), (Circ 52 22 4), (Circ 12 22 4))
    Unite (@($edge) + $dots) | Out-Null
}
function Icon-fx-rotation {
    # A circular arrow.
    $ring = Shapes @((Circ 32 34 26))
    $hole = Shapes @((Circ 32 34 17))
    $gap = Shapes @((Box 32 0 32 30))
    $r = Minus @($ring[0], $hole[0])
    $r = Minus @($r, $gap[0])
    $head = Shapes @((Path 'M30 -2 L46 12 L30 26 Z'))
    Unite @($r, $head[0]) | Out-Null
}
function Icon-fx-gravity {
    # An arrow down onto the ground.
    Unite (Shapes @((Box 27 2 10 26 3), (Path 'M12 26 L52 26 L32 48 Z'), (Box 4 54 56 8 4))) | Out-Null
}
function Icon-fx-drag {
    # A block slowed by the air: speed lines behind it.
    Unite (Shapes @((Box 32 14 28 36 7), (Box 2 18 24 6 3), (Box 8 29 20 6 3), (Box 2 40 24 6 3))) | Out-Null
}
function Icon-fx-turbulence {
    Unite (Shapes @(
            (Path 'M4 18 C16 6 26 30 38 18 C46 10 54 12 60 16 L60 24 C54 20 46 18 40 26 C28 38 16 14 4 26 Z'),
            (Path 'M4 40 C16 28 26 52 38 40 C46 32 54 34 60 38 L60 46 C54 42 46 40 40 48 C28 60 16 36 4 48 Z'))) | Out-Null
}
function Icon-fx-attractor {
    # A point and the particles pulled towards it.
    Unite (Shapes @((Circ 32 32 8), (Path 'M32 20 L23 6 L41 6 Z'), (Path 'M32 44 L23 58 L41 58 Z'), (Path 'M20 32 L6 23 L6 41 Z'), (Path 'M44 32 L58 23 L58 41 Z'))) | Out-Null
}
function Icon-fx-vortex {
    # A spiral: two open rings and the eye.
    $outer = Shapes @((Circ 32 32 28))
    $outerHole = Shapes @((Circ 32 32 21))
    $outerGap = Shapes @((Box 32 32 32 32))
    $a = Minus @($outer[0], $outerHole[0])
    $a = Minus @($a, $outerGap[0])
    $inner = Shapes @((Circ 32 32 15))
    $innerHole = Shapes @((Circ 32 32 9))
    $innerGap = Shapes @((Box 0 0 32 32))
    $b = Minus @($inner[0], $innerHole[0])
    $b = Minus @($b, $innerGap[0])
    $eye = Shapes @((Circ 32 32 4))
    Unite @($a, $b, $eye[0]) | Out-Null
}
function Icon-fx-vector-field {
    # A grid of arrows that turn.
    $parts = @()
    $angles = @(-30, -10, 10, -45, -20, 0, -60, -35, -15)
    $i = 0
    foreach ($y in 13, 32, 51) {
        foreach ($x in 13, 32, 51) {
            $rad = $angles[$i] * [math]::PI / 180
            $dx = [math]::Cos($rad); $dy = [math]::Sin($rad)
            $parts += Strip ($x - 8 * $dx) ($y - 8 * $dy) ($x + 3 * $dx) ($y + 3 * $dy) 4
            $tip = @(($x + 10 * $dx), ($y + 10 * $dy), ($x + 2 * $dx - 5 * $dy), ($y + 2 * $dy + 5 * $dx), ($x + 2 * $dx + 5 * $dy), ($y + 2 * $dy - 5 * $dx)) | ForEach-Object { F $_ }
            $parts += Path ([string]::Format([Globalization.CultureInfo]::InvariantCulture, 'M{0} {1} L{2} {3} L{4} {5} Z', [object[]]$tip))
            $i++
        }
    }
    Unite (Shapes $parts) | Out-Null
}
function Icon-fx-collision {
    # A particle that bounces off the ground.
    Unite (Shapes @((Box 2 54 60 8 4), (Strip 8 8 26 46 5), (Strip 26 46 40 26 5), (Circ 46 18 9))) | Out-Null
}
function Icon-fx-sprite {
    # A quad facing the camera, with a soft dot.
    $quad = Shapes @((Box 6 6 52 52 10))
    $inside = Shapes @((Box 13 13 38 38 6))
    $frame = Minus @($quad[0], $inside[0])
    $dot = Shapes @((Circ 32 32 11))
    Unite @($frame, $dot[0]) | Out-Null
}
function Icon-fx-ribbon {
    # A band that follows the particles.
    Unite (Shapes @((Path 'M2 42 C16 12 30 56 46 24 C50 18 56 14 62 14 L62 28 C56 28 52 32 48 38 C34 64 18 30 2 58 Z'))) | Out-Null
}
function Icon-move-up {
    Unite (Shapes @((Path 'M32 6 L56 32 L41 32 L41 58 L23 58 L23 32 L8 32 Z'))) | Out-Null
}
function Icon-move-down {
    Unite (Shapes @((Path 'M32 58 L56 32 L41 32 L41 6 L23 6 L23 32 L8 32 Z'))) | Out-Null
}
