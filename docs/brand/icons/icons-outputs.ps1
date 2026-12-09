# The icons of the Live outputs: the Outputs panel, show mode, recording,
# warp handles, Spout. Same style as build.ps1: filled, rounded shapes cut
# with the Pathfinder, one colour.
function Icon-outputs {
    # Two screens side by side, the second one a little behind.
    $back = Shapes @((Box 26 8 34 24 4))
    $backHole = Shapes @((Box 31 13 24 14 1))
    $b = Minus @($back[0], $backHole[0])
    $front = Shapes @((Box 4 22 38 28 4))
    $frontHole = Shapes @((Box 9 27 28 18 1))
    $f = Minus @($front[0], $frontHole[0])
    $stand = Shapes @((Box 19 50 8 6 1), (Box 13 55 20 5 2))
    Unite (@($b, $f) + $stand) | Out-Null
}
function Icon-show-mode {
    # A screen with the play triangle: the show runs on the outputs.
    $frame = Shapes @((Box 2 8 60 40 5))
    $hole = Shapes @((Box 7 13 50 30 2))
    $f = Minus @($frame[0], $hole[0])
    $play = Shapes @((Path 'M26 19 L42 28 L26 37 Z'))
    $stand = Shapes @((Box 28 48 8 6 1), (Box 18 54 28 6 3))
    Unite (@($f) + $play + $stand) | Out-Null
}
function Icon-show-launch {
    # A window with an arrow out of its corner: the show runs on its own.
    $frame = Shapes @((Box 4 14 44 44 5))
    $hole = Shapes @((Box 9 19 34 34 2))
    $f = Minus @($frame[0], $hole[0])
    $gap = Shapes @((Box 30 8 30 26 0))
    $g = Minus @($f, $gap[0])
    $arrow = Shapes @((Strip 24 40 54 10 6), (Path 'M36 6 L58 6 L58 28 Z'))
    Unite (@($g) + $arrow) | Out-Null
}
function Icon-record {
    # The record button: a dot in a ring.
    $ring = Shapes @((Circ 32 32 28))
    $hole = Shapes @((Circ 32 32 22))
    $r = Minus @($ring[0], $hole[0])
    $dot = Shapes @((Circ 32 32 15))
    Unite (@($r) + $dot) | Out-Null
}
function Icon-warp {
    # A keystoned picture with its four corner handles.
    $quad = Shapes @((Path 'M12 14 L54 8 L58 56 L6 50 Z'))
    $inner = Shapes @((Path 'M17 19 L49 14.5 L52.5 50.5 L11.5 46 Z'))
    $q = Minus @($quad[0], $inner[0])
    $handles = Shapes @((Circ 12 14 7), (Circ 54 8 7), (Circ 58 56 7), (Circ 6 50 6))
    Unite (@($q) + $handles) | Out-Null
}
function Icon-spout {
    # Two pictures handing one to the other: a frame, an arrow, a frame.
    $a = Shapes @((Box 2 10 30 24 4))
    $aHole = Shapes @((Box 7 15 20 14 1))
    $ra = Minus @($a[0], $aHole[0])
    $b = Shapes @((Box 32 30 30 24 4))
    $bHole = Shapes @((Box 37 35 20 14 1))
    $rb = Minus @($b[0], $bHole[0])
    $arrow = Shapes @((Strip 22 40 22 54 6), (Strip 22 51 30 51 6), (Path 'M28 44 L36 51 L28 58 Z'))
    Unite (@($ra, $rb) + $arrow) | Out-Null
}

$script:OutputIcons = 'outputs', 'show-mode', 'show-launch', 'record', 'warp', 'spout'
