# The Content Browser's two views. Same style as build.ps1: filled, rounded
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

$script:ContentViewIcons = 'content-list', 'content-tiles'
