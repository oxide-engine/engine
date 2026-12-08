# The icons of the Live module: the stage (fixtures, projectors, screens, lasers, zones, DMX)
# and the inputs (line-in, MIDI clock).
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

function Icon-line-in {
    # A microphone: the capsule with its grille, the holder, the stem and the base.
    $capsule = Shapes @((Box 21 2 22 36 11))
    $slots = Shapes @((Box 26 11 12 3 1.5), (Box 26 18 12 3 1.5), (Box 26 25 12 3 1.5))
    $c = Minus (@($capsule[0]) + $slots)
    $holder = Shapes @((Path 'M12 26 L17 26 C17 36 23 43 32 43 C41 43 47 36 47 26 L52 26 C52 39 43 48 32 48 C21 48 12 39 12 26 Z'))
    $stand = Shapes @((Box 29 47 6 10 1), (Box 17 55 30 7 3.5))
    Unite (@($c) + $holder + $stand) | Out-Null
}
function Icon-midi-clock {
    # A metronome: the body with its window and the swinging arm.
    $body = Shapes @((Path 'M25 4 L39 4 L54 60 L10 60 Z'))
    $window = Shapes @((Path 'M28.5 12 L35.5 12 L45 48 L19 48 Z'))
    $b = Minus @($body[0], $window[0])
    $arm = Shapes @((Strip 32 52 41 8 4.5), (Circ 36.8 27.2 5))
    Unite (@($b) + $arm) | Out-Null
}

$script:StageIcons = 'fixture', 'projector', 'screen', 'laser', 'laser-zone', 'laser-stop', 'dmx', 'line-in', 'midi-clock'
