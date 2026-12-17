#Requires -Version 7
<#
.SYNOPSIS
Publishes a release staged by stage.ps1 on gitlab.altercode.dev: uploads the
files to the generic package registry, creates the tag and the release with its
notes, then rebuilds the presentation site (oxideengine.com), whose download card serves
the latest installer.

.DESCRIPTION
Needs glab, logged in to gitlab.altercode.dev with write access to the project.
The released commit must already be on the server (push dev first).

The release links have stable "latest" addresses:
  https://gitlab.altercode.dev/altercode/oxideengine/-/releases/permalink/latest/downloads/OxideEngine-setup.exe
  (also OxideEngine-win64.zip and OxideEngine-symbols.zip)

.EXAMPLE
pwsh tools/release/publish.ps1 -Release 0.1.0-build.2026121115 -DryRun
pwsh tools/release/publish.ps1 -Release 0.1.0-build.2026121115
#>
param(
    # The staged release, as printed by stage.ps1 (<version>-build.<build>).
    [Parameter(Mandatory)][string]$Release,
    [string]$WorkRoot = 'S:/oxide-release',
    [string]$Project = 'altercode/oxideengine',
    # The presentation site: its pipeline copies the latest setup (web-site/scripts/fetch-release.sh).
    [string]$SiteProject = 'altercode/oxideengine-site',
    # A few words of our own, put above the list of changes.
    [string]$Notes = '',
    # Print what would happen, change nothing on the server.
    [switch]$DryRun,
    # Do not start the pipeline of the presentation site.
    [switch]$SkipSite
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$hostname = 'gitlab.altercode.dev'

function Step([string]$text) { Write-Host "`n== $text" -ForegroundColor Cyan }
function Api([string[]]$arguments) { glab api --hostname $hostname @arguments }
function Encode([string]$path) { [uri]::EscapeDataString($path) }

$repo = (Resolve-Path "$PSScriptRoot/../..").Path
$info = Get-Content -Raw (Join-Path $WorkRoot "out/$Release/release.json") | ConvertFrom-Json
foreach ($file in $info.files) {
    if (-not (Test-Path $file.path)) { throw "missing $($file.path)" }
    if ((Get-FileHash -Algorithm SHA256 $file.path).Hash.ToLowerInvariant() -ne $file.sha256) { throw "$($file.name) changed since staging" }
}
$projectInfo = Api "projects/$(Encode $Project)" | ConvertFrom-Json
$projectId = $projectInfo.id
Write-Host "$($info.title), tag $($info.tag), commit $($info.commit), project $Project ($projectId)"

# --- Checks ---------------------------------------------------------------------
Step 'Checks'
$existing = $null
try { $existing = Api "projects/$projectId/repository/tags/$(Encode $info.tag)" 2>$null } catch { }
if ($existing) { throw "the tag $($info.tag) already exists" }
try {
    Api "projects/$projectId/repository/commits/$($info.commit)" | Out-Null
} catch {
    throw "commit $($info.commit) is not on the server: push it first (git push origin dev)"
}

# --- Notes: the first-parent history since the previous release -----------------
$previous = git -C $repo tag --list 'v*' --merged $info.commit --sort=-creatordate | Select-Object -First 1
$range = if ($previous) { "$previous..$($info.commit)" } else { $info.commit }
$subjects = git -C $repo log --first-parent --format=%s $range | Select-Object -First 200
$changes = foreach ($subject in $subjects) {
    # "Merge branch 'x' into dev: what it does" -> "what it does"; bare merges say nothing.
    # "Merge Cameraman: what it does" -> "Cameraman: what it does": a merge that says what
    # it brings is often the only line about a whole feature on the first-parent history.
    if ($subject -match "^Merge (branch|remote-tracking branch) '[^']+'( of \S+)? into \S+(: (?<what>.+))?$") {
        if ($Matches['what']) { "- $($Matches['what'])" }
    } elseif ($subject -match '^Merge (?<what>.+)$') {
        "- $($Matches['what'])"
    } else {
        "- $subject"
    }
}
$since = if ($previous) { "Changes since $previous" } else { 'First release.' }
$body = @()
if ($Notes) { $body += $Notes, '' }
$body += "Commit $($info.commit). $since", ''
if ($previous) { $body += $changes }
$body += '', '### Downloads', '',
    "- **OxideEngine-$($info.release)-setup.exe**: the installer (per user, no administrator rights).",
    "- **OxideEngine-$($info.release)-win64.zip**: the same files without installer.",
    '- **symbols**: PDB files, to symbolize crash reports.'
$notesFile = Join-Path $WorkRoot "out/$Release/notes.md"
$body -join "`n" | Set-Content -NoNewline $notesFile

# --- Upload ----------------------------------------------------------------------
Step 'Upload to the package registry'
$links = @()
foreach ($file in $info.files) {
    $packagePath = "projects/$projectId/packages/generic/OxideEngine/$($info.release)/$($file.name)"
    $url = "https://$hostname/api/v4/$packagePath"
    # Stable names for the "latest" permalink: OxideEngine-setup.exe, -win64.zip, -symbols.zip.
    $kind = $file.name.Substring("OxideEngine-$($info.release)".Length)
    $links += [ordered]@{
        name              = $file.name
        url               = $url
        direct_asset_path = "/OxideEngine$kind"
        link_type         = if ($kind -eq '-symbols.zip') { 'other' } else { 'package' }
    }
    '{0,-45} {1,8:N1} MB' -f $file.name, ($file.size / 1MB)
    if (-not $DryRun) {
        Api '--method', 'PUT', $packagePath, '--input', $file.path | Out-Null
    }
}

# --- Release -------------------------------------------------------------------
Step "Release $($info.tag)"
$linksJson = ConvertTo-Json -InputObject @($links) -Depth 3 -Compress
if ($DryRun) {
    Get-Content $notesFile
    $linksJson
} else {
    glab release create $info.tag --repo "$hostname/$Project" --ref $info.commit --name $info.title `
        --notes-file $notesFile --assets-links $linksJson
}

# --- Presentation site ----------------------------------------------------------
if (-not $SkipSite) {
    Step 'Presentation site'
    if ($DryRun) {
        Write-Host "would run the pipeline of $SiteProject on its default branch"
    } else {
        $site = Api "projects/$(Encode $SiteProject)" | ConvertFrom-Json
        $pipeline = Api '--method', 'POST', "projects/$($site.id)/pipeline", '-f', "ref=$($site.default_branch)" | ConvertFrom-Json
        Write-Host "pipeline $($pipeline.web_url)"
    }
}
Step 'Done'
Write-Host "https://$hostname/$Project/-/releases/$(Encode $info.tag)"
