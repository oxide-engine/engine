# The icons of the Camera Rail, of Look Through and of the curve editor. Same
# style as build.ps1: filled, rounded shapes cut with the Pathfinder, one colour.
function Icon-camera-rail {
    # A camera on a curved track with its sleepers.
    $body = Shapes @((Box 14 4 26 20 5), (Path 'M38 9 L50 4 L50 24 L38 19 Z'))
    $lens = Shapes @((Circ 25 14 4.5))
    $camera = Minus @((Unite $body), $lens[0])
    $stem = Shapes @((Box 24 22 6 12 2))
    # The rail: a wide wave.
    $rail = Shapes @((Path 'M4 48 C16 32 26 32 34 38 C44 45 50 45 60 32 L60 39 C50 52 43 52 32 45 C25 40 17 40 9 51 Z'))
    $ties = Shapes @((Strip 10 38 18 54 4.5), (Strip 28 34 25 52 4.5), (Strip 42 36 38 56 4.5), (Strip 51 34 57 50 4.5))
    Unite (@($camera, $stem[0], $rail[0]) + $ties) | Out-Null
}
function Icon-look-through {
    # An eye inside the corners of a picture.
    $corners = @()
    foreach ($c in @(@(4, 8, 4, 8), @(44, 8, 54, 8), @(4, 50, 4, 42), @(44, 50, 54, 42))) {
        $corners += Box $c[0] $c[1] 16 6 2
        $corners += Box $c[2] $c[3] 6 14 2
    }
    $eye = Shapes @((Path 'M12 32 C20 20 44 20 52 32 C44 44 20 44 12 32 Z'))
    $ring = Shapes @((Circ 32 32 7.5))
    $e = Minus @($eye[0], $ring[0])
    $pupil = Shapes @((Circ 32 32 4))
    Unite (@($e, $pupil[0]) + (Shapes $corners)) | Out-Null
}
function Icon-curve {
    # A Bezier curve with its two handles.
    $curve = Shapes @((Path 'M8 58 C40 58 24 12 56 12 L56 6 C16 6 34 52 8 52 Z'))
    $arms = Shapes @((Strip 8 55 36 55 3), (Strip 56 9 28 9 3))
    $ends = Shapes @((Circ 8 55 5), (Circ 56 9 5), (Circ 38 55 5.5), (Circ 26 9 5.5))
    Unite (@($curve[0]) + $arms + $ends) | Out-Null
}

$script:CameraRailIcons = 'camera-rail', 'look-through', 'curve'
