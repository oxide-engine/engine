# The icon of the track timeline: a waveform cut by a section marker with
# its flag, like the deck of a DJ program. Same style as build.ps1.
function Icon-track-timeline {
    # Bars of a waveform, symmetric around the middle.
    # Bars of a waveform, left and right of the marker.
    $bars = @()
    foreach ($bar in @(@(3, 14), @(10, 26), @(17, 18), @(24, 36), @(44, 30), @(51, 20), @(58, 12))) {
        $bars += (Box $bar[0] (40 - $bar[1] / 2) 4.5 $bar[1] 2.25)
    }
    # The marker: a line from the bottom and a flag on top.
    $marker = @((Box 33 8 5 54 2.5), (Path 'M33 4 L52 4 C54.5 4 55.5 6.5 54 8.5 L50 13.5 L54 18.5 C55.5 20.5 54.5 23 52 23 L33 23 Z'))
    Unite (Shapes ($bars + $marker)) | Out-Null
}

$script:TrackIcons = 'track-timeline'
