# Genera i comandi VectorCraft per il logo di OxideEngine: monogramma OE.
# Un disco color ruggine con un foro tondo (la O) e quattro feritoie orizzontali
# chiuse dentro il disco: i tre bracci tra le feritoie formano la E.
# Concept da Grok Imagine, ricostruito in vettoriale con i Pathfinder di VectorCraft.
#
# Uso:
#   .\gen_logo.ps1 -Out mark.jsonl [-Color '#111111'] [-Bg none|icon|white|black]
#   vectorcraft-cli run --commands mark.jsonl --export oxide-mark.svg
# -Bg: senza fondo, quadrato scuro arrotondato, fondo bianco, fondo nero.
param([string]$Out, [string]$Color = '#DB4316',
      [ValidateSet('none', 'icon', 'white', 'black')][string]$Bg = 'none')
. "$PSScriptRoot\common.ps1"

Add 'file.new' @{ width = 512; height = 512; units = 'Pixels'; name = 'OxideEngine' } | Out-Null
switch ($Bg) {
    'icon' { Rect 0 0 512 512 $Brand.Dark 112 }
    'white' { Rect 0 0 512 512 $Brand.White }
    'black' { Rect 0 0 512 512 '#000000' }
}
# Senza fondo il disco riempie la tela; con il fondo lascia margine.
Mark 256 256 $(if ($Bg -eq 'none') { 240 } else { 184 }) $Color
Save $Out
