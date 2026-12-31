# The icons of the viewport visualizers. Same style as build.ps1: filled,
# rounded shapes, one colour.
function Icon-overview-final {
    # The Overview layout: a row of tiles above and below, the final image in the middle.
    $tiles = Shapes @(
        (Box 4 4 16 11 2), (Box 24 4 16 11 2), (Box 44 4 16 11 2),
        (Box 4 49 16 11 2), (Box 24 49 16 11 2), (Box 44 49 16 11 2)
    )
    $final = Shapes @((Box 12 19 40 26 3))
    Unite ($tiles + $final) | Out-Null
}

# Shader Complexity: three bars rising, cheap to expensive.
function Icon-shader-complexity {
    Unite (Shapes @((Box 6 38 14 20 3), (Box 25 24 14 34 3), (Box 44 6 14 52 3))) | Out-Null
}

# Virtual Shadow Map: an object, and behind it its shadow made of pages.
function Icon-virtual-shadow {
    $parts = @((Box 4 4 32 32 5))
    foreach ($x in 18, 29, 40, 51) {
        foreach ($y in 18, 29, 40, 51) {
            if ($x -ge 40 -or $y -ge 40) { $parts += Box $x $y 9 9 1.5 }
        }
    }
    Unite (Shapes $parts) | Out-Null
}

$script:VisualizeIcons = 'overview-final', 'shader-complexity', 'virtual-shadow'
