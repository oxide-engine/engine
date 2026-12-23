# {{title}}

Made from the **Landscape** template of OxideEngine: a mountain valley four
kilometres wide, with wooded slopes, limestone cliffs, streams of gravel and
mist in its lower part, virtual-geometry trees with real leaves and needles,
and a meadow here and there, ready to explore on foot. The player starts on a
ledge over the mist.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| C | fly over the valley: Space pauses, C comes back to the player |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

- [`Content/terrains/valley.oxterrain`](Content/terrains/valley.oxterrain): the terrain, with seven ground layers
  (`Meadow`, `Path`, `Rock`, `Forest Floor`, `Scree`, `Strata`, the limestone of
  the cliffs, and `Undergrowth`; textures in [`Content/ground/`](Content/ground/), each with
  albedo, normal, packed ORM and height maps) and its plants and rocks, in
  [`Content/foliage/`](Content/foliage/): a meadow of fine grass, green and dry in patches, with
  groups of flowers, ferns, nettles and lone
  trees on `Meadow`; tall woods of pines, maples and ashes with saplings, ferns
  and dead wood wherever `Forest Floor` is painted; thick young woods on
  `Undergrowth`; mossy slabs and boulders on `Scree`. Paint `Forest Floor` with
  the Landscape panel and a wood grows there. Every plant carries its own ambient occlusion (the alpha of its
  vertex colors) and lets the sun through its leaves.
- [`Content/levels/main.scn.ron`](Content/levels/main.scn.ron): the level: the terrain, sky and weather, sun,
  **Player** (`FirstPersonController`) and **Camera** (`FirstPersonCamera`) with
  Patina global illumination enabled.
- **Valley Flyover** (a spline) and **Flyover Camera** in the same level: a
  `CameraRail` of 75 seconds along the gorge and the cliffs, with a `CameraTour`
  that lets the player go into it with C. Select the camera and press Play in
  Details to see it without starting the game.
- [`Content/weather/valley_mist.oxweather`](Content/weather/valley_mist.oxweather): the weather of the level, a few clouds
  and mist in the lower part of the valley. Double click on it to change it, or
  pick another one in the Sky.
- [`src/main.rs`](src/main.rs): the game entry point.

See [`Content/CREDITS.md`](Content/CREDITS.md) and the `LICENSE.txt` in `Content/foliage/`,
`Content/ground/` and [`Content/terrains/`](Content/terrains/) for asset licenses and attribution (MIT and
CC0 1.0).

Run it with hot-restart, outside the editor: `oxide-dev run .`
