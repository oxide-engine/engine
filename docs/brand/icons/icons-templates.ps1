# The icon of project templates (Project Browser, New Project). Same style as
# build.ps1: filled, rounded shapes cut with the Pathfinder, one colour.
function Icon-project-template {
    # A stack of two cards; the front one shows a picture (a hill and a sun),
    # like the template previews.
    $back = Shapes @((Box 14 6 46 38 5))
    $gap = Shapes @((Box 0 12 54 50 8))
    $b = Minus @($back[0], $gap[0])
    $front = Shapes @((Box 4 17 46 41 5))
    $cuts = Shapes @((Circ 37 29 5), (Path 'M9 52 L21 34 L29 44 L35 38 L45 52 Z'))
    $f = Minus (@($front[0]) + $cuts)
    Unite @($b, $f) | Out-Null
}

$script:TemplateIcons = 'project-template'
