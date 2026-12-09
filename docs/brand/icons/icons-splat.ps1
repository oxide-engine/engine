# The Gaussian splat icon (Live phase 6): soft ellipses of different sizes and angles,
# the way a splat cloud is made. Same style as build.ps1: filled shapes, one colour.

# A rotated ellipse as four cubic segments.
function Splat([double]$cx, [double]$cy, [double]$rx, [double]$ry, [double]$deg) {
    $k = 0.5523
    $a = [double]$deg * [math]::PI / 180
    $c = [math]::Cos($a); $s = [math]::Sin($a)
    $p = { param($x, $y) @((F ($cx + $x * $c - $y * $s)), (F ($cy + $x * $s + $y * $c))) }
    $pts = @(
        (& $p $rx 0), (& $p $rx ($ry * $k)), (& $p ($rx * $k) $ry), (& $p 0 $ry),
        (& $p (-$rx * $k) $ry), (& $p (-$rx) ($ry * $k)), (& $p (-$rx) 0),
        (& $p (-$rx) (-$ry * $k)), (& $p (-$rx * $k) (-$ry)), (& $p 0 (-$ry)),
        (& $p ($rx * $k) (-$ry)), (& $p $rx (-$ry * $k)), (& $p $rx 0)
    )
    $f = [Globalization.CultureInfo]::InvariantCulture
    $d = [string]::Format($f, 'M{0} {1}', $pts[0][0], $pts[0][1])
    for ($i = 1; $i -lt 13; $i += 3) {
        $d += [string]::Format($f, ' C{0} {1} {2} {3} {4} {5}', $pts[$i][0], $pts[$i][1], $pts[$i + 1][0], $pts[$i + 1][1], $pts[$i + 2][0], $pts[$i + 2][1])
    }
    Path ($d + ' Z')
}
function Icon-splat {
    Unite (Shapes @(
        (Splat 30 36 18 10 -30),
        (Splat 49 13 9 5 35),
        (Splat 13 14 7 4.5 -15),
        (Splat 53 46 7 4 70),
        (Circ 10 55 4),
        (Circ 33 9 3)
    )) | Out-Null
}

$SplatIcons = @('splat')
