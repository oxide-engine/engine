#Requires -Version 7
<#
.SYNOPSIS
Puts the installer of a staged release on the download server (Cloudflare R2, https://download.oxideengine.com)
and makes it the latest: editor/<setup>.exe, then editor/release.json. Keeps the newest three installers and
deletes the older ones.

.DESCRIPTION
publish.ps1 runs it after creating the GitLab release. release.json is what the download card of
oxideengine.com and the editor's update check (crates/oxide_editor/src/updates.rs) read:
  { "version", "build", "file", "size", "sha256", "date" }
The installer sits next to it, in the same folder.

Needs rclone and the R2 keys in the .env file at the root of the repository (never committed):
  R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY, R2_URL (the S3 endpoint of the account).

.EXAMPLE
pwsh tools/release/upload-download.ps1 -Release 0.1.0-build.2026121722 -DryRun
#>
param(
    # The staged release, as printed by stage.ps1 (<version>-build.<build>).
    [Parameter(Mandatory)][string]$Release,
    [string]$WorkRoot = 'S:/oxide-release',
    # The release date shown on the site (yyyy-MM-dd); today by default.
    [string]$Date = (Get-Date -Format 'yyyy-MM-dd'),
    # How many installers stay on the server, the latest included.
    [int]$Keep = 3,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$bucket = 'r2:oxideengine'
$folder = 'editor'

$repo = (Resolve-Path "$PSScriptRoot/../..").Path
$info = Get-Content -Raw (Join-Path $WorkRoot "out/$Release/release.json") | ConvertFrom-Json
$setup = $info.files | Where-Object { $_.name.EndsWith('-setup.exe') } | Select-Object -First 1
if (-not $setup) { throw "release $Release has no setup" }
if ((Get-FileHash -Algorithm SHA256 $setup.path).Hash.ToLowerInvariant() -ne $setup.sha256) { throw "$($setup.name) changed since staging" }

# rclone takes its remote from the environment: RCLONE_CONFIG_R2_*.
$envFile = Join-Path $repo '.env'
if (-not (Test-Path $envFile)) { throw "missing $envFile with R2_ACCESS_KEY_ID, R2_SECRET_ACCESS_KEY and R2_URL" }
$keys = @{}
foreach ($line in Get-Content $envFile) {
    if ($line -match '^\s*([A-Z0-9_]+)\s*=\s*(.*?)\s*$') { $keys[$Matches[1]] = $Matches[2].Trim('"', "'") }
}
foreach ($name in 'R2_ACCESS_KEY_ID', 'R2_SECRET_ACCESS_KEY', 'R2_URL') {
    if (-not $keys[$name]) { throw "$name is missing in $envFile" }
}
$env:RCLONE_CONFIG_R2_TYPE = 's3'
$env:RCLONE_CONFIG_R2_PROVIDER = 'Cloudflare'
$env:RCLONE_CONFIG_R2_ACCESS_KEY_ID = $keys['R2_ACCESS_KEY_ID']
$env:RCLONE_CONFIG_R2_SECRET_ACCESS_KEY = $keys['R2_SECRET_ACCESS_KEY']
$env:RCLONE_CONFIG_R2_ENDPOINT = $keys['R2_URL']
$env:RCLONE_CONFIG_R2_NO_CHECK_BUCKET = 'true'

$manifest = [ordered]@{
    version = $info.version
    build   = $info.build
    file    = $setup.name
    size    = $setup.size
    sha256  = $setup.sha256
    date    = $Date
}
$manifestFile = Join-Path $WorkRoot "out/$Release/download.json"
$manifest | ConvertTo-Json | Set-Content -NoNewline $manifestFile

'{0,-45} {1,8:N1} MB -> https://download.oxideengine.com/{2}/' -f $setup.name, ($setup.size / 1MB), $folder
if ($DryRun) {
    Get-Content $manifestFile
} else {
    # The installer first: release.json must never name a file that is not there yet.
    rclone copyto $setup.path "$bucket/$folder/$($setup.name)" --header-upload 'Cache-Control: public, max-age=31536000, immutable'
    rclone copyto $manifestFile "$bucket/$folder/release.json" --header-upload 'Cache-Control: no-cache' --header-upload 'Content-Type: application/json'
}

# Older installers: the newest $Keep stay, by build number (YYYYMMDDHH grows with every release).
$installers = rclone lsf "$bucket/$folder" --include '*-setup.exe' | Where-Object { $_ }
if ($DryRun -and $installers -notcontains $setup.name) { $installers = @($installers) + $setup.name }
$old = $installers | Sort-Object { if ($_ -match 'build\.(\d+)') { [long]$Matches[1] } else { 0 } } -Descending | Select-Object -Skip $Keep
foreach ($name in $old) {
    Write-Host "removing $folder/$name"
    if (-not $DryRun) { rclone deletefile "$bucket/$folder/$name" }
}
