# Le icone del terreno: il pannello Landscape e i suoi strumenti.
# Un profilo di terreno in basso, e sopra ciò che lo strumento gli fa.
function Icon-terrain {
    $m = Shapes @((Path 'M2 54 L22 16 Q25 11 28 16 L38 34 L42 28 Q45 24 48 28 L62 54 Q62 56 60 56 L4 56 Q2 56 2 54 Z'))
    # La neve sulla cima, staccata dal resto.
    $cut = Shapes @((Path 'M14 31 L21 35 L26 29 L31 35 L36 30 L39 36 L31 41 L26 35 L21 41 L11 36 Z'))
    Minus @($m[0], $cut[0]) | Out-Null
}
function Icon-terrain-raise {
    Unite (Shapes @((Path 'M2 58 C16 58 20 38 32 38 C44 38 48 58 62 58 Z'), (Path 'M32 3 L46 18 L18 18 Z'), (Box 28 16 8 16 2))) | Out-Null
}
function Icon-terrain-lower {
    Unite (Shapes @((Path 'M2 38 C16 38 20 52 32 52 C44 52 48 38 62 38 L62 60 L2 60 Z'), (Path 'M32 44 L46 28 L18 28 Z'), (Box 28 6 8 24 2))) | Out-Null
}
function Icon-terrain-smooth {
    # Una cresta che diventa una curva dolce.
    Unite (Shapes @((Path 'M2 60 L2 44 C20 44 24 30 38 30 C50 30 54 44 62 44 L62 60 Z'), (Path 'M4 26 L14 10 L22 22 L32 6 L42 18 L38 22 L32 14 L22 30 L14 18 L8 29 Z'))) | Out-Null
}
function Icon-terrain-flatten {
    $slab = Shapes @((Box 4 40 56 18 3))
    $plate = Shapes @((Box 10 28 44 7 3), (Box 28 8 8 22 2), (Box 20 6 24 7 3))
    Unite (@($slab) + $plate) | Out-Null
}
function Icon-terrain-noise {
    Unite (Shapes @((Path 'M2 58 L2 46 L10 30 L16 40 L24 14 L32 36 L38 24 L44 38 L52 18 L58 40 L62 34 L62 58 Z'))) | Out-Null
}
function Icon-terrain-ramp {
    # Due punti e la salita che li unisce.
    $hill = Shapes @((Path 'M2 58 L2 50 L14 50 L48 24 L62 24 L62 58 Z'))
    $points = Shapes @((Circ 10 36 6), (Circ 48 10 6), (Strip 10 36 48 10 4))
    Unite (@($hill) + $points) | Out-Null
}
function Icon-terrain-paint {
    $brush = Shapes @((Path 'M56 4 Q62 4 60 10 L38 38 L27 28 Z'))
    $tip = Shapes @((Path 'M24 31 L35 41 C34 54 22 60 6 58 C13 54 12 48 13 42 C14 36 18 32 24 31 Z'))
    Unite (@($brush) + $tip) | Out-Null
}
function Icon-foliage {
    # Una foglia con la nervatura.
    $leaf = Shapes @((Path 'M58 6 C60 34 50 54 28 54 C14 54 8 44 10 34 C13 16 34 10 58 6 Z'))
    $vein = Shapes @((Path 'M8 57 C18 40 28 30 46 18 L47 20 C32 32 24 42 14 60 Z'))
    $cut = Minus @($leaf[0], $vein[0])
    Unite @($cut, (Shapes @((Path 'M4 60 C8 54 11 50 14 46 L17 49 C13 54 11 58 9 62 Z')))[0]) | Out-Null
}

$script:TerrainIcons = 'terrain', 'terrain-raise', 'terrain-lower', 'terrain-smooth', 'terrain-flatten', 'terrain-noise', 'terrain-ramp',
'terrain-paint', 'foliage'
