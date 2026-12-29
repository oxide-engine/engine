# large_world

The game that Large Worlds are measured with ([docs/large-worlds.md](../../docs/large-worlds.md)): a player in the
first person, in a world made by a script. A city in the middle, houses around it, then woods and rocks to the border of
8 × 8 km, on a terrain, with as many placed objects as one asks for.

```powershell
python tools/large_world/make_world.py A:/Worlds/World100k --objects 100000
oxide import --project A:/Worlds/World100k
cargo run --profile development -p large_world -- --oxide-project A:/Worlds/World100k
```

The project has `[game] dir` pointing to this folder, so it opens from the editor too. `--one-file` makes the same world
as a level like the others, all in one file and all loaded; `--shift` puts it that many metres away from the origin.

With `--bench` nobody plays: the camera flies for some seconds and the game says how long its frames took.

```powershell
large_world --oxide-project A:/Worlds/World100k --bench 20 --route city --speed 50 --out city.json
```

| Option | |
|---|---|
| `--route city` | In a circle over the houses |
| `--route cross` | From one end of the world to the other |
| `--route jump` | From the city to the woods and back, all at once, every 200 m of flight |
| `--route still` | It looks at the city from its border |
| `--route x,y,z,x,y,z` | It looks from a place at another |
| `--speed`, `--height` | Metres a second, metres above the city |
| `--width`, `--tall` | The size of the window (2560 × 1440) |
| `--out` | Where the times go, as JSON |

`tools/large_world/measure.py` runs it and reads the profiler of the engine while it flies.
