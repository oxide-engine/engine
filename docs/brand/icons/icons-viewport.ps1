# Icons of the viewport (actor icons, Game View). Same style as build.ps1:
# filled, rounded shapes cut with the Pathfinder, one colour.

# Player Start: a figure standing on a pad, with an arrow towards the front.
function Icon-player-start {
    $figure = Shapes @((Circ 32 11 7), (Box 22 20 20 22 8))
    $person = Unite $figure
    $pad = Shapes @((Ell 6 45 52 14))
    $arrow = Shapes @((Path 'M24 48 L40 52 L24 56 Z'))
    $base = Minus @($pad[0], $arrow[0])
    Unite @($person, $base) | Out-Null
}

# Game View (G): a gamepad, the scene seen as the game shows it.
function Icon-game-view {
    $body = Unite (Shapes @((Box 6 18 52 26 13), (Circ 17 42 10), (Circ 47 42 10)))
    $holes = Unite (Shapes @((Box 12 29 14 4 1), (Box 17 24 4 14 1), (Circ 43 27 3.2), (Circ 50 34 3.2)))
    Minus @($body, $holes) | Out-Null
}

# Show › Selection Outline: a cube seen corner-on, hugged by an outline with a gap.
function Icon-show-outline {
    $cube = Shapes @((Poly 32 32 13 6 30))
    $outer = Shapes @((Poly 32 32 27 6 30))
    $inner = Shapes @((Poly 32 32 20.5 6 30))
    Minus @($outer[0], $inner[0]) | Out-Null
    Unite $cube | Out-Null
}

# Show › Sound Attenuation: a source with its two radii, full volume and silence.
function Icon-show-audio-radii {
    Shapes @((Circ 32 32 6)) | Out-Null
    $near = Shapes @((Circ 32 32 16), (Circ 32 32 11.5))
    Minus @($near[0], $near[1]) | Out-Null
    $far = Shapes @((Circ 32 32 27), (Circ 32 32 22.5))
    Minus @($far[0], $far[1]) | Out-Null
}

# An asset that cannot be dropped where the pointer is: a ring crossed by a bar.
function Icon-drop-not-allowed {
    $ring = Shapes @((Circ 32 32 27), (Circ 32 32 20))
    $r = Minus @($ring[0], $ring[1])
    $bar = Shapes @((Strip 15 15 49 49 7))
    Unite @($r, $bar[0]) | Out-Null
}

# More views: three dots one above the other, the menu of the other view modes.
function Icon-more-vertical {
    Shapes @((Circ 32 13 7), (Circ 32 32 7), (Circ 32 51 7)) | Out-Null
}

# Compile: a hammer, head and handle, at 45 degrees (the state is the colour
# of its button, not a badge).
function Icon-compile {
    Shapes @((Strip 28 12 52 36 15)) | Out-Null
    Shapes @((Strip 40 24 14 50 9)) | Out-Null
}

$script:ViewportIcons = 'compile', 'player-start', 'game-view', 'show-outline', 'show-audio-radii', 'drop-not-allowed', 'more-vertical'
