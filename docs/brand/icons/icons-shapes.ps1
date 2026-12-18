# The icons of the basic shapes of the Add menu (Cube, Sphere, Plane, Cylinder,
# Capsule): each one its own shape, seen from slightly above, with the faces or
# the volume read through thin gaps, as in Icon-mesh. Same style as build.ps1:
# filled shapes, one colour (the editor tints them).

function Icon-shape-cube {
    # The cube of Icon-mesh: a hexagon split into three faces by a Y.
    $hex = Shapes @((Poly 32 32 28 6 0))
    $y = Shapes @((Strip 32 32 32 62 4), (Strip 32 32 6 17 4), (Strip 32 32 58 17 4))
    Minus (@($hex[0]) + $y) | Out-Null
}
function Icon-shape-sphere {
    # A ball with its equator as a thin curved gap and a highlight cut out.
    $ball = Shapes @((Circ 32 32 27))
    $outer = Shapes @((Ell 3 27 58 18))
    $inner = Shapes @((Ell 3 23 58 18))
    $equator = Minus @($outer[0], $inner[0])
    $shine = Shapes @((Path 'M17 24 C18 16 24 10 31 9 L31 14 C26 15 22 19 21 24 Z'))
    $b = Minus @($ball[0], $equator)
    Minus @($b, $shine[0]) | Out-Null
}
function Icon-shape-plane {
    # A flat square seen from above, as a rhombus split in four tiles.
    $plane = Shapes @((Path 'M2 36 L32 20 L62 36 L32 52 Z'))
    $lines = Shapes @((Strip 17 28 47 44 3), (Strip 47 28 17 44 3))
    Minus (@($plane[0]) + $lines) | Out-Null
}
function Icon-shape-cylinder {
    # The body with its rounded bottom, then the top cap apart from it.
    $body = Unite (Shapes @((Box 10 17 44 31), (Ell 10 38 44 20)))
    $gap = Shapes @((Ell 5 0 54 31))
    $side = Minus @($body, $gap[0])
    $cap = Shapes @((Ell 10 4 44 20))
    Unite @($side, $cap[0]) | Out-Null
}
function Icon-shape-capsule {
    # A pill standing up, with a highlight along its left side.
    $pill = Shapes @((Box 17 3 30 58 15))
    $shine = Shapes @((Box 22 15 5 26 2.5))
    Minus @($pill[0], $shine[0]) | Out-Null
}

$ShapeIcons = @('shape-cube', 'shape-sphere', 'shape-plane', 'shape-cylinder', 'shape-capsule')
