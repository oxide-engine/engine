# The icon of the OxideEngine Link add-on for Blender: an eye-like ring (a
# model seen in another program) with an arrow leaving it for the editor.
# Same style as build.ps1.
function Icon-blender-link {
    $ring = Shapes @((Circ 24 40 18))
    $hole = Shapes @((Circ 24 40 11))
    $r = Minus @($ring[0], $hole[0])
    $parts = Shapes @((Circ 24 40 6), (Strip 36 28 52 12 7), (Path 'M60 4 L57 21 L43 7 Z'))
    Unite @($r, $parts[0], $parts[1], $parts[2]) | Out-Null
}

$script:BlenderIcons = 'blender-link'
