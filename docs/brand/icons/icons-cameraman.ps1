# The icon of the Cameraman camera rig (Add Component): a camera at the end of
# a spring arm, the arm hinged on a pivot. Same style as build.ps1: filled,
# rounded shapes cut with the Pathfinder, one colour.
function Icon-cameraman {
    # The camera: a body with a lens cut out and a hood in front.
    $body = Shapes @((Box 26 6 26 20 5), (Path 'M50 11 L60 6 L60 26 L50 21 Z'))
    $lens = Shapes @((Circ 36 16 4.5))
    $camera = Minus @((Unite $body), $lens[0])
    # The arm, from the pivot up to the bottom of the camera.
    $arm = Shapes @((Strip 14 50 31 26 7.5), (Circ 14 50 8))
    $hole = Shapes @((Circ 14 50 3.5))
    $boom = Minus @((Unite $arm), $hole[0])
    # The ground under the pivot.
    $ground = Shapes @((Box 4 58 36 4 2))
    Unite @($camera, $boom, $ground[0]) | Out-Null
}

$script:CameramanIcons = 'cameraman'
