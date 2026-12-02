# Genera i comandi VectorCraft per il logo con la scritta "OxideEngine" (Lato Bold + Light).
#   -Layout horizontal  segno a sinistra, scritta a destra
#   -Layout stacked     segno sopra, scritta sotto, centrati
#   -Layout text        solo la scritta
# Senza fondo la tela è stretta sull'inchiostro; con il fondo c'è un margine attorno.
param([string]$Out,
      [ValidateSet('horizontal', 'stacked', 'text')][string]$Layout = 'horizontal',
      [string]$MarkColor = '#DB4316', [string]$TextColor = '#1A1715',
      [ValidateSet('none', 'dark', 'white', 'black')][string]$Bg = 'none')
. "$PSScriptRoot\common.ps1"

$pad = if ($Bg -eq 'none') { 0 } else { 128 }

switch ($Layout) {
    'horizontal' {
        $D = 256; $size = 174; $gap = 70
        $inkW = $Word.Width * $size
        $W = 2 * $pad + $D + $gap + $inkW; $H = 2 * $pad + $D
        $cy = $pad + $D / 2
        # Linea di base scelta perché le maiuscole stiano a metà del disco.
        $base = $cy + $Word.Cap * $size / 2
        $tx = $pad + $D + $gap - $Word.Left * $size
    }
    'stacked' {
        $D = 300; $size = 174; $gap = 64
        $inkW = $Word.Width * $size
        $W = 2 * $pad + $inkW; $H = 2 * $pad + $D + $gap + ($Word.Ascent + $Word.Descent) * $size
        $cy = $pad + $D / 2
        $base = $pad + $D + $gap + $Word.Ascent * $size
        $tx = $pad - $Word.Left * $size
    }
    'text' {
        $size = 200
        $W = 2 * $pad + $Word.Width * $size; $H = 2 * $pad + ($Word.Ascent + $Word.Descent) * $size
        $base = $pad + $Word.Ascent * $size
        $tx = $pad - $Word.Left * $size
    }
}
$W = [math]::Ceiling($W); $H = [math]::Ceiling($H)

Add 'file.new' @{ width = $W; height = $H; units = 'Pixels'; name = 'OxideEngine' } | Out-Null
switch ($Bg) {
    'dark' { Rect 0 0 $W $H $Brand.Dark }
    'white' { Rect 0 0 $W $H $Brand.White }
    'black' { Rect 0 0 $W $H '#000000' }
}
if ($Layout -ne 'text') { Mark ($(if ($Layout -eq 'stacked') { $W / 2 } else { $pad + $D / 2 })) $cy ($D / 2) $MarkColor }
Wordmark $tx $base $size $TextColor
Save $Out
