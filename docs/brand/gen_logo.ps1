# Generates the VectorCraft commands for the OxideEngine logo: the OE monogram.
# A rust-coloured disc with a round hole (the O) and four horizontal slots
# closed inside the disc: the three arms between the slots form the E.
# Concept from Grok Imagine, rebuilt as vectors with VectorCraft's Pathfinder.
#
# Usage:
#   .\gen_logo.ps1 -Out mark.jsonl [-Color '#111111'] [-Bg none|icon|white|black]
#   vectorcraft-cli run --commands mark.jsonl --export oxide-mark.svg
# -Bg: no background, rounded dark square, white background, black background.
param([string]$Out, [string]$Color = '#DB4316',
      [ValidateSet('none', 'icon', 'white', 'black')][string]$Bg = 'none')
. "$PSScriptRoot\common.ps1"

Add 'file.new' @{ width = 512; height = 512; units = 'Pixels'; name = 'OxideEngine' } | Out-Null
switch ($Bg) {
    'icon' { Rect 0 0 512 512 $Brand.Dark 112 }
    'white' { Rect 0 0 512 512 $Brand.White }
    'black' { Rect 0 0 512 512 '#000000' }
}
# Without a background the disc fills the canvas; with one it leaves a margin.
Mark 256 256 $(if ($Bg -eq 'none') { 240 } else { 184 }) $Color
Save $Out
