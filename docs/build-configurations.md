# Game build configurations

As in Unreal, the editor builds the game in one of three configurations:

| Configuration | Cargo profile | When |
|---|---|---|
| Debug | `dev` | our code at opt-level 1, all checks (debug-assertions, overflow): for chasing a bug |
| **Development** (default) | `development` | optimized (opt-level 2 for the workspace crates, 3 for the dependencies and `oxide_render`), incremental build, only line tables as debug info, no debug-assertions: the game runs at real speed in the viewport and still recompiles quickly |
| Release | `release` | the game as shipped (packaging uses `dist`, see Cargo.toml) |

You choose it in **Editor Preferences › Game › Game build configuration** or from the CLI
(`oxide editor game.build_config config=development`); changing it rebuilds and
restarts the game. A project can pin it in its `.oxideprj` file:

```toml
[game]
profile = "development"   # debug | development | release
```

The configuration in use shows in the Output Log ("Building the game
(Development)…") and with `oxide editor game.build_config`. With `--game <exe>` it is
decided by whoever built the executable.

The `development` profile lives in the engine's `Cargo.toml` and in the project
template's. A project created earlier does not have it: the editor builds it in
Debug and says so in the Output Log (just copy the `[profile.development]` block
from the template).

Each profile is a separate build folder (`target/development`, plus its
share of the build dir on S:): the first Development build recompiles Bevy from scratch
(about 10 minutes, about 25 GB).

## Measurements: Sponza

2 December 2026, RTX 4080 + Ryzen 9 5950X, `sponza --bench` (measures the first
seconds after loading of each variant) and, in the editor, `viewport.stats`
every 3 s for 18 s. Other builds were running on the machine: the measurements
vary a lot from run to run, so the comparison holds between configurations
measured one after the other.

| | Sponza | with curtains | 10k candles |
|---|---|---|---|
| Debug, outside the editor | 7–19 FPS | 6–18 FPS | 5–14 FPS |
| Debug, `--oxide-forward` | 12 FPS | 13 FPS | 11 FPS |
| **Development**, outside the editor | **48–57 FPS** | **49–56 FPS** | **46–50 FPS** |
| Debug, in the editor | 19–22 FPS | | |
| **Development**, in the editor | **31–69 FPS** | | |

- Development is about 3 times faster than Debug, and in the editor it runs as fast as outside:
  the editor (reparented window, BRP polling, gizmos) does not cost visible frames.
- Forward rendering is not faster than deferred.
- Release outside the editor was not measured: its build (another ~25 GB on
  S:) did not fit.
