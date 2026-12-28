#Requires -Version 7
<#
.SYNOPSIS
Builds the two programs of materia.oxideengine.com, the Materia Editor and the live
material, and puts them in web-materia/public/app.

.DESCRIPTION
oxide_materia_web (GPUI) and oxide_materia_preview (Bevy) are compiled for the browser
with the profile `web`, then wasm-bindgen writes the JavaScript around them. Next to each
goes a manifest.json: the names, the size (for the progress) and a version that changes
with the content (for the cache of the browser).

Needs the target wasm32-unknown-unknown (rustup target add) and the wasm-bindgen of the
version in Cargo.lock:

  cargo install wasm-bindgen-cli --version <version> --locked --root <folder>

.EXAMPLE
pwsh tools/web/build.ps1 -Bindgen B:/tools/bin/wasm-bindgen.exe
#>
param(
    # Which one: both if not said.
    [ValidateSet('editor', 'preview')][string[]]$Program = @('editor', 'preview'),
    # The wasm-bindgen to use: by default the one on the path.
    [string]$Bindgen = 'wasm-bindgen',
    # wasm-opt of Binaryen, if there is one: smaller files.
    [string]$WasmOpt = '',
    # To try a change: larger and slower programs, with the names of the functions in the errors, built in a fraction of
    # the time. Not for the site.
    [switch]$Dev,
    # Where they go.
    [string]$Out = (Join-Path $PSScriptRoot '../../web-materia/public/app')
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '../..')
$crates = @{ editor = 'oxide_materia_web'; preview = 'oxide_materia_preview' }

$locked = (Select-String -Path (Join-Path $root 'Cargo.lock') -Pattern 'name = "wasm-bindgen"' -Context 0, 1).Context.PostContext[0] -replace '.*"(.*)".*', '$1'
$found = (& $Bindgen --version) -replace '^wasm-bindgen ', ''
if ($found -ne $locked) { throw "wasm-bindgen is $found, Cargo.lock wants $locked" }

foreach ($name in $Program) {
    $crate = $crates[$name]
    Push-Location $root
    try {
        $how = $Dev ? @('--profile', 'dev', '--config', 'profile.dev.debug=false') : @('--profile', 'web')
        if ($Dev -and $name -eq 'preview') { $how += @('--features', 'bevy/debug') }
        cargo build @how --target wasm32-unknown-unknown -p $crate
        if ($LASTEXITCODE) { throw "cargo build of $crate failed" }
        $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    }
    finally { Pop-Location }

    $folder = Join-Path $Out $name
    New-Item -ItemType Directory -Force $folder | Out-Null
    $built = $Dev ? 'debug' : 'web'
    $strip = $Dev ? @() : @('--remove-name-section', '--remove-producers-section')
    & $Bindgen --target web --no-typescript @strip --out-dir $folder --out-name "materia_$name" (Join-Path $target "wasm32-unknown-unknown/$built/$crate.wasm")
    if ($LASTEXITCODE) { throw "wasm-bindgen of $crate failed" }

    $wasm = Join-Path $folder "materia_${name}_bg.wasm"
    if ($WasmOpt) {
        & $WasmOpt -Os --all-features $wasm -o $wasm
        if ($LASTEXITCODE) { throw "wasm-opt of $crate failed" }
    }
    # The module says too: a change in the JavaScript alone must reach the reader.
    $hash = [Security.Cryptography.SHA256]::HashData([IO.File]::ReadAllBytes($wasm) + [IO.File]::ReadAllBytes((Join-Path $folder "materia_$name.js")))
    [ordered]@{
        module  = "materia_$name.js"
        wasm    = "materia_${name}_bg.wasm"
        bytes   = (Get-Item $wasm).Length
        version = [Convert]::ToHexString($hash).Substring(0, 12).ToLowerInvariant()
    } | ConvertTo-Json | Set-Content (Join-Path $folder 'manifest.json')
    '{0}: {1:N1} MB' -f $name, ((Get-Item $wasm).Length / 1MB)
}
