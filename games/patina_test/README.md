# patina_test

Test scene for Patina (global illumination): a Cornell box, a
corridor lit only by bounce light, an emissive panel and some Megascans
(cliffs, rocks, a container, vegetation) from the project
`N:\OxideProjects\PatinaTest`.

```powershell
cargo run --release -p patina_test -- --oxide-project N:\OxideProjects\PatinaTest
```

- `--no-patina`: without Patina, for comparison.
- `--bench`: fixed camera path, prints mean ms and p99.
- `--oxide-view <id>`: un visualizer (`patina.overview`, `patina.global_sdf`, …).
- `--oxide-screenshot <file.png>` (with `--oxide-screenshot-delay <s>` and
  `--oxide-exit-after-screenshot`): automatic screenshot.
- `--camera <x,y,z,tx,ty,tz>`: position and looked-at point of the initial camera.

Controls: WASD/QE, right button + mouse to look, Shift for fast.

The Megascans are copied from `A:\FabLibraryCache` (which is not modified) into
`Content/Megascans` of the project and imported with `oxide import`.
