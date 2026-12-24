# The icons of the files a project has beside its assets. Same style as
# build.ps1: filled, rounded shapes cut with the Pathfinder, one colour.
function Icon-logs-folder {
    # A folder with the lines of a log cut into it.
    $folder = Unite (Shapes @((Box 4 10 26 16 5), (Box 4 17 56 38 6)))
    $lines = Shapes @((Box 13 27 38 5 2.5), (Box 13 36 28 5 2.5), (Box 13 45 34 5 2.5))
    Minus (@($folder) + $lines) | Out-Null
}

function Icon-readme {
    # An open book: two pages that meet at the spine, with lines of text.
    $pages = Shapes @(
        (Path 'M31 15 C25 10 15 9 6 11 C4.8 11.3 4 12.3 4 13.5 V48 C4 50 5.6 51.3 7.5 51 C16 49.5 25 50.5 31 55 Z'),
        (Path 'M35 15 C41 10 51 9 60 11 C61.2 11.3 62 12.3 62 13.5 V48 C62 50 60.4 51.3 58.5 51 C50 49.5 41 50.5 35 55 Z')
    )
    $lines = Shapes @((Box 10 19 15 5 2.5 6), (Box 10 29 15 5 2.5 6), (Box 41 19 15 5 2.5 -6), (Box 41 29 15 5 2.5 -6), (Box 41 39 10 5 2.5 -6))
    Minus (@(Unite $pages) + $lines) | Out-Null
}

function Icon-change-mesh {
    # A cube that becomes a sphere: the two shapes and the arrows between them.
    Shapes @(
        (Box 5 33 26 26 5),
        (Circ 46 18 14),
        (Path 'M7 26 V20 C7 13 12 8 19 8 H21 V3.5 C21 2.2 22.5 1.5 23.5 2.4 L31 9.4 C31.8 10.1 31.8 11.4 31 12.1 L23.5 19.1 C22.5 20 21 19.3 21 18 V14 H19 C15.5 14 13 16.5 13 20 V26 Z'),
        (Path 'M59 38 V44 C59 51 54 56 47 56 H45 V60.5 C45 61.8 43.5 62.5 42.5 61.6 L35 54.6 C34.2 53.9 34.2 52.6 35 51.9 L42.5 44.9 C43.5 44 45 44.7 45 46 V50 H47 C50.5 50 53 47.5 53 44 V38 Z')
    ) | Out-Null
}

function Icon-changelog {
    # The lines of a list, and the spark of what is new.
    Shapes @(
        (Path 'M47 3 C48.8 13.5 53.5 18.2 64 20 C53.5 21.8 48.8 26.5 47 37 C45.2 26.5 40.5 21.8 30 20 C40.5 18.2 45.2 13.5 47 3 Z'),
        (Box 3 10 23 8 4), (Box 3 28 30 8 4), (Box 3 46 50 8 4)
    ) | Out-Null
}

function Icon-project-settings {
    # The folder of a project, with two sliders cut in it.
    $folder = Shapes @((Path 'M4 14 C4 11.2 6.2 9 9 9 H23 L30 17 H55 C57.8 17 60 19.2 60 22 V50 C60 52.8 57.8 55 55 55 H9 C6.2 55 4 52.8 4 50 Z'))
    $cuts = Shapes @((Box 12 27.5 40 4 2), (Circ 39 29.5 5.5), (Box 12 41.5 40 4 2), (Circ 24 43.5 5.5))
    Minus (@($folder[0]) + $cuts) | Out-Null
}

$script:ProjectIcons = 'logs-folder', 'readme', 'change-mesh', 'changelog', 'project-settings'
