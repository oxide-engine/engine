# Benchmark di fisica: Avian contro Rapier, scene `pile` e `queries`, con 1, 4
# e tutti i thread. Stampa una tabella Markdown (vedi docs/physics.md).
#
#   pwsh crates/oxide_physics/bench.ps1
#   pwsh crates/oxide_physics/bench.ps1 -Threads "1,8" -Engines avian
#
# Ogni misura è un processo separato: il pool globale di rayon si configura
# una sola volta per processo. Ogni combinazione gira `-Repeat` volte e si
# tiene la più veloce (media dei passi più bassa): il rumore della macchina
# può solo rallentare. Prima di ogni misura lo script aspetta che non ci
# siano compilazioni (`rustc`) in corso.

param(
    # Stringa e non int[]: con `pwsh -File` "1,4" arriverebbe come 14.
    [string]$Threads = "1,4,$([Environment]::ProcessorCount)",
    [string[]]$Engines = @("avian", "rapier"),
    [string[]]$Scenes = @("pile", "queries"),
    # Argomenti in più per i binari, in una stringa: "--substeps 4".
    [string]$Extra = "",
    [int]$Repeat = 2
)

# Al più 15 minuti di attesa, poi si misura comunque.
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
    if ($LASTEXITCODE -ne 0) { throw "build fallita" }
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    "| motore | scena | corpi | thread | ms/passo (media) | mediana | p95 | passi/s | query ms | core usati | note |"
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
                if ($best) { $best.Line } else { "| $engine | $scene | ? | $t | errore |" }
            }
        }
    }
}
finally {
    Pop-Location
}
