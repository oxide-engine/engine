#Requires -Version 7
<#
.SYNOPSIS
Gets the Tracy profiler that goes with the engine: downloads it once, checks it
and copies its programs into a folder.

.DESCRIPTION
Tracy (https://github.com/wolfpld/tracy) refuses a game built with another version
of its protocol, so the program must be the one of the client that Bevy links:
tracy-client-sys in Cargo.lock, pinned in the root Cargo.toml. tracy/tracy.json says which client, which program,
where it is and its SHA-256. When Bevy brings another client this script stops, and
so does a test of oxide_devloop. To bring the file up to date:

  1. client:  the version of tracy-client-sys that the new Bevy takes, also in the
     root Cargo.toml, where it and tracy-client are pinned for every game;
  2. version: Major.Minor.Patch in tracy/common/TracyVersion.hpp of that crate
     (%USERPROFILE%\.cargo\registry\src\...\tracy-client-sys-<client>);
  3. url and sha256: windows-<version>.zip in the releases of wolfpld/tracy
     (gh api repos/wolfpld/tracy/releases/tags/v<version> has the digest);
  4. tracy/LICENSE.txt: the LICENSE of that tag, if it changed.

.EXAMPLE
pwsh tools/release/tracy.ps1 -Out A:/tools/tracy   # for who works from the repository
#>
param(
    # Folder to fill: tracy-profiler.exe, tracy-capture.exe, tracy-csvexport.exe and the license.
    [Parameter(Mandatory)][string]$Out,
    # Where the download is kept, to do it once.
    [string]$Cache = (Join-Path ([IO.Path]::GetTempPath()) 'oxide-tracy'),
    # The Cargo.lock that says which client games link.
    [string]$Lock = "$PSScriptRoot/../../Cargo.lock"
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$tracy = Get-Content -Raw "$PSScriptRoot/tracy/tracy.json" | ConvertFrom-Json
if ((Get-Content -Raw $Lock) -notmatch 'name = "tracy-client-sys"\r?\nversion = "([^"]+)"') { throw "no tracy-client-sys in $Lock" }
if ($Matches[1] -ne $tracy.client) {
    throw "games link tracy-client-sys $($Matches[1]), tools/release/tracy/tracy.json is for $($tracy.client): see the top of tools/release/tracy.ps1"
}

New-Item -ItemType Directory -Force $Cache | Out-Null
$zip = Join-Path $Cache "windows-$($tracy.version).zip"
function Test-Zip { (Test-Path $zip) -and (Get-FileHash -Algorithm SHA256 $zip).Hash -eq $tracy.sha256 }
if (-not (Test-Zip)) {
    Write-Host "Downloading $($tracy.url)"
    Invoke-WebRequest $tracy.url -OutFile $zip
    if (-not (Test-Zip)) { throw "the checksum of $zip is not the one in tracy.json" }
}

# The window, and the two that record and read a trace from the command line. The
# others in the archive (import from other tools, merging, upgrading) are left out.
$programs = 'tracy-profiler.exe', 'tracy-capture.exe', 'tracy-csvexport.exe'
New-Item -ItemType Directory -Force $Out | Out-Null
& "$env:SystemRoot/System32/tar.exe" -xf $zip -C $Out @programs
foreach ($program in $programs) { if (-not (Test-Path "$Out/$program")) { throw "no $program in $zip" } }
$license = Get-Content -Raw "$PSScriptRoot/tracy/LICENSE.txt"
Set-Content -NoNewline -Path "$Out/LICENSE.txt" -Value "Tracy $($tracy.version), as published in $($tracy.url)`r`n`r`n$license"
Write-Host "Tracy $($tracy.version) in $Out"
