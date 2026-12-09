# The icons of project-wide search. Same style as build.ps1: filled, rounded
# shapes cut with the Pathfinder, one colour.
function Icon-find-in-project {
    # A page of text with a magnifier over its lower corner.
    $page = Shapes @((Box 6 4 34 46 5))
    $lines = Shapes @((Box 12 12 22 4 2), (Box 12 20 22 4 2), (Box 12 28 14 4 2))
    $p = Minus (@($page[0]) + $lines)
    $clear = Shapes @((Circ 40 40 17))
    $p2 = Minus @($p, $clear[0])
    $ring = Shapes @((Circ 40 40 13))
    $hole = Shapes @((Circ 40 40 8))
    $r = Minus @($ring[0], $hole[0])
    $handle = Shapes @((Strip 49 49 60 60 7))
    Unite @($p2, $r, $handle[0]) | Out-Null
}

$script:FindIcons = 'find-in-project'
