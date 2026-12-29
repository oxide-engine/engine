# Terrain and foliage

Oxide's terrain lives in the `crates/oxide_terrain` crate. `OxidePlugins` adds it
on its own with the `terrain` feature of `oxide_runtime`, on by default;
from the game it is reached as `oxide_runtime::terrain`.

```rust
commands.spawn(Terrain::new("terrains/valley.oxterrain"));
```

The example is `games/terrain_demo`: a 512 m valley with meadow, path,
rocks, grass and pines, to be walked on foot. It is created by `tools/valley.py` through
the editor opened on the demo, with the same calls a user would make
(imported heightmap, layers painted by slope and height with `terrain.scatter` and
`terrain.stroke`, plants that grow on the meadow).

![The valley in the editor](terrain/valle_editor.jpg)

## Status (5 December 2026)

Tried live, in the editor with the game in the `dev` profile:

- creating a terrain from the panel, from `terrain.create` and from **Add › Terrain**
  (command `add.terrain`) in a new level; importing an R16 heightmap
  (`terrain.create` with `heightmap`, the valley);
- Raise and Paint with the mouse (4 December); Lower, Smooth, Flatten, Noise and Ramp with
  `terrain.stroke`, which uses the same code as the brush; undo and redo on
  all seven;
- layers with a graph material (`stone.oxmat`) and with an instance
  (`stone_mossy.oxmatinst`), and layers with their own textures (the valley);
- saving the level, closing the editor and reopening: terrain, layers and plants come back;
- vegetation: 217,000 plants in the test project, also seen with a low camera
  with the horizon; `foliage.paint` from the API;
- Play: a cube falls and stops on the terrain at the right height (21.81 m on terrain
  at 21.30); the demo's player lands in the valley floor; the navmesh is generated
  on the terrain and leaves out the steep slopes;
- Frame Selected (F) frames the whole terrain; Patina indirect light on the
  valley (the terrain enters the global SDF).
- normal start (splash, Project Browser, opening Terrain Demo): the editor
  compiles the game in Development and shows the valley;
- `cargo test --workspace`: 450 tests, all green.

Measurements in Development, demo valley, 1600×900, RTX 4080, `terrain_demo --bench`
(flight from above, about 61,000 visible plants, with height-based layer blending,
anti-tiling and the distant horizon skirt enabled):

| | average frame | p99 |
|---|---|---|
| without Patina (`--no-patina`) | 6.94 ms (the 144 Hz limit: vsync did not turn off) | 7.50 ms |
| with Patina | 8.01 ms | 17.28 ms |

GPU of the timed passes, with Patina: Facet 0.43 ms, Facet shadows 0.27 ms,
Patina 0.68 ms in total (final gather 0.32, radiance cache 0.18, surface
cache light 0.09). Patina adds at most 1.9 ms to the frame: within the 4 ms
target. Patina's untimed passes are not in the sum.

Images in [`terrain/`](terrain/): [the valley meadow](terrain/valle_prato.jpg),
[with and without Patina](terrain/valle_con_e_senza_patina.jpg) (with on top),
[vegetation with a low camera](terrain/vegetazione_camera_bassa.jpg),
[brushes](terrain/pennelli.jpg), [layer with a graph material](terrain/layer_materiale_a_grafo.jpg).

**Not tried:**
- the other brushes and the vegetation **with the mouse**: the PC was on the lock
  screen and input did not reach the windows;
- the panel's "Import Heightmap…" button (opens a file dialog); the
  Add menu clicked with the mouse (the command the menu runs was tried);
- the packaged game with a terrain.

**Known defects and limits:**
- in the editor, with the sandbox's default light and 217,000 plants, Facet's
  shadows cost 8–20 ms of GPU, and 3.3 ms even with no plant casting a shadow
  (4 cascades, one full traversal per cascade); in the demo, with cascades
  up to 200 m, 0.27 ms;
- the undo of a terrain edit does not survive an editor or game restart;
  reordering layers does not move the weights already painted;
- Patina does not free the data of replaced meshes: a long sculpting
  session with indirect light on uses more and more memory;
- Patina reads every `Mesh3d` with `mesh.attribute()` and panics on a mesh
  that exists only in the render world: the terrain avoids it, the defect remains in
  `patina/sdf.rs`, `hardware_rt.rs`, `reference.rs`;
- the wind is still while editing; the terrain is not edited during Play;
- changing Height Range stretches the hills: the
  tooltip says so.

## In the editor

1. **Add › Terrain** puts a terrain in the level and opens the **Landscape** panel
   (also with Shift+2, or by opening a terrain from the Content Browser).
2. **Sculpt**: Raise, Lower, Smooth, Flatten, Noise, Ramp. Drag with the left
   button on the terrain; the circle shows radius and falloff. While the mouse
   is over the brush values (Size, Strength…) the circle shows at the center of the
   viewport, so you can adjust while looking at it (`preview_at_center` of `oxide.terrain.tool`).
   Inside the circle a fill shows the strength: almost transparent with strength 0,
   more opaque with strength 1 (never solid, so the lines can be read), and in the falloff it
   fades toward the edge.
3. **Paint**: the material layers, up to 8. Each layer has a material picked
   with the asset picker (also graph, `.oxmat` and `.oxmatinst`) or its own
   textures (Albedo, Normal, Roughness/ORM, and an optional linear grayscale
   Height Map), plus an **Anti-Tiling** toggle and a **Displacement** (how many metres
   its height map goes from the lowest to the highest point, see [the relief of the
   ground](#the-relief-of-the-ground)).
4. **Foliage**: the plant types, the brush that places and removes them. **Ground
   Blend** makes a rock or a trunk take the look of the ground at its foot.
5. **Manage**: size, heights, importing a heightmap, **Height Blend** contrast
   (`0..1`), and the **Distant Horizon** toggle.

| key | what it does |
|---|---|
| `[` `]` | brush radius |
| Shift | inverts (Raise/Lower), removes (layers and plants) |
| Esc | leaves the tool |
| Ctrl+Z, Ctrl+Y | undo and redo a stroke |

Every stroke is a step of the editor's history. The terrain is saved with the
level. During Play it cannot be edited.

## Files

| file | contents |
|---|---|
| `name.oxterrain` | RON: size, heights, layers, plant types (`TerrainDef` in `oxide_protocol::terrain`) |
| `name.oxterraindata` | binary: 16-bit heights, layer weights, painted plants |

The second is the companion of the first: the Content Browser moves, duplicates and
deletes them together, and packaging takes both.

Heightmap: 8- or 16-bit PNG, R16 and 16-bit RAW. The image is resampled onto the
terrain grid.

## How it works

- **Data**: a grid of 16-bit samples, divided into chunks of 64 squares, at
  most 64 × 64 chunks. Edits yield the touched rectangle, and everything
  else (texture, collider, plants) updates only that.
- **Drawing**: each chunk is a shared grid, one per level of detail.
  The vertex shader reads the heights from a texture. The level is chosen from the error
  in pixels (`Terrain::lod_error`); edges follow the coarser neighbor, so there
  are no cracks. The material is an `ExtendedMaterial` of `StandardMaterial`:
  deferred, shadows and motion vectors are Bevy's.
- **Layers**: two weight textures. At most 32 different textures per terrain
  (albedo, normal, roughness/ORM, and optional height map imported as linear).
  Graph materials become functions inside the terrain shader.
- **Height-based blending and anti-tiling** (`terrain.wesl`): painted layer
  weights are modulated by per-layer micro-height (`TerrainDef::height_blend`,
  default `0.45`; uses the layer's `height` map when assigned, otherwise ORM
  ambient occlusion + albedo luminance) so transitions hug stones, tufts and
  crevices instead of fading linearly, with subtle cavity darkening. Layers
  with `anti_tiling: true` (default) blend into a 37°-rotated 0.31× macro
  projection past ~6 m (with analytical tangent counter-rotation for normal
  maps) plus world-space value-noise brightness, earth-tint and roughness
  variation so large flat plains never tile into a grid.
- a layer that stands for a wood has a **Canopy Distance** (`canopy_distance`, metres,
  0 = off) and a `canopy_color`: from 60% of that distance on, the ground of the layer
  turns into the crowns of its trees (their mean colour, lit crowns and the dark between
  them, stands of different trees). Beyond the draw distance of the trees a wooded slope
  was a lawn. Set it below the draw distance: under the trees it is the shade of the wood;
- where the trees of such a layer disappear (from 70% of the longest draw distance of the
  plants that grow on it) the ground itself rises by the **Canopy Height**
  (`canopy_height`, metres, 10 by default, 0 = flat): a far wood keeps its thickness, its
  outline against the sky and its shadow. The distance is the one from the camera of the
  scene for the shadow maps too. Plants without a draw distance never disappear, and
  their layer never rises. Only the picture changes: physics stays on the ground;
- **Distant horizon skirt** (`horizon.rs`): when `TerrainDef::horizon` is true
  (default), a mesh extends from the terrain border out to ~5.2 km. A terrain
  whose shorter side is 2 km or more goes on as its own mirror image, heights and
  layers: the mountains far away are as real as the near ones. A smaller one
  (1 km or less; in between the two are mixed) would show the same hill over and
  over, and is surrounded by foothills made of noise. The mesh has an underground inner tuck ring so coarse terrain LOD edges never open a gap and
  a smooth 140 m weight fade into meadow and slope-driven rock so border paths
  do not streak to the horizon. Spawned with `RenderInternal`, `EditorOnly`,
  `NotShadowCaster`, `NoFrustumCulling` and `Pickable::IGNORE` (zero physics,
  shadow, Patina SDF/RT or Outliner cost). No tree grows on it: a layer with a
  canopy shows its crowns there from any distance, not only from afar.
- **Collisions**: one heightfield per chunk. At load they are prepared on all
  threads; during an edit they are redone on a worker thread. The navmesh
  follows them like any other collider. While the file of a terrain
  is still being read the simulation waits (`PhysicsWaits` in `oxide_physics`): bodies
  and characters stay where the level put them instead of falling through the ground
  that is not there yet.
- **Foliage**: painted plants are saved; those that grow on their own on a
  layer are computed near the camera, always the same. Facet draws them as
  bulk instances (`facet/bulk.rs`): no entity per plant, one per block and piece
  of the mesh. A block is 32 m wide for what is seen up to 300 m, 128 m up to a
  kilometre and 256 m beyond (`block_cells`), or the trees of a valley would be a
  hundred thousand entities.
  Which blocks are needed is worked out again when the camera has gone 8 m
  (`SEARCH_AGAIN`), or when the terrain, its plant types or their meshes changed, not in
  every frame: with trees seen from two kilometres it took 1.7 ms of the game thread.
- **Terrains made elsewhere**: `cargo run -p oxide_terrain --example from_rasters -- <file.oxterrain> <heights.f32> <weights.u8>`
  writes the data of a terrain from raw heights in metres and raw layer weights. The valley of the Landscape template
  comes from `tools/forest_pack/valley.py` this way.
- **Layers from the shape**: `cargo run -p oxide_terrain --example paint_slopes -- <file.oxterrain> <meadow> <rock> <scree> <dark rock>`
  paints four layers of a terrain from slope, height and noise: meadow where it is gentle, climbing the slopes in
  patches, scree in tongues under the cliffs, rock in lighter and darker strata. Layers painted by hand that are not
  named (a path, the floor of a wood) stay. There is no button for it in the editor yet.
- **Horizon of a small terrain**: the hills past the border carry on the terrain near it: rock (the first triplanar layer) on what is steep
  and on what rises high, from the border on, the first layer elsewhere.
- **Every plant type has an id** (`FoliageType::id`, saved in the `.oxterrain`,
  given when the plant is added: `TerrainDef::add_foliage`). Where a plant grows
  by itself depends on its id and on the terrain, not on its place in the list:
  adding a flower, removing a shrub or reordering the list leaves every other
  plant where it stands. `foliage.set` never changes it.
- **Patches**: a plant that grows on its own can gather in patches instead of
  spreading evenly (`FoliageType::patches`, 0..1; **Patches** in the Landscape
  panel, `foliage.set patches=…`). A smooth noise over the ground, one bump
  every `patch_size` metres (**Patch Size**), says where it is thick and where
  it thins out; at 1 the ground between two patches is bare of it. The noise
  depends only on the place and on the size, so two plants with the same size
  share their patches, and one with `patch_gaps` (**In The Gaps**) grows where
  the other does not: green grass and dry grass take turns over a meadow, flowers
  stand in groups. A wood of one density and a meadow of one grass look sown.

  ```powershell
  oxide editor foliage.set name="Tall Grass" patches=0.9 patch_size=35
  ```
- **Indirect light** (`gi.rs`): Patina derives the scene from normal meshes,
  so every block of 4 × 4 chunks has a sparse mesh with the same material, on a layer
  that the cameras do not draw. It is redone 3 seconds after the last edit. The mesh is
  in units of 32 m (the entity has scale 32): Patina decides voxels and cards in the
  mesh's units, and in meters a block would fill the distance field atlas and
  ask for thousands of cards.
- **Navmesh in the viewport**: the quads drawn stay within 15 cm of the
  surfaces; the real navmesh is made of cells, not quads.

## The relief of the ground

A terrain has one sample every metre or two: seen from standing height it is as smooth as
a tablecloth, whatever its normal maps say. The **Displacement** of a layer
(`TerrainLayer::displacement`, metres, 0 = off) gives the ground near the camera the real
shape of the layer's height map: ruts and clods in a path, stones that stick out of a
scree, ledges in a cliff. The middle of the height map stays where the sample is.

```powershell
oxide editor terrain.layer layer="Path" displacement=0.1
oxide editor foliage.set name="Boulder" ground_blend=0.4
```

- **The patches** (`core/near.rs`): the chunks nearer than `r.terrain.displacement_distance`
  are replaced by squares that are divided the nearer they are, down to quads of 2.5 cm.
  Neighbours of different sizes meet on the vertices of the larger one, so there are no
  cracks. The relief fades out between 60% and 100% of the distance, and nothing pops:
  what a vertex reads is as coarse as the quads that far away.
- **The ground is whole in every frame**: a chunk goes away in the same frame as the patches
  that take its place arrive, and the other way round. The terrain works after Bevy's
  visibility is propagated, because it follows the camera, so what it shows or hides writes
  `InheritedVisibility` too (`render::shown`); and it works before the changed assets are
  announced, so the buffer of the patches reaches the GPU with the entities that draw it
  (`render::order_systems`). The first time the relief is in view the chunks stay until the
  pipelines of the patches are compiled.
- **The shape of the ground** (`virtual_texture.rs`, and `ground.rs` in
  `oxide_render`): the vertices would have to mix up to eight layers each. The
  relief and the height of the ground around the camera are instead drawn once, seen from
  above, and kept in a clipmap of eight squares around the camera, from 10 m to 1.3 km wide,
  each with the same number of texels (`r.terrain.virtual_texture_size`: 1024, a centimetre
  in the first). While the camera moves only the strips that come into the squares are
  drawn; after a jump, one square per frame from the widest, so what is missing is
  blurred for a moment and never empty. A brush stroke draws its rectangle again. The look
  of the ground (colour, normal, roughness) is in the pages of its
  [Runtime Virtual Texture](virtual-textures.md#runtime-virtual-texture-the-ground).
- **Who stands on it**: plants, rocks and trees rise and sink with the ground under their
  foot (`ground_lift` in `facet.wesl`), in the shadows too.
- **Ground Blend** (`FoliageType::ground_blend`, metres, up to 1.5; 0 = off): within that
  height above the ground a plant takes the colour, the roughness and the normal of the
  ground under it, along a ragged edge and more where it faces up. A boulder looks set in
  the soil instead of put down on it.
- **Physics does not see the relief**: characters and bodies stand on the samples, as the
  collider does. Keep the displacement of what is walked on to 10–15 cm.
- **Cost**: without a layer with displacement and without a plant with a ground blend there
  is no virtual texture and nothing is drawn. `ground_virtual_texture` in the profiler is
  what the strips cost.
- **Settings** (`r.terrain.*`, group `sg.effects`): `r.terrain.displacement`,
  `r.terrain.displacement_distance`, `r.terrain.virtual_texture_size`.

## Runtime Virtual Texture, paths and ground decals

A landscape draws the mix of its layers once, in the pages of a virtual texture, and reads
those instead of up to eight layers at every pixel. The pages also carry what lies on the
ground: **ground decals** (*Add → Ground Decal*) and **paths and roads** along a spline
(*Add → Landscape Path*), which take its shape, and which rocks and plants with a Ground
Blend blend with too. The settings are in *Manage*, **Runtime Virtual Texture**, and in
`terrain.set`:

```powershell
oxide editor terrain.set virtual_texture='{"enabled": true, "texel_size": 0.00125, "memory": 0}'
```

How it works, the nodes that read and write it, the view modes and the figures are in
[virtual-textures.md](virtual-textures.md).

## Querying the terrain

`TerrainQuery` is a system parameter, in world coordinates: it serves
gameplay and procedural generation.

```rust
fn place_camps(ground: TerrainQuery) {
    let request = TerrainScatter { radius: 200.0, spacing: 25.0, slope: [0.0, 8.0], layer: "Grass".into(), ..default() };
    for point in ground.scatter(&request) { /* point.position, point.normal, point.slope() */ }
}
```

| function | answers |
|---|---|
| `point(p)` | height, normal, slope and layer on the vertical of `p` |
| `distance(p)` | meters above the terrain, vertically; negative below |
| `layer(p, name)` | how much there is of a layer |
| `area(center, radius)` | minimum, average and maximum heights and slopes, layers |
| `raycast(ray, max)` | the first point hit |
| `scatter(request)` | points at a minimum distance, filtered by slope, height and layer |

The points from `scatter` depend only on the seed and the place: nearby zones match,
so a piece of the world can be generated at a time.

## Control API and CLI

The same operations as the panel, with the same undo history. The parameters
are listed by `oxide editor help`.

| method | |
|---|---|
| `terrain.list`, `terrain.sample` | the level's terrains; height, normal, slope and layer at a point, or under an entity |
| `terrain.area`, `terrain.scatter` | what a zone is like; points distributed with filters |
| `terrain.create`, `terrain.set`, `terrain.import_heightmap` | new terrain, size and heights, heights from an image |
| `terrain.layer` | changes, adds or removes a layer |
| `terrain.tool` | the mouse tool |
| `terrain.stroke`, `foliage.paint` | a stroke along some points |
| `foliage.set` | changes, adds or removes a plant type |

```powershell
oxide editor terrain.create size=512
```

```powershell
oxide editor terrain.stroke '{"tool":"raise","points":[[0,0],[40,10]],"radius":30,"strength":0.8}'
```
