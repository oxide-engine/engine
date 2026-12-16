# Physics benchmark: Avian against Rapier, scenes `pile` and `queries`, with 1, 4
# and all threads. Prints a Markdown table (see docs/physics.md).
#
#   pwsh crates/oxide_physics/bench.ps1
#   pwsh crates/oxide_physics/bench.ps1 -Threads "1,8" -Engines avian
#
# Every measurement is a separate process: rayon's global pool is configured
# only once per process. Every combination runs `-Repeat` times and the
# fastest is kept (lowest mean of the steps): machine noise
# can only slow things down. Before every measurement the script waits for no
# compilations (`rustc`) to be running.

param(
    # A string and not int[]: with `pwsh -File` "1,4" would arrive as 14.
    [string]$Threads = "1,4,$([Environment]::ProcessorCount)",
    [string[]]$Engines = @("avian", "rapier"),
    [string[]]$Scenes = @("pile", "queries"),
    # Extra arguments for the binaries, in a string: "--substeps 4".
    [string]$Extra = "",
    [int]$Repeat = 2
)

# Wait at most 15 minutes, then measure anyway.
function Wait-Quiet {
    $deadline = (Get-Date).AddMinutes(15)
    while ((Get-Process rustc -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 5 }
}

$ErrorActionPreference = "Stop"
$threadCounts = $Threads -split '[,\s]+' | Where-Object { $_ } | ForEach-Object { [int]$_ }
$Engines = $Engines -split '[,\s]+' | Where-Object { $_ }
$extraArgs = $Extra -split '\s+' | Where-Object { $_ }
$Scenes = $Scenes -split '[,\s]+' | Where-Object { $_ }
$root = Resolve-Path "$PSScriptRoot/../.."
Push-Location $root
try {
    cargo build --release -p oxide_physics --features bench-avian --examples
    if ($LASTEXITCODE -ne 0) { throw "build failed" }
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    "| engine | scene | bodies | threads | ms/step (mean) | median | p95 | steps/s | query ms | cores used | notes |"
    "|---|---|---|---|---|---|---|---|---|---|---|"
    foreach ($scene in $Scenes) {
        foreach ($engine in $Engines) {
            foreach ($t in $threadCounts) {
                $best = $null
                for ($i = 0; $i -lt $Repeat; $i++) {
                    Wait-Quiet
                    $line = & "$target/release/examples/bench_$engine.exe" --scene $scene --threads $t @extraArgs 2>$null |
                        Select-String '^\|' | ForEach-Object { $_.Line }
                    if (-not $line) { continue }
                    $mean = [double]($line.Split('|')[5].Trim())
                    if (-not $best -or $mean -lt $best.Mean) { $best = @{ Mean = $mean; Line = $line } }
                }
                if ($best) { $best.Line } else { "| $engine | $scene | ? | $t | error |" }
            }
        }
    }
}
finally {
    Pop-Location
}
