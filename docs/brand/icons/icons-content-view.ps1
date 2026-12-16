# The Content Browser: its two views and New Folder; Edit Pivot. Same style as build.ps1: filled, rounded
# shapes cut with the Pathfinder, one colour.
function Icon-content-list {
    # Three rows, each a small square and a bar.
    $rows = Shapes @(
        (Box 6 8 11 11 3), (Box 22 10 36 7 3),
        (Box 6 27 11 11 3), (Box 22 29 36 7 3),
        (Box 6 46 11 11 3), (Box 22 48 36 7 3))
    Unite $rows | Out-Null
}

function Icon-content-tiles {
    # Four big tiles.
    $tiles = Shapes @((Box 6 6 23 23 5), (Box 35 6 23 23 5), (Box 6 35 23 23 5), (Box 35 35 23 23 5))
    Unite $tiles | Out-Null
}

function Icon-folder-new {
    # The folder of the Content Browser with a plus cut out of its body.
    $all = Shapes @((Path 'M4 12 L24 12 L30 18 L60 18 L60 54 L4 54 Z'))
    $tab = Shapes @((Box 4 24 56 4))
    $plus = Shapes @((Box 29 31 6 20 2), (Box 22 38 20 6 2))
    Minus (@($all[0], $tab[0]) + $plus) | Out-Null
}

function Icon-edit-pivot {
    # A model's origin: a ring with the cross of the axes through it.
    $ring = Shapes @((Circ 32 32 20))
    $hole = Shapes @((Circ 32 32 14))
    $ringOnly = Minus @($ring[0], $hole[0])
    $cross = Shapes @((Box 29 4 6 56 3), (Box 4 29 56 6 3))
    $dot = Shapes @((Circ 32 32 6))
    Unite (@($ringOnly) + $cross + $dot) | Out-Null
}

$script:ContentViewIcons = 'content-list', 'content-tiles', 'folder-new', 'edit-pivot'
