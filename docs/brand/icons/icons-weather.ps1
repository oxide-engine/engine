# The icons of the weather (docs/weather.md): one per engine preset, the Weather
# Preset and Climate assets, Preview Weather in the viewport, and the particle modules
# the weather brought (Camera Box, Ground Surface, Wind). Same style as build.ps1:
# filled shapes, one colour (the editor tints them; the weather is blue, the Sky family).
# Drawn here; Meteocons (MIT) was only a reference for which shapes read as which weather.

# A cloud of three puffs on a flat base, at (x, y) with scale s (64 units wide at s = 1).
function CloudParts($x, $y, $s) {
    @(
        (Circ ($x + 20 * $s) ($y + 30 * $s) (11 * $s)),
        (Circ ($x + 34 * $s) ($y + 22 * $s) (15 * $s)),
        (Circ ($x + 47 * $s) ($y + 31 * $s) (10 * $s)),
        (Box ($x + 9 * $s) ($y + 30 * $s) (48 * $s) (11 * $s) (5.5 * $s))
    )
}
function Cloud($x, $y, $s) { Unite (Shapes (CloudParts $x $y $s)) }
# The sun: a disc and eight short rays.
function SunParts($cx, $cy, $r) {
    $parts = @((Circ $cx $cy $r))
    foreach ($a in 0, 45, 90, 135, 180, 225, 270, 315) {
        $rad = $a * [math]::PI / 180
        $len = $r * 0.75
        $parts += Box ($cx + ($r * 1.75) * [math]::Sin($rad) - 2.5) ($cy - ($r * 1.75) * [math]::Cos($rad) - $len / 2) 5 $len 2.5 $a
    }
    $parts
}
# Drops under a cloud: short slanted strips.
function Drops($xs, $y, $len) {
    $parts = @()
    foreach ($x in $xs) { $parts += Strip $x $y ($x - 3) ($y + $len) 4.5 }
    $parts
}
function Flakes($points) {
    $parts = @()
    foreach ($p in $points) { $parts += Star $p[0] $p[1] 4.5 1.8 6 0 }
    $parts
}

function Icon-weather-clear { Unite (Shapes (SunParts 32 32 12)) | Out-Null }
function Icon-weather-partly_cloudy {
    $sun = Unite (Shapes (SunParts 22 20 8))
    $gap = Unite (Shapes (CloudParts 6 18 0.95))
    $cut = Minus @($sun, $gap)
    $cloud = Cloud 10 22 0.85
    Unite @($cut, $cloud) | Out-Null
}
function Icon-weather-cloudy { Cloud 0 8 1.0 | Out-Null }
function Icon-weather-overcast {
    $back = Cloud 10 0 0.8
    $gap = Unite (Shapes (CloudParts (-3) 12 1.0))
    $rest = Minus @($back, $gap)
    $front = Cloud 0 16 0.9
    Unite @($rest, $front) | Out-Null
}
function Icon-weather-foggy {
    $cloud = Cloud 4 (-2) 0.85
    $bars = Shapes @((Box 6 44 52 5 2.5), (Box 12 53 40 5 2.5))
    Unite (@($cloud) + $bars) | Out-Null
}
function Icon-weather-light_rain {
    $cloud = Cloud 2 (-4) 0.9
    $d = Shapes (Drops @(24, 40) 44 10)
    Unite (@($cloud) + $d) | Out-Null
}
function Icon-weather-rain {
    $cloud = Cloud 2 (-6) 0.9
    $d = Shapes (Drops @(18, 31, 44) 42 16)
    Unite (@($cloud) + $d) | Out-Null
}
function Icon-weather-thunderstorm {
    $cloud = Cloud 2 (-6) 0.9
    $gap = Shapes @((Path 'M28 30 L20 48 L30 48 L24 62 L44 40 L33 40 L40 30 Z'))
    $rest = Minus @($cloud, $gap[0])
    $bolt = Shapes @((Path 'M31 34 L24 47 L33 47 L28 59 L41 43 L32 43 L37 34 Z'))
    Unite @($rest, $bolt[0]) | Out-Null
}
function Icon-weather-light_snow {
    $cloud = Cloud 2 (-4) 0.9
    $d = Shapes (Flakes @(@(24, 51), @(40, 51)))
    Unite (@($cloud) + $d) | Out-Null
}
function Icon-weather-snow {
    $cloud = Cloud 2 (-6) 0.9
    $d = Shapes (Flakes @(@(18, 48), @(32, 56), @(46, 48)))
    Unite (@($cloud) + $d) | Out-Null
}
function Icon-weather-blizzard {
    $cloud = Cloud 2 (-8) 0.9
    $streaks = Shapes @((Strip 8 44 30 40 4), (Strip 20 56 50 50 4))
    $f = Shapes (Flakes @(@(44, 40), @(14, 56)))
    Unite (@($cloud) + $streaks + $f) | Out-Null
}
function Icon-weather-dust {
    $bars = Shapes @((Box 6 18 40 6 3), (Box 16 30 42 6 3), (Box 4 42 34 6 3))
    $grains = Shapes @((Circ 54 21 3), (Circ 8 33 3), (Circ 46 45 3), (Circ 28 54 2.5))
    Unite ($bars + $grains) | Out-Null
}
function Icon-weather-dust_storm {
    $bars = Shapes @((Strip 4 14 56 8 6), (Strip 8 28 60 22 6), (Strip 4 42 52 36 6), (Strip 12 56 48 52 6))
    $grains = Shapes @((Circ 58 40 3), (Circ 6 54 3))
    Unite ($bars + $grains) | Out-Null
}
function Icon-weather-preset {
    # A cloud over three sliders: a set of weather values.
    $cloud = Cloud 6 (-8) 0.8
    $tracks = Shapes @((Box 8 40 48 3 1.5), (Box 8 48 48 3 1.5), (Box 8 56 48 3 1.5))
    $knobs = Shapes @((Circ 20 41.5 4.5), (Circ 42 49.5 4.5), (Circ 30 57.5 4.5))
    Unite (@($cloud) + $tracks + $knobs) | Out-Null
}
function Icon-climate {
    # A thermometer beside a sun: the weather of the seasons.
    $sun = Unite (Shapes (SunParts 42 22 8))
    $tube = Shapes @((Box 12 6 12 38 6), (Circ 18 48 10))
    $glass = Unite $tube
    $mercury = Shapes @((Box 16 22 4 24 2))
    $body = Minus @($glass, $mercury[0])
    Unite @($body, $sun) | Out-Null
}
function Icon-preview-weather {
    # A cloud with an eye cut out of it: the weather as it would look.
    $cloud = Cloud 0 4 1.0
    $eye = Shapes @((Ell 18 27 28 14))
    $ring = Minus @($cloud, $eye[0])
    $pupil = Shapes @((Circ 32 34 4.5))
    Unite @($ring, $pupil[0]) | Out-Null
}
function Icon-fx-camera-box {
    # The frame of a box with particles inside it.
    $frame = Shapes @((Box 6 6 52 52 8))
    $hole = Shapes @((Box 12 12 40 40 4))
    $box = Minus @($frame[0], $hole[0])
    $dots = Shapes @((Circ 24 22 3.5), (Circ 40 30 3.5), (Circ 26 42 3.5), (Circ 44 46 2.5))
    Unite (@($box) + $dots) | Out-Null
}
function Icon-fx-ground-surface {
    # The ground and a splash crown rising from it.
    $ground = Shapes @((Box 4 50 56 7 3))
    $crown = Shapes @((Strip 32 46 32 28 5), (Strip 28 46 16 32 4.5), (Strip 36 46 48 32 4.5), (Circ 32 22 3.5), (Circ 13 28 3), (Circ 51 28 3))
    Unite ($ground + $crown) | Out-Null
}
function Icon-fx-wind {
    # Three gusts with a curl at the end.
    $lines = Shapes @((Box 4 16 40 6 3), (Box 4 30 52 6 3), (Box 4 44 32 6 3))
    $curl = Shapes @((Circ 46 14 7))
    $curl_hole = Shapes @((Circ 46 14 3.5))
    $c = Minus @($curl[0], $curl_hole[0])
    Unite ($lines + @($c)) | Out-Null
}

$script:WeatherIcons = 'weather-clear', 'weather-partly_cloudy', 'weather-cloudy', 'weather-overcast', 'weather-foggy', 'weather-light_rain', 'weather-rain',
    'weather-thunderstorm', 'weather-light_snow', 'weather-snow', 'weather-blizzard', 'weather-dust', 'weather-dust_storm', 'weather-preset', 'climate',
    'preview-weather', 'fx-camera-box', 'fx-ground-surface', 'fx-wind'
