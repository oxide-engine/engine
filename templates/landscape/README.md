# {{title}}

Made from the **Landscape** template of OxideEngine: a 512 m mountain valley
with woods and clearings, height-blended PBR ground layers, virtual-geometry
trees with real leaves and needles, a meadow, mossy rocks and a distant
horizon, ready to explore on foot.

| Input | Action |
|---|---|
| W A S D | walk |
| Shift | run |
| Space | jump |
| Mouse | look around |
| Shift+F1 (editor), Esc (game) | free the mouse; click to capture it again |

- `Content/terrains/valley.oxterrain`: the terrain, with six ground layers
  (`Meadow`, `Path`, `Rock`, `Forest Floor`, `Scree` and `Dark Rock`, the rock in
  a darker tone; textures in `Content/ground/`, each with
  albedo, normal, packed ORM and height maps) and its plants and rocks, in
  `Content/foliage/`: a meadow of fine grass, green and dry in patches, with
  groups of flowers, ferns, nettles and lone
  trees on `Meadow`; woods of pines, maples and young trees with saplings,
  ferns and dead wood wherever `Forest Floor` is painted; mossy slabs and
  boulders on `Rock`. Paint `Forest Floor` with the Landscape panel and a wood
  grows there. Every plant carries its own ambient occlusion (the alpha of its
  vertex colors) and lets the sun through its leaves.
- `Content/levels/main.scn.ron`: the level: the terrain, sky and weather, sun,
  **Player** (`FirstPersonController`) and **Camera** (`FirstPersonCamera`) with
  Patina global illumination enabled.
- `src/main.rs`: the game entry point.

See `Content/CREDITS.md`, `Content/foliage/LICENSE.txt` and
`Content/ground/LICENSE.txt` for asset licenses and attribution (MIT and
CC0 1.0).

Run it with hot-restart, outside the editor: `oxide-dev run .`
