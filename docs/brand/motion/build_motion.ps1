# Costruisce le animazioni del marchio con EffectCraft (effectcraft-cli) a partire dai pezzi
# SVG generati da VectorCraft, e le esporta:
#   oxide-reveal.mp4 / .webm   apparizione del logo su nero (4.5 s, 1920x1080, 60 fps)
#   oxide-reveal-end.png       ultimo fotogramma
#   splash-loop.mp4 / .webm    fondo animato della splash, loop perfetto di 4 s
#   splash.png, splash@2x.png  splash ferma a 960x540 e 1920x1080
# Restano anche i progetti .ecproj, apribili e modificabili in EffectCraft.
$ErrorActionPreference = 'Stop'
$ec = 'C:\Program Files\EffectCraft\effectcraft-cli.exe'
$here = $PSScriptRoot
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'oxide-motion'
New-Item -ItemType Directory -Force $tmp | Out-Null

& "$here\gen_pieces.ps1"

# Gli script di EffectCraft leggono solo dalla cartella del progetto: i pezzi vanno incorporati.
$svgs = @{}
Get-ChildItem "$here\pieces" -Filter *.svg | ForEach-Object { $svgs[$_.BaseName] = Get-Content $_.FullName -Raw }
$head = "var SVG = $($svgs | ConvertTo-Json -Compress);`nvar LAYOUT = $(Get-Content "$here\pieces\layout.json" -Raw);`n"
$lib = Get-Content "$here\lib.jsx" -Raw

function Build($name, $script) {
    $jsx = "$tmp\$name.jsx"
    Set-Content $jsx ($head + $lib + (Get-Content "$here\$script" -Raw)) -Encoding utf8
    & $ec --empty --save-as "$here\$name.ecproj" script $jsx
    if ($LASTEXITCODE) { throw "EffectCraft non ha costruito $name" }
}
function Render($project, [string[]]$arguments) {
    & $ec --project "$here\$project.ecproj" @arguments
    if ($LASTEXITCODE) { throw "EffectCraft non ha esportato da $project" }
}

Build 'oxide-reveal' 'reveal.jsx'
Render 'oxide-reveal' @('render', '--comp', 'Logo Reveal', '--out', "$here\oxide-reveal.mp4", '--format', 'h264', '--quality', 'best')
Render 'oxide-reveal' @('render', '--comp', 'Logo Reveal', '--out', "$here\oxide-reveal.webm", '--format', 'webm', '--quality', 'best')
Render 'oxide-reveal' @('render-frame', '--comp', 'Logo Reveal', '--time', '4.49', '--out', "$here\oxide-reveal-end.png")

Build 'splash' 'splash.jsx'
Render 'splash' @('render', '--comp', 'Splash', '--out', "$here\splash-loop.mp4", '--format', 'h264', '--quality', 'best')
Render 'splash' @('render', '--comp', 'Splash', '--out', "$here\splash-loop.webm", '--format', 'webm', '--quality', 'best')
Render 'splash' @('render-frame', '--comp', 'Splash', '--time', '1.3', '--out', "$here\splash@2x.png")
Render 'splash' @('render-frame', '--comp', 'Splash', '--time', '1.3', '--scale', '0.5', '--out', "$here\splash.png")

# I livelli che l'editor compone da sé (crates/oxide_editor/src/splash.rs), a 1920x1080:
# la finestra è 960x540 logici, quindi sono nitidi fino a una scala del 200%.
$assets = Join-Path $here '..\..\..\crates\oxide_editor\assets\brand'
New-Item -ItemType Directory -Force $assets | Out-Null
Render 'splash' @('render-frame', '--comp', 'Splash Background', '--time', '0', '--out', "$assets\splash-background.png")
# Il bagliore è tutto sfumato: a metà risoluzione è identico e pesa un quarto.
Render 'splash' @('render-frame', '--comp', 'Splash Glow', '--time', '0', '--scale', '0.5', '--transparent', '--out', "$assets\splash-glow.png")
Render 'splash' @('render-frame', '--comp', 'Splash Logo', '--time', '0', '--transparent', '--out', "$assets\splash-logo.png")
