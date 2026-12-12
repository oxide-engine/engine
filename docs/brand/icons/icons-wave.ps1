# The icons of the waveform editor. Same style as build.ps1.

# Bars of a waveform, symmetric around y = 32: pairs of x and height.
function WaveBars($pairs, $width = 5) {
    foreach ($bar in $pairs) { Box $bar[0] (32 - $bar[1] / 2) $width $bar[1] ($width / 2) }
}
# The document: a waveform that rises and fades away.
function Icon-waveform {
    Unite (Shapes (WaveBars @(@(3, 10), @(11.5, 26), @(20, 42), @(28.5, 54), @(37, 38), @(45.5, 22), @(54, 10)) 6)) | Out-Null
}
# Two brackets that keep the middle of the sound.
function Icon-wave-trim {
    $left = Path 'M4 6 L18 6 L18 12 L10 12 L10 52 L18 52 L18 58 L4 58 Z'
    $right = Path 'M60 6 L46 6 L46 12 L54 12 L54 52 L46 52 L46 58 L60 58 Z'
    Unite (Shapes (@($left, $right) + (WaveBars @(@(17, 14), @(25, 32), @(33.5, 24), @(42, 12))))) | Out-Null
}
# A cue point: a flag on its line.
function Icon-wave-marker {
    $flag = Path 'M14 6 L48 6 C51 6 52.5 9 50.5 11.5 L43 20 L50.5 28.5 C52.5 31 51 34 48 34 L14 34 Z'
    Unite (Shapes @((Box 12 4 6 56 3), $flag)) | Out-Null
}
# A part of the sound between two edges, with the arrow that brings it back.
function Icon-wave-loop-region {
    $arrow = @((Path 'M8 20 L8 14 C8 9 11 6 16 6 L42 6 L42 0 L56 10 L42 20 L42 14 L16 14 L16 20 Z'))
    $edges = @((Box 6 28 5 32 2.5), (Box 53 28 5 32 2.5))
    $bars = foreach ($bar in @(@(17, 12), @(25.5, 26), @(34, 20), @(42.5, 10))) { Box $bar[0] (44 - $bar[1] / 2) 5 $bar[1] 2.5 }
    Unite (Shapes ($arrow + $edges + $bars)) | Out-Null
}
# A wave that crosses the line of silence, with a dot on the crossing.
function Icon-wave-zero {
    $wave = Path 'M4 30 C8 2 26 2 32 28 C37 50 50 50 54 34 L60 34 C56 62 32 62 26 32 C22 14 13 14 10 30 Z'
    $shapes = Shapes @((Box 2 29.5 60 5 2.5), $wave)
    $body = Unite $shapes
    $gap = Shapes @((Circ 29 32 11))
    $cut = Minus @($body, $gap[0])
    $dot = Shapes @((Circ 29 32 7))
    Unite @($cut, $dot[0]) | Out-Null
}

$script:WaveIcons = 'waveform', 'wave-trim', 'wave-marker', 'wave-loop-region', 'wave-zero'
