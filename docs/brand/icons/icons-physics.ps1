# The icons of physics. Physics Cube and Physics Sphere of the Add menu: the
# shape up high, with the speed lines of a fall under it. Collision: a shape in
# the cage it collides with. Same style as
# build.ps1: filled shapes, one colour.

# Three speed lines under a falling shape, shortest at the sides.
function Fall-Lines {
    Shapes @((Box 21 50 4 10 2), (Box 30 50 4 13 2), (Box 39 50 4 10 2))
}
function Icon-physics-cube {
    # The cube of Icon-mesh, smaller and higher.
    $hex = Shapes @((Poly 32 24 22 6 0))
    $y = Shapes @((Strip 32 24 32 48 3.5), (Strip 32 24 11.4 12.1 3.5), (Strip 32 24 52.6 12.1 3.5))
    $cube = Minus (@($hex[0]) + $y)
    Unite (@($cube) + (Fall-Lines)) | Out-Null
}
function Icon-physics-sphere {
    # A ball with a highlight cut out, so it does not read as a plain dot.
    $ball = Shapes @((Circ 32 24 21))
    $shine = Shapes @((Path 'M20 22 C20 15 25 10 32 9 L32 14 C28 15 25 18 25 22 Z'))
    $b = Minus @($ball[0], $shine[0])
    Unite (@($b) + (Fall-Lines)) | Out-Null
}

function Icon-collision {
    # A solid ball inside the wire cage that stands for it in the physics.
    $out = Shapes @((Poly 32 32 30 6 0))
    $in = Shapes @((Poly 32 32 24.5 6 0))
    $cage = Minus @($out[0], $in[0])
    $wires = Shapes @((Strip 32 3 32 18 4), (Strip 32 46 32 61 4), (Strip 7 46.4 20 38.9 4), (Strip 57 46.4 44 38.9 4), (Strip 7 17.6 20 25.1 4), (Strip 57 17.6 44 25.1 4))
    $ball = Shapes @((Circ 32 32 10.5))
    Unite (@($cage) + $wires + @($ball[0])) | Out-Null
}

$PhysicsIcons = @('physics-cube', 'physics-sphere', 'collision')
