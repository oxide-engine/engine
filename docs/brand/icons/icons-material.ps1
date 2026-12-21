# The icons of the material graph nodes (Smooth Ramp, procedural textures,
# Parallax Occlusion) and of the subdivision for Displacement (Tessellation).
# Same style as build.ps1: filled, rounded shapes, one colour.
function Icon-smooth-ramp {
    # A gradient bar drawn as steps that grow, with two stop markers below.
    $bar = Shapes @((Box 6 12 52 26 6))
    $cuts = Shapes @((Box 11 17 8 16 1), (Box 22 17 5.5 16 1), (Box 30 17 3.5 16 1), (Box 36 17 2 16 1), (Box 41 17 1.2 16 0.5))
    $b = $bar[0]
    foreach ($c in $cuts) { $b = Minus @($b, $c) }
    $stops = Shapes @((Path 'M14 42 L22 52 L6 52 Z'), (Path 'M46 42 L54 52 L38 52 Z'))
    Unite (@($b) + $stops) | Out-Null
}
function Icon-noise-texture {
    # A tile with blobs of different sizes: cloudy noise.
    $tile = Shapes @((Box 6 6 52 52 8))
    $blobs = Shapes @((Circ 22 22 9), (Circ 42 20 5), (Circ 40 40 10), (Circ 18 44 5), (Circ 30 33 3))
    $t = $tile[0]
    foreach ($b in $blobs) { $t = Minus @($t, $b) }
}
function Icon-voronoi-texture {
    # A tile cut into cells by thin crossing seams.
    $tile = Shapes @((Box 6 6 52 52 8))
    $seams = Shapes @(
        (Strip 6 24 28 30 3), (Strip 28 30 40 6 3), (Strip 28 30 34 58 3),
        (Strip 34 44 58 38 3), (Strip 40 18 58 22 3), (Strip 6 46 34 44 3)
    )
    $t = $tile[0]
    foreach ($s in $seams) { $t = Minus @($t, $s) }
}
function Icon-brick-texture {
    # Three rows of bricks, the middle one offset by half a brick.
    Unite (Shapes @(
            (Box 6 8 24 14 2), (Box 34 8 24 14 2),
            (Box 6 25 10 14 2), (Box 20 25 24 14 2), (Box 48 25 10 14 2),
            (Box 6 42 24 14 2), (Box 34 42 24 14 2)
        )) | Out-Null
}
function Icon-checker-texture {
    # A frame with alternate squares filled.
    $frame = Shapes @((Box 6 6 52 52 6))
    $hole = Shapes @((Box 10 10 44 44 3))
    $f = Minus @($frame[0], $hole[0])
    $squares = Shapes @((Box 10 10 15 15), (Box 39 10 15 15), (Box 24.5 24.5 15 15), (Box 10 39 15 15), (Box 39 39 15 15))
    Unite (@($f) + $squares) | Out-Null
}
function Icon-stripes-texture {
    # A rounded tile crossed by diagonal stripes.
    $tile = Shapes @((Box 6 6 52 52 8))
    $gaps = Shapes @((Strip 0 30 30 0 5), (Strip 10 50 50 10 5), (Strip 34 64 64 34 5))
    $t = $tile[0]
    foreach ($g in $gaps) { $t = Minus @($t, $g) }
}
function Icon-grunge-texture {
    # A tile with ragged stains and a scratch.
    $tile = Shapes @((Box 6 6 52 52 8))
    $holes = Shapes @(
        (Star 22 22 10 6 9 10), (Star 42 44 9 5 7 0), (Circ 44 18 3), (Circ 16 46 4), (Circ 30 50 2),
        (Strip 16 36 48 28 2.5)
    )
    $t = $tile[0]
    foreach ($h in $holes) { $t = Minus @($t, $h) }
}

function Icon-parallax-occlusion {
    # A ray from the eye that stops on the side of the tallest block of a
    # stepped relief: the view marched through the heights.
    Unite (Shapes @(
            (Box 6 42 52 16 3), (Box 6 32 12 12 2), (Box 22 36 12 8 2), (Box 40 22 18 22 2),
            (Strip 8 6 30 23.5 4), (Path 'M37 28.5 L27.4 27.8 L33.6 19.7 Z')
        )) | Out-Null
}
function Icon-tessellation {
    # A triangle cut into four by its midlines: a mesh made denser.
    $tri = Shapes @((Path 'M32 6 L59 55 L5 55 Z'))
    $cuts = Shapes @((Strip 15 30.5 49 30.5 3.5), (Strip 18.5 30.5 32 55 3.5), (Strip 45.5 30.5 32 55 3.5))
    $t = $tri[0]
    foreach ($c in $cuts) { $t = Minus @($t, $c) }
}

function Icon-materia {
    # The logo of the Materia Editor: a sphere, solid on the left, that turns
    # into the dots of a texture on the right.
    $disc = Shapes @((Circ 32 32 27))
    $right = Shapes @((Box 33.5 0 30.5 64))
    $half = Minus @($disc[0], $right[0])
    $dots = @()
    foreach ($x in 39, 47.5, 56) {
        $r = 2.7 - ($x - 39) * 0.04
        foreach ($y in 10, 18.5, 27, 35.5, 44, 52.5) {
            if ([math]::Sqrt(($x - 32) * ($x - 32) + ($y - 32) * ($y - 32)) -lt 27 - $r) { $dots += Circ $x $y $r }
        }
    }
    Unite (@($half) + (Shapes $dots)) | Out-Null
}
function Icon-save {
    # A floppy disk: the shutter at the top, the label at the bottom.
    $body = Shapes @((Path 'M12 6 L46 6 L58 18 L58 52 C58 55.3 55.3 58 52 58 L12 58 C8.7 58 6 55.3 6 52 L6 12 C6 8.7 8.7 6 12 6 Z'))
    $holes = Shapes @((Box 18 11 24 13 2), (Box 16 34 32 19 3))
    $b = $body[0]
    foreach ($h in $holes) { $b = Minus @($b, $h) }
    $slider = Shapes @((Box 32 13 6 9 1))
    Unite @($b, $slider[0]) | Out-Null
}

$script:MaterialIcons = 'smooth-ramp', 'noise-texture', 'voronoi-texture', 'brick-texture', 'checker-texture', 'stripes-texture', 'grunge-texture', 'parallax-occlusion', 'tessellation', 'materia', 'save'
