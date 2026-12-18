# The icons of the material graph nodes (Smooth Ramp, procedural textures).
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

$script:MaterialIcons = 'smooth-ramp', 'noise-texture', 'voronoi-texture', 'brick-texture', 'checker-texture', 'stripes-texture', 'grunge-texture'
