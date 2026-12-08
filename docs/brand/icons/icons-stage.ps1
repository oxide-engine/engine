# The icons of the Live stage: fixtures, projectors, screens, lasers, zones, DMX.
# Same style as build.ps1: filled, rounded shapes cut with the Pathfinder, one colour.
function Icon-fixture {
    # A moving head: base on top, the yoke, the round head and its beam.
    $base = Shapes @((Box 18 2 28 8 3))
    $yoke = Shapes @((Box 30 8 4 6 1), (Path 'M12 14 L52 14 L52 34 L46 34 L46 20 L18 20 L18 34 L12 34 Z'))
    $head = Shapes @((Circ 32 30 11))
    $lens = Shapes @((Circ 32 30 5))
    $h = Minus @($head[0], $lens[0])
    $beam = Shapes @((Path 'M26 44 L38 44 L54 62 L10 62 Z'))
    Unite (@($base) + $yoke + @($h) + $beam) | Out-Null
}
function Icon-projector {
    # A video projector: body with the lens, and the cone of the image.
    $body = Shapes @((Box 4 22 34 22 5))
    $lens = Shapes @((Circ 30 33 6))
    $b = Minus @($body[0], $lens[0])
    $cone = Shapes @((Path 'M38 28 L60 12 L60 54 L38 38 Z'))
    $image = Shapes @((Path 'M44 29 L55 22 L55 44 L44 37 Z'))
    $c = Minus @($cone[0], $image[0])
    $feet = Shapes @((Box 8 44 6 5 2), (Box 28 44 6 5 2))
    Unite (@($b, $c) + $feet) | Out-Null
}
function Icon-screen {
    # An LED wall: a frame with a picture inside, on two legs.
    $frame = Shapes @((Box 2 8 60 38 5))
    $hole = Shapes @((Box 7 13 50 28 2))
    $f = Minus @($frame[0], $hole[0])
    $picture = Shapes @((Path 'M10 38 L24 22 L32 31 L40 24 L54 38 Z'), (Circ 46 19 4))
    $legs = Shapes @((Box 14 46 6 14 2), (Box 44 46 6 14 2))
    Unite (@($f) + $picture + $legs) | Out-Null
}
function Icon-laser {
    # A laser box with a fan of thin beams.
    $box = Shapes @((Box 2 24 20 16 4))
    $beams = Shapes @((Strip 20 32 62 6 3), (Strip 20 32 62 22 3), (Strip 20 32 62 42 3), (Strip 20 32 62 58 3))
    Unite (@($box) + $beams) | Out-Null
}
function Icon-laser-zone {
    # A box of the stage crossed out: no beams inside.
    $frame = Shapes @((Box 6 10 52 44 6))
    $hole = Shapes @((Box 12 16 40 32 2))
    $f = Minus @($frame[0], $hole[0])
    $slash = Shapes @((Strip 12 50 52 14 6))
    Unite (@($f) + $slash) | Out-Null
}
function Icon-laser-stop {
    # The emergency stop: an octagon with a bar across.
    $sign = Shapes @((Poly 32 32 29 8 22.5))
    $bar = Shapes @((Box 14 27 36 10 3))
    Minus @($sign[0], $bar[0]) | Out-Null
}
function Icon-dmx {
    # A five-pin DMX connector seen from the front.
    $ring = Shapes @((Circ 32 32 28))
    $holes = Shapes @((Circ 32 32 22))
    $r = Minus @($ring[0], $holes[0])
    $pins = @()
    foreach ($a in -60, -20, 20, 60) {
        $rad = $a * [math]::PI / 180
        $pins += Circ (32 + 12 * [math]::Sin($rad)) (30 - 12 * [math]::Cos($rad) + 14) 3.5
    }
    $pins += Circ 32 24 3.5
    $key = Shapes @((Box 28 2 8 8 2))
    Unite (@($r) + (Shapes $pins) + $key) | Out-Null
}

$script:StageIcons = 'fixture', 'projector', 'screen', 'laser', 'laser-zone', 'laser-stop', 'dmx'
