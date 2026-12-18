#Requires -Version 7
<#
.SYNOPSIS
Builds an OxideEngine release from a commit: the binaries, the engine sources
games build against, a smoke test, the portable zip, the symbols and the setup.

.DESCRIPTION
The release is built from a clean worktree of the commit (never from the shared
working folder, where other sessions keep uncommitted changes). The version is
the one in the root Cargo.toml ([workspace.package] version); the build number
(YYYYMMDDHH) reaches the binaries through the OXIDE_BUILD environment variable.

Output, in <WorkRoot>/out/<release>/:
  OxideEngine-<release>-setup.exe    the installer (Inno Setup)
  OxideEngine-<release>-win64.zip    the same files, without installer
  OxideEngine-<release>-symbols.zip  the PDB files, to symbolize crash reports
  release.json                       version, commit and files, read by publish.ps1

<release> is "<version>-build.<build>", for example 0.1.0-build.2026121115.

.EXAMPLE
pwsh tools/release/stage.ps1                 # the tip of dev, build number from the clock
pwsh tools/release/stage.ps1 -Ref 1a2b3c4d   # a given commit
#>
param(
    # Commit (branch, tag or hash) to release.
    [string]$Ref = 'dev',
    # Build number, YYYYMMDDHH.
    [string]$Build = (Get-Date -Format 'yyyyMMddHH'),
    # Worktree, target dir, staging and output. Kept between releases: the
    # worktree path must stay the same for cargo to reuse its build.
    [string]$WorkRoot = 'S:/oxide-release',
    # Cargo build dir of the release (tens of GB).
    [string]$BuildDir = 'S:/cargo-build/oxide-release',
    # Cargo build dir of the smoke test, which compiles the templates.
    [string]$GamesBuildDir = 'S:/cargo-build/oxide-release-games',
    [int]$Jobs = 8,
    # Skip compiling the templates against the staged engine.
    [switch]$SkipSmokeTest,
    # Skip the installer (zip and symbols only).
    [switch]$SkipSetup,
    # Inno Setup script to use instead of the one in the released commit
    # (only while working on the installer itself).
    [string]$InstallerScript
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

# Windows' own tar: the one of Git Bash, first in PATH when started from there, does not take drive letters.
Set-Alias tar "$env:SystemRoot/System32/tar.exe"

function Step([string]$text) { Write-Host "`n== $text" -ForegroundColor Cyan }

if ($Build -notmatch '^\d{10}$') { throw "the build number must be YYYYMMDDHH, not '$Build'" }

$repo = (Resolve-Path "$PSScriptRoot/../..").Path
$sha = (git -C $repo rev-parse --verify "$Ref^{commit}").Trim()
$manifest = git -C $repo show "${sha}:Cargo.toml" | Out-String
if ($manifest -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    throw 'no [workspace.package] version in Cargo.toml'
}
$version = $Matches[1]
$release = "$version-build.$Build"
$name = "OxideEngine-$release"
$src = Join-Path $WorkRoot 'src'
$target = Join-Path $WorkRoot 'target'
$stage = Join-Path $WorkRoot "stage/$name"
$out = Join-Path $WorkRoot "out/$release"
Write-Host "OxideEngine $version, build $Build, commit $sha"

# --- Worktree of the commit -------------------------------------------------
Step 'Worktree'
if (Test-Path (Join-Path $src '.git')) {
    git -C $src checkout --quiet --detach --force $sha
    git -C $src clean -ffdxq
} else {
    New-Item -ItemType Directory -Force (Split-Path $src) | Out-Null
    git -C $repo worktree add --detach $src $sha
}

# --- Binaries ---------------------------------------------------------------
Step 'Build (profile dist)'
$env:CARGO_BUILD_BUILD_DIR = $BuildDir
$env:CARGO_TARGET_DIR = $target
$env:CARGO_INCREMENTAL = '0'
$env:OXIDE_BUILD = $Build
# The PDB files are part of the release: no -DEBUG:NONE here.
Remove-Item Env:_LINK_ -ErrorAction Ignore
$log = Join-Path $WorkRoot 'build.log'
Push-Location $src
try {
    cargo build --profile dist --locked -j $Jobs -p oxide_editor -p oxide_cli -p oxide_devloop -p oxide_build 2>&1 |
        ForEach-Object { "$_" } | Tee-Object -FilePath $log
} finally {
    Pop-Location
}
# build.rs of the editor only warns when rc.exe is missing: a release needs the icons.
if (Select-String -Path $log -Pattern 'icona dell.editor non incorporata|icon.*not embedded' -Quiet) {
    throw 'the editor was built without its icons (rc.exe of the Windows SDK not found)'
}

$binaries = 'oxide_editor', 'oxide', 'oxide-dev', 'oxide-package'
$dist = Join-Path $target 'dist'
foreach ($binary in $binaries) {
    if (-not (Test-Path "$dist/$binary.exe")) { throw "missing $dist/$binary.exe" }
}

# --- Staging ----------------------------------------------------------------
Step "Staging $stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force "$stage/bin", "$stage/Engine" | Out-Null
foreach ($binary in $binaries) { Copy-Item "$dist/$binary.exe" "$stage/bin/" }

# The engine sources exactly as committed: the crates games depend on, the
# templates, the skills for AI agents, the lock file and the toolchain.
$tar = Join-Path $WorkRoot 'engine.tar'
git -C $repo archive --format=tar -o $tar $sha crates templates skills Cargo.toml Cargo.lock rust-toolchain.toml
tar -xf $tar -C "$stage/Engine"
Remove-Item $tar

# The Blender add-on (OxideEngine Link) is the submodule tools/blender, which
# git archive leaves out: archive it on its own, at the commit the release
# commit records, from the submodule checked out in the repository.
# Native commands throw on a non-zero exit here: the checks catch it to explain.
try { $blenderSha = (git -C $repo rev-parse --verify --quiet "${sha}:tools/blender").Trim() } catch { $blenderSha = $null }
if (-not $blenderSha) { throw "commit $sha has no tools/blender submodule (the Blender add-on)" }
$blenderRepo = Join-Path $repo 'tools/blender'
if (-not (Test-Path (Join-Path $blenderRepo '.git'))) {
    throw "the Blender add-on submodule is missing: run 'git submodule update --init --checkout tools/blender' in $repo"
}
try { git -C $blenderRepo cat-file -e "$blenderSha^{commit}" } catch {
    throw "tools/blender does not have commit ${blenderSha}: run 'git -C tools/blender fetch' in $repo"
}
$blenderTar = Join-Path $WorkRoot 'blender.tar'
git -C $blenderRepo archive --format=tar -o $blenderTar $blenderSha oxide_link
New-Item -ItemType Directory -Force "$stage/Engine/tools/blender" | Out-Null
tar -xf $blenderTar -C "$stage/Engine/tools/blender"
Remove-Item $blenderTar
if (-not (Test-Path "$stage/Engine/tools/blender/oxide_link/__init__.py")) { throw 'the Blender add-on has no oxide_link/__init__.py' }

# The workspace of an installation has only the crates: the games and the
# sandbox of the repository are not shipped.
$rootManifest = Join-Path $stage 'Engine/Cargo.toml'
$text = Get-Content -Raw $rootManifest
$membersPattern = '(?m)^members\s*=\s*\[[^\]]*\]'
if ($text -notmatch $membersPattern) { throw 'no members = [...] in the root Cargo.toml' }
$text = [regex]::Replace($text, $membersPattern, 'members = ["crates/*"]', 1)
$header = "# OxideEngine $version (build $Build), commit $sha.`n# The engine sources that games build against; the repository's games and sandbox are not part of an installation.`n`n"
Set-Content -NoNewline -Path $rootManifest -Value ($header + $text)

Set-Content -Path "$stage/README.txt" -Value @"
OxideEngine $version (build $Build)
https://oxideengine.org

bin\oxide_editor.exe   the editor
bin\oxide.exe          the command line (oxide help)
Engine\                the engine sources your games build against, and the project templates
Engine\tools\blender\  the OxideEngine Link add-on for Blender (oxide blender install)
Engine\skills\         skills for AI agents: driving the editor, writing Tarsia (oxide skills install)

Games are Rust crates: building them needs rustup (https://rustup.rs) and the
Microsoft C++ build tools with the Windows SDK. The setup installs them for you.

Intermediate files of game builds go to the cargo build dir set in
Engine\.cargo\config.toml ([build] build-dir) or in the OXIDE_GAMES_BUILD_DIR
environment variable; put it on a fast disk with plenty of space (50 GB or more).
"@

# --- Smoke test: the templates build against the staged engine --------------
if (-not $SkipSmokeTest) {
    Step 'Smoke test'
    $reported = & "$stage/bin/oxide.exe" --version
    if ($reported -notmatch [regex]::Escape("(build $Build)")) { throw "oxide --version says '$reported'" }

    $smoke = Join-Path $WorkRoot 'smoke'
    if (Test-Path $smoke) { Remove-Item -Recurse -Force $smoke }
    New-Item -ItemType Directory -Force $smoke | Out-Null
    Remove-Item Env:OXIDE_ENGINE_ROOT -ErrorAction Ignore
    Remove-Item Env:CARGO_TARGET_DIR
    $env:CARGO_BUILD_BUILD_DIR = $GamesBuildDir
    $stagedEngine = ((Resolve-Path "$stage/Engine").Path -replace '\\', '/').ToLowerInvariant()
    foreach ($template in Get-ChildItem -Directory "$stage/Engine/templates") {
        $project = Join-Path $smoke $template.Name
        & "$stage/bin/oxide.exe" new $project --template $template.Name --name "Smoke$($template.Name)"
        # The new project must point at the staged engine, not at the repository.
        $gameManifest = (Get-Content -Raw "$project/Cargo.toml" -ErrorAction SilentlyContinue) ?? ''
        if (-not $gameManifest.ToLowerInvariant().Contains($stagedEngine)) {
            throw "the project made from '$($template.Name)' does not use the staged engine"
        }
        Push-Location $project
        try {
            cargo check -j $Jobs --profile development 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath (Join-Path $smoke "$($template.Name).log") | Select-Object -Last 3
        } finally {
            Pop-Location
        }
    }
    $env:CARGO_TARGET_DIR = $target
}

# --- Archives and setup ------------------------------------------------------
Step "Packages in $out"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
$zip = Join-Path $out "$name-win64.zip"
tar -a -c -f $zip -C (Split-Path $stage) $name
$symbols = Join-Path $out "$name-symbols.zip"
$pdbs = $binaries | ForEach-Object { ($_ -replace '-', '_') + '.pdb' } | Where-Object { Test-Path "$dist/$_" }
if (-not $pdbs) { throw "no PDB files in $dist" }
tar -a -c -f $symbols -C $dist @pdbs

$files = @($zip, $symbols)
if (-not $SkipSetup) {
    $iscc = @("$env:LOCALAPPDATA/Programs/Inno Setup 6/ISCC.exe", "${env:ProgramFiles(x86)}/Inno Setup 6/ISCC.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $iscc) { throw 'Inno Setup 6 is not installed (winget install JRSoftware.InnoSetup)' }
    $script = if ($InstallerScript) { (Resolve-Path $InstallerScript).Path } else { Join-Path $src 'tools/installer/oxide.iss' }
    $toolchain = if ((Get-Content -Raw "$stage/Engine/rust-toolchain.toml") -match 'channel\s*=\s*"([^"]+)"') { $Matches[1] } else { throw 'no channel in rust-toolchain.toml' }
    $icon = Join-Path $src 'crates/oxide_editor/assets/brand/oxide.ico'
    & $iscc /Q "/DAppVersion=$version" "/DBuildNumber=$Build" "/DStageDir=$((Resolve-Path $stage).Path)" `
        "/DOutputDir=$((Resolve-Path $out).Path)" "/DSetupName=$name-setup" "/DIconFile=$icon" "/DRustToolchain=$toolchain" $script
    $files = @((Join-Path $out "$name-setup.exe")) + $files
}

$entries = foreach ($file in $files) {
    $item = Get-Item $file
    [ordered]@{
        name   = $item.Name
        path   = $item.FullName
        size   = $item.Length
        sha256 = (Get-FileHash -Algorithm SHA256 $file).Hash.ToLowerInvariant()
    }
}
$info = [ordered]@{
    version = $version
    build   = $Build
    release = $release
    tag     = "v$release"
    title   = "OxideEngine $version (build $Build)"
    commit  = $sha
    files   = @($entries)
}
$info | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $out 'release.json')
Step 'Done'
$entries | ForEach-Object { '{0,-45} {1,8:N1} MB' -f $_.name, ($_.size / 1MB) }
