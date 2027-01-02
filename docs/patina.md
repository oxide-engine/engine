# Patina

Patina is Oxide's dynamic global illumination. The plan is in
[patina-plan.md](patina-plan.md), the specification is a document of its own, which is not in the repository.
This note records the status of each phase: what exists, how it was verified,
the choices made and the differences from the specification.

## Final status

All the phases of the plan are done, some simplified. The differences from the
specification are in each phase's section.

| Phase | Status |
|---|---|
| F0 Foundations | done |
| F1 Distance field | done |
| F2 Proxy scene and surface cache | done (Sponza 98.8% covered) |
| F3 Surface cache lighting | done, simplified |
| F4 Final gather and composite | done, simplified |
| F5 Radiance cache | done |
| F6 Reflections | partial |
| F7 Hardware ray tracing | done |
| F8 Scalability, irradiance field, fog volume | done, simplified |

Flags for testing, valid for every game with Patina:
- `--oxide-view <id>` and `--oxide-screenshot <png>`;
- `--oxide-timing`;
- `--oxide-patina-quality low|medium|high|ultra`;
- `--oxide-patina-hardware-rt`;
- `--oxide-patina-no-radiance-cache`.

### What is missing

- **World cache** (ch. 06 §3): off by default in the specification, not
  implemented. The `world_cache` visualizer is not registered.
- **Surface cache shadows with ray queries**: the cache's lighting passes
  still trace against the distance fields, even in hardware mode.
- **Hit lighting**: no evaluation of materials and lights at hits; the light
  always comes from the surface cache. wgpu has no ray generation pipeline; the
  fallback would be Solari's bindless material evaluation in compute.
- **Bevy translucents that read the volume**: the F8 volume lights only
  the volumetric fog. Translucent materials keep Bevy's ambient light
  until their shader is touched.
- From the individual phases:
  - screen trace on the depth buffer, importance sampling and SH L2 (F4);
  - reflections that read the radiance cache and a full denoiser (F6);
  - adaptive probes and cache supersampling (F5);
  - relocation and occlusion test of the irradiance field probes (F8).
- Tested without ray queries (simulated on the RTX 4080, see F7).

### Nearly black shadows on Sponza (fixed)

Areas in shadow received a third of the right light, measured with Solari's path
tracer. The causes, from the most serious:

| Cause | Fix |
|---|---|
| Transparent decals cover almost all the walls; they do not write the G-buffer, so their card is empty and rays came back black | Translucent materials do not enter distance fields, cards and RT copies |
| Global SDF hits looked at 24 objects per cell: 55% came back black | The whole cell (128), with a sphere reject and exit at the first full sample |
| The firefly limit was fixed in cache units and cut 90% of the bounce of a wall in the sun | 40 times the camera's white, never less than a white surface in full sun |
| One card per side is not enough for a mesh 30 m wide | Meshes over 6 m are split into 4 m pieces, with their own cards and distance field |
| Behind an open sheet the distance field had a ghost shell of 4 voxels | Negative only if the point is really enclosed; the sheet is a one-voxel slab |
| Two walls less than a voxel apart cover each other | If the hit object has no sample, the neighbors are searched |
| The screen probe rays were not equal-area | Equal-area map |

| Sponza, 1600×900, release | Before | After |
|---|---|---|
| Surface cache coverage, variant 1 / 2 / 3 | 11.5 / 30.6 / 11.5% | 98.8 / 98.7 / 98.8% |
| Shadows, linear mean (reference 0.0183) | 0.0089 (*) | 0.0193 |
| Indirect irradiance, mean luminance of the view | 34.6 | 73.2 |
| Patina GPU, variant 1 / 2 / 3 (Development: 1.8 / 1.8 / 1.8) | 1.3 ms (**) | 1.9 / 1.7 / 1.8 ms |
| Frame with Patina, variant 1 | 14–16 ms | 6.9 ms (144 Hz limit) |

(*) With translucents already excluded: at the start it was even lower.
(**) Only gather, radiance cache and reflections: the other passes had no
timer. The medians of two runs differ by 0.1 ms at most. Low 0.8 ms,
Medium 1.5 ms, Ultra 1.75 ms, with hardware ray tracing 1.5 ms.

Areas still under the reference: the vault and the left wall (0.5–0.6).

Images in [`patina/`](patina/): [before](patina/sponza_lit_prima.jpg),
[after](patina/sponza_lit_dopo.jpg),
[path tracer](patina/sponza_riferimento_path_tracer.jpg) and
[Patina with the same lights](patina/sponza_patina_senza_cielo.jpg), overview
[before](patina/sponza_overview_prima.jpg) and [after](patina/sponza_overview_dopo.jpg).

**Comparison with the path tracer** (needs a GPU with ray queries):
`--oxide-pathtrace-reference --oxide-no-ambient` against `--oxide-no-ambient`, with
the camera still and with `--oxide-screenshot-delay 100`. The path tracer does not know
ambient light and point lights.

Routes tried and left, because the numbers did not move: more cards per mesh
with a card grid (coverage from 11.5 to 7.9%), more waiting frames
before the capture, normals flipped per mesh with inverted triangles.

**CPU cost.** The cull grid is built in parallel per slice (from 4.5 to 1 ms);
a recapture does not rebuild the card table. Periodic recaptures cost
a whole view: immediately for the cards with a modified material, the others one
every 8 frames. In the first seconds after loading,
while the cards are being captured, the frame stays longer.

**In a wood the captures never ended.** While the player walks, trees come and go around
the camera and every one of them asks for its cards, so four capture cameras drew in every
frame: 5 views and 95–99 command buffers, of which some 56 for the captures. How many run
is now `capture_budget`: 16 while the level opens (few cards captured, or a camera that has just
arrived where many objects have no coarse light, and the camera still: in a flight over a far wood
few are captured too), then never more than one new view in a frame: 3 at work for an object that
has no light yet, 1 to sharpen the others when the
camera stands still, 1 every 8 frames while it moves. A card keeps its size until the wanted one is four times smaller (`settled_size`), or walking
back and forth asked for the same picture again and again.

The flyover of the Landscape template had a second cause: the place the cards are made
around jumped between the flight and the player at every step of the physics (see
`stay_where_drawn` in `oxide_gameplay::view`), so all the trees near the camera were thrown
away and photographed again every second or two. In flight 16 views and 260 command
buffers a frame became 5 and 96.

A finished capture also makes `prepare_sdf_scene` write the tables of the objects and of
the cards again, whole: with four captures at any time that was every frame.

**One view for many cards** (`core/views.rs`, `Shot`). Terrain is split into chunks of 4 m, so
a piece of 64 m has some 260 cards, and the Landscape template 10,700: at one view each the
captures went on for more than two minutes with the camera still, and for the whole flight.
The view took the processor's time, not the pixels: 13.6 ms for a frame without captures and
17.3 with four of them, one frame in three. Now a view is as large as the cards near the one
that asked, of the same object and in the same direction, as long as its 128 × 128 pixels give
each one the texels it wants (16 cards of 32, 256 of 8) and none of them is hidden by another
(a floor under a ceiling is taken on its own). `card_capture.wesl` cuts the picture into the
cards and gives each its own depth.

**Light beyond 50 m (#244).** A card smaller than 4 texels is not kept, and for a chunk of 4 m
that is at 50 m from the camera: farther than that the floors, the roads and the walls in chunks
had no light in the cache, and every ray that landed there was black, in the reflections and in
the indirect light of all that is far. Now the chunks side by side are a group (`Chunk::group`,
at most 8 × 8 × 8 chunks: 32 m), and a group has a few **coarse cards** for all of it.

- *Made* (`core/made.rs`): the generator of any other mesh, at most 12 cards, on the triangles of
  the group. Not on the whole mesh: a road that winds fills so little of its box that it would get
  no card, and two storeys of a large building would be in the same voxel. A side of a hill that
  is seen well from above does not ask for cards from the sides (`COARSE_NORMAL_THRESHOLD`). They
  are saved with the cards of the chunks; a file from before keeps what it has and gets them
  added. A mesh in one piece has none: its own cards are as large as it is, and it keeps the rule
  of the 4 texels.
- *Size* (`atlas::coarse_resolution`): a texel every 1.5 m at most, up to 64 a side, whatever the
  distance. Of a giant mesh, that is one group, the texels are wider.
- *When*: they are wanted as far as the largest clipmap goes (225 m along each axis), which is
  where the hits are looked up, around the camera and around where it will be in a second, and leave
  20% farther. They are captured first, in turn with the near cards that have no light either, and
  before those that only want to be sharper: all those of a floor fit in one picture. While more
  than 8 objects wait for them in a level that opens, or where the camera has just arrived (a jump
  of more than 50 m), all the cameras are at work. What a walk leaves behind is captured one picture
  a frame when it stops.
- *In a walk* there is always something far that arrives: it has one capture every 4 frames, or
  every 2 when more than 8 objects wait. The near cards take turns with them, and those that only
  want to be sharper have one in four.
- *What can wait* comes last: what looks small from the camera (an object of its size would have no
  card; a town has thousands), and the sides that look neither up nor towards the camera, where a
  ray that starts from what is seen hardly ever lands. With the camera still they have a view in
  every frame once nothing else waits, and when cards that can wait are never done one capture in
  eight (`Queues::next`).
- *A changed material* takes turns with the cards that wait, so one that changes in every frame
  does not stop them. A town can share one: what is within 50 m of the camera is captured again
  first, the largest and nearest before, and the rest has its turn among the small things.
- *The periodic recapture* takes a coarse card once in eight, and the near ones have their own
  rotation: those of a town would keep it for minutes.
- *Room*: the coarse cards have at most half of the atlas, and those of what can wait are not
  taken beyond a quarter. Where they do not fit, the distance they go to shrinks a tenth at a time
  (`settle_reach`), down to 50 m: the farthest leave their place to what comes nearer. It grows
  again when there is room. The near cards leave them an eighth of the atlas in any case
  (`COARSE_LEAST`), and while they have less than that they do not go less far because it is full.
- *Read* (`sdf_scene.wesl`): each chunk object knows its own cards and those of its group, all in
  mesh space. A hit looks at the cards of the chunks around it, and where none of them is captured
  or sees the point at the coarse ones. A cell of the farthest clipmap sees some 230 chunks of a
  floor and a ray looks at 128, so the groups of a cell are written after its objects, all of them.
- *Whose light*: beyond the finest clipmap two voxels are from one to four metres, and what is
  there is not one surface. A hit takes the light of the object closest to it: its own cards, or
  the coarse ones if none of its own is captured for that side. Only then the other objects are
  looked at, and the groups of the cell, of which the one whose surface is the closest to the hit
  wins. A road lies less than a voxel above the ground that stands for a terrain, which keeps its
  own cards much farther: in any order, the road took the light of the ground. How close they are
  the wide field says (below): within the band of their fields both were 40 cm away.
- *Light* (`lighting.wesl`): the rays that light a texel start 1.25 voxels above it, of the clipmap
  they start in. With the voxel of the finest one everywhere, most of those of the ground beyond
  50 m stopped where they started, and a captured card stayed dark. In the finest clipmap nothing
  changed.
  A ray to a lamp goes from where it starts to the lamp and ends half a voxel before it, and starts
  lower for a lamp that is nearer than the lift.
  The coarse tiles come after the others in the list, and have one in eight of those lit in turn
  (`lighting::turns`), or more when the others leave some: the ground of a kilometre has more
  tiles than what is near, which would be lit three times less often. Each of the two has its own
  number of updates to average over.
- *Depth test*: the surface at the centre of a texel can be anywhere from level with the hit to
  where the slope of the hit says, at most one texel up or down, plus the tolerance of the other
  cards. On level ground that is the same tolerance as before, so the storey below, the other side
  of a slab and the room behind a wall keep their light to themselves. The width of a texel adds
  half a metre at most, and the slope with the tolerance goes no deeper than 2.4 m: a giant mesh has
  texels of fifteen metres, and a storey is three.
- *Field* (`global_sdf_compose.wesl`): the field of a mesh says no distance above its band, 40 cm
  for a chunk, and a ray stops within half a voxel of a surface: 52 cm in the third clipmap and a
  metre in the fourth. So anywhere in the box of a chunk was a hit there, and a hillside in chunks
  was a pile of closed boxes, in the dark. So a field has also a **wide field** (`MeshSdf::wide`): the
  distance as a byte every half brick, 35 cm for a chunk, up to 32 voxels away. Every clipmap but
  the finest reads it where the field says only that the surface is not near (`wide_distance`). For a
  pole or a column it says at most 10 cm more than the distance is. Outside its volume a mesh counts
  from the box of its surface, or from what the nearest point of the volume says.
- *Cost*: the cards of the chunks are not even listed for an object too far to want any. When they
  come or go the global field is not composed again and its grids stay as they are
  (`Changes::moved`), and the list of the cards is packed when most of it is empty, without the
  objects getting other numbers (`SceneLists::pack_cards`).
  The wide field is ten reads for a voxel or an object that needs it, and a few hundredths of the
  memory of the bricks. It is made and saved with the field, whose format changed.
- *Limits*: what is closer than half a voxel to a far surface does not shade it (one metre at
  200 m), and in the fourth clipmap a lamp half a metre behind a wall can be seen from the street. A
  lamp closer than half a voxel to what it hangs from loses some of its rays there. While the coarse cards of a level are more than their part of the atlas, those at the edge
  of the reach can come and go. In a town what looks small from the camera takes a picture for each
  side: see the times below. A side of a hill or of a house that comes into view while the camera
  moves waits for its turn.

The time it takes, counted in frames by the tests on the processor, with 60 frames a second and
pictures that are all drawn at the first try:

| Level | Standing still, all that is seen has light after | In a walk, the nearest object without any coarse light |
|---|---|---|
| Terrain of 1.5 km, pieces of 64 m | 2.5 s | none at 5 m/s, none at 40 m/s |
| Town, a house of 16 m every 20 m | 18 s | 143 m along the axes (200 m away) at 5 and 15 m/s, 50 m at 40 m/s |
| Town, a house of 8 m every 20 m | 27 s | |

| With the camera in the middle | Coarse cards | Pages, of 256 | Pictures to light what is seen, near cards in turn |
|---|---|---|---|
| Floor of 92 m, 529 chunks | 9 | 1 | 1 |
| Floor of 100 m (a giant: 64 chunks) | 1 | 1 | 1 |
| Terrain of 1 km, pieces of 64 m with chunks of 4 m | 768 | 17 | 135 |
| Terrain of 1 km, stand-ins of `oxide_terrain` | 192 | 3 | 39 |

These are counted by `large_grounds_take_few_cards_and_pages` on the processor. The time it takes
and the picture were not measured on a graphics card yet.

The stand-ins of a terrain (`oxide_terrain/src/gi.rs`) did not have the defect: their chunks are
128 m wide, and their cards are kept for more than a kilometre. Now they have light sooner.

**Dark at opening.** Indirect light is missing until the cards are captured,
and on Sponza it took 22–28 s. Now there are 16 capture cameras instead of 4
when the queue is long, and it starts from the large and near cards: 10–12 s in all,
and most of the light at once.

| Mean luminance of the Lit view (at steady state 41.2) | Before | After |
|---|---|---|
| 4 s after start | 11.5 | 29–31 |
| 8 s after start | 21.6 | 40 |

At steady state it stays at 144 FPS (variant 1) and 114 FPS (candles). Tried and left:
removing Bevy's shadow cascades from the capture cameras, the times do not change.

**Project from the template: nearly black shadows with the physical sky.** It was not Patina:
it also happened with GI off. Bevy takes the sky tables for ambient
light from the first camera that has the atmosphere; while editing, the game's is
off, its tables are never computed and the environment stayed black for
all. Now the atmosphere goes only on the cameras that are on
([`settings.rs`](../crates/oxide_render/src/settings.rs)).

| Color of a ground shadow (sRGB), Atmosphere sky | Before | After |
|---|---|---|
| GI off | 34 / 30 / 25 | 60 / 67 / 77 |
| Patina | 48 / 40 / 34 | 65 / 70 / 79 |

The value stays the same after changes of sky, GI and bloom, Play, Eject and Stop.
[Image](patina/template_dopo.jpg). The sky light was then added by Bevy without
occlusion, and interiors looked flat and blue: since 29 December 2026 it is Patina's
(see "The light of the sky").

## Usage

```rust
commands.spawn((Camera3d::default(), oxide_runtime::renderer::patina::Patina::default()));
```

- The `Patina` component requires `Hdr`, `DepthPrepass`, `DeferredPrepass` and
  `MotionVectorPrepass`. With `oxide_render` all opaque materials are
  deferred and every 3D camera receives the deferred prepass and `Msaa::Off`.
  `--oxide-forward` goes back to forward, for comparison.
- The editor camera receives the same `Patina` as the game camera.
- Global settings: the reflected resource `PatinaSettings`. Per camera: the
  fields of `Patina`. They are changed from the editor or via BRP.

## Visualizers

"Visualize" menu in the viewport toolbar, or:

```powershell
oxide editor viewport.view_modes --port <port>
```

```powershell
oxide editor viewport.view_mode mode=patina.global_sdf --port <port>
```

Without the editor: `--oxide-view <id>`, and `--oxide-screenshot <file.png>`
(`--oxide-screenshot-delay <s>`, `--oxide-exit-after-screenshot`) for automatic
screenshots.

| Id | Phase | Shows |
|---|---|---|
| `patina.overview` | F0–F4 | Final image in the middle; above it indirect diffuse, screen probes, reflections, direct and indirect lighting of the surface cache; below it Patina scene, global SDF, mesh SDF, cards, coverage. Every tile keeps the aspect ratio of the view. `r.visualize.overview_final=false` (the Final button in the viewport bar, `viewport.overview_final`) hides the final image and centres the ten buffers in a grid |
| `patina.gbuffer.*` | F0 | One G-buffer channel: `base_color`, `normal`, `roughness`, `metallic`, `emissive`, `depth` |
| `patina.mesh_sdf` | F1 | Camera rays against the meshes' distance fields only, color per object |
| `patina.global_sdf` | F1 | Camera rays against the global SDF clipmaps, color per clipmap |
| `patina.sdf_cull_grid` | F1 | Objects per cull grid froxel at the visible depth (heatmap 0–32) |
| `patina.card_placement` | F2 | The cards that contain the visible point, color per direction, edges in white |
| `patina.surface_cache.albedo` / `.normal` / `.emissive` / `.depth` | F2 | The proxy scene (rays against the SDF meshes) shaded by one surface cache channel |
| `patina.surface_cache.coverage` | F2 | Grey: a card of the object sees the point; green: only the coarse ones of its group do; yellow: object without a card; pink: cards present but no valid sample (R09-33). Beyond the cull grid (40 m) grey and pink say what the rays of the global field find |
| `patina.surface_cache.resolution` | F2 | Texels of the dominant card, from 8 (blue) to 128 (red) |
| `patina.surface_cache.direct` / `.indirect` / `.final` | F3 | Direct light, radiosity and final light of the cache on the proxy scene; `.final` also beyond 40 m, at the hits of the global field |
| `patina.indirect_diffuse` | F4 | Indirect irradiance of the final gather, before the albedo |
| `patina.screen_probes` | F4 | Probe positions: green the valid ones, red the invalid |
| `patina.screen_probe_radiance` | F4 | The traced 8×8 radiance of each probe, as an atlas |
| `patina.radiance_cache` | F5 | Radiance cache probes as spheres with their filtered radiance; scene colored by clipmap |
| `patina.radiance_cache.atlas` | F5 | The final probe atlas with the border; dark red: allocated but never traced |
| `patina.translucency_volume` | F8 | The mean radiance of the froxel at the visible depth, with the froxel grid |
| `patina.rt_compare` | F7 | Diffuse indirect: left half traced with the distance fields, right half with hardware ray queries |
| `patina.reflections` | F6 | Traced reflections, before the specular BRDF |
| `patina.reflection_rays` | F6 | Green: pixels with reflection rays; blue: rough specular from the gather |
| `patina.compare` | F4 | Split screen: left without Patina's indirect light, right with it |
| `patina.scene` | F3 | The scene as the GI rays see it: final light of the cache on the SDF meshes, and beyond 40 m on the global field |
| `patina.surface_cache.atlas` | F2 | The physical atlas: albedo on the left, saved depth on the right, page grid |

The G-buffer modes work on every deferred camera; the others only on
cameras with `Patina` (the label says so if it is missing). The editor puts `Patina`
on its camera. The pass runs before the UI one, so the labels
stay on top.

The ids are in the enum `oxide_protocol::visualization::Visualization`. The game
declares the ones it can draw (`oxide.view.modes`) and the editor builds the
menu from that list.

## Test benches

- `games/sponza` (project `C:\OxideProjects\Sponza`): Patina is on the camera;
  `--no-patina` removes it.
- `games/patina_test` (project `C:\OxideProjects\PatinaTest`): Cornell box,
  corridor, emissive panel and nine scanned models that are not in the
  repository (cliffs, rocks, container, vegetation). `--bench` does a fixed camera
  loop; `--camera x,y,z,tx,ty,tz` chooses the framing.
- The Showcase template (`oxide new --template showcase`): `levels/patina.scn.ron`
  is the same Cornell box, corridor, emissive panel, glossy floor and chrome
  sphere as `patina_test`, without the scanned models (their licence keeps them out
  of the repository), plus coloured cubes around the emissive panel. It is the
  scene to show and to keep working as Patina changes; `patina_test` stays the
  bench.

## F0 — Foundations (done)

What exists:
- **Crate `oxide_render`**:
  - feature `bevy` (default); the workspace declares it with
    `default-features = false`, so `oxide_import` and the CLI can use the
    cores without Bevy;
  - `patina::core` (without Bevy): units and constants.
- **Visualizers**:
  - `visualize` is the infrastructure shared with Facet: mode registry and
    active mode;
  - `ViewMode::Visualize` in the protocol (`PROTOCOL_VERSION` 5);
  - the editor's "Visualize" menu;
  - `viewport.view_mode`/`viewport.view_modes` in the control API (`CONTROL_VERSION` 4).
- **Patina**: `Patina` component, `PatinaSettings`, fixed pre-exposure
  `2^-4` (R01-08).
- **Visualizer pass**: after post-processing and before upscaling, so
  the debug colors do not go through tonemapping.

Verification (2 December 2026, RTX 4080, 1600×900, release):
- Screenshot of `patina.overview` on Sponza: the six panels are correct.
- Sponza `--bench`, in mean ms for variants 1 / 2 / 3. The machine was compiling
  for other sessions, so the numbers are noisy:

  | Configuration | Var. 1 | Var. 2 | Var. 3 |
  |---|---|---|---|
  | Forward (`--no-patina --oxide-forward`) | 8.96 | 9.50 | 13.11 |
  | Deferred (`--no-patina`) | 8.82 | 9.48 | 10.99 |
  | Patina | 9.01 | 9.45 | 11.04 |

  Deferred and empty Patina cost the same as forward. The candles do better in
  deferred: shading happens once per pixel.
- Editor (own control port) on the PatinaTest project:
  - `viewport.view_modes` lists the 10 modes;
  - `viewport.view_mode mode=patina.global_sdf` changes the viewport, and the
    toolbar button shows "Global SDF ▾".

Choices and problems:
- Deferred rendering for all cameras: it is the condition for reading the
  G-buffer (R01-02). With `--oxide-forward` it goes back to forward.
- **Problem found and fixed**: the editor camera received the deferred prepass
  with 4× MSAA still active, and the game closed on a wgpu validation
  error. Now `Msaa::Off` arrives together with the prepass.
- **Known limit**: the UI label with the visualizer's name appears when the
  game runs alone, but not over the editor camera. In the editor the name is
  on the menu button.

## F1 — Distance field (done)

What exists:
- **`patina::core::bvh`**: triangle BVH for closest-point queries.
- **`patina::core::mesh_sdf`**: bake in brick format as in the specification
  (§3.1):
  - 8³ bricks of 8 bits, 7³ unique;
  - 4-voxel band, bricks outside the band are not saved;
  - the wide field, a byte every half brick beyond the band too ("Light beyond 50 m" above);
  - flat 32-bit indirection;
  - up to 128 voxels per axis, density of 10 voxels/m;
  - test against the analytic SDF of a cube.
- **`patina::sdf`**: background bake (`AsyncComputeTaskPool`, rayon inside)
  the first time a mesh appears with at least one Patina camera.
- **`patina::saved`**, the fields kept from one run to the next, in
  `%LOCALAPPDATA%\OxideEngine\patina-cache` (`OXIDE_CACHE_DIR` says another folder instead of
  `OxideEngine`), shared by all the games of the user:
  - one compressed file for each mesh, with the fields and the cards of all its pieces and the coarse cards of
    its groups, named after their content. The same mesh with another material adds its cards to it;
  - a field is saved when its mesh has been in the world for 10 seconds, so that one that a script or a brush makes
    again and again leaves nothing. One that is made in a few milliseconds (fewer than 1000 triangles and 64 bricks)
    is never saved: opening a file that was not read for a while takes longer;
  - the folder has a ceiling, `r.patina.saved_fields_mib` (2048; 0 keeps nothing). 20 seconds after the start, and
    again when an eighth of it was written, a thread takes away the files that nobody read for longest, whatever their
    format. Reading a file moves its date, at most once a day;
  - packaging a game reads the folder and writes only in the project (`oxide_import::fields`), and a world without
    `PatinaPlugin`, as in the tests, has no folder.
- **`patina::sdf_gpu`**:
  - 3D R8 atlas of 512×512 texels and as many layers as `r.patina.distance_field_mib` pays for (64 MiB: 131,072
    bricks; 32 at Low, 128 at Ultra). It follows the quality and not the memory of the GPU, so that a level looks the
    same on two GPUs at the same quality;
  - when the meshes in use want more, `sdf_fit` bakes the heaviest again with voxels of 20, 40 or 80 cm, which take
    about a quarter of the bricks each time, and goes back to 10 cm when there is room. The log names the coarser
    ones, and a warning those that do not fit at all;
  - asset, indirection and object buffers;
  - **global SDF**: 4 clipmaps of 192³ (R16F), half-extent 25/50/100/200 m,
    composed on the GPU from the SDF meshes;
  - per-view **cull grid**: 64 px tiles and 22 logarithmic slices up to 40 m
    (R05-04).
- **Shader** `sdf_scene.wesl`: sampling, sphere tracing of the SDF meshes
  (64 steps, R05-06) and of the global SDF (256 steps per clipmap, R05-10).

Verification:
- `cargo test -p oxide_render --no-default-features`: BVH against brute force,
  cube SDF, serialization, resolution limits.
- Screenshots of the three visualizers on `patina_test` and on Sponza: correct shapes.
  The detail of Sponza's large meshes (up to 36 m) is limited by
  128 voxels per axis.
- First bake of Sponza (342 meshes): under 60 s in the background. From the cache
  loading is immediate. Cache: 465 files, ~50 MB across the two projects.
- `patina_test --bench`: 5.25 ms without Patina, 5.47 ms with. The cost is the
  recomposition of the clipmaps while the camera moves.

Differences from the specification (to review when needed):
- **A single mip per SDF mesh**, the most detailed, the only one the specification
  traces. The coarse mips for streaming will come with Facet.
- **Sign** from the normal of the closest triangle (pseudo-normal on
  edges/vertices), not from counting rays on back faces. Open meshes
  and vegetation have noisy signs: it shows on scanned plants.
- **Bake at first use** while a game is developed, **with the package** for who plays it
  (`core::made`, `oxide_import::fields`): the archive has one file (`oxide/patina.oxfields`: a table
  and then the fields and the cards, read one by one) with those of the models with virtual
  geometry, at the finest detail, both as placed by hand and as scattered by a terrain. They are
  found by the triangles they were made from, so nothing has to match but those. What
  depends on the scene the game still makes by itself: a coarser field when the atlas is full, a
  model without virtual geometry, a material of another kind on a model.
- **Global SDF clipmaps dense, not paged**, recomposed in full:
  - when the camera moves out by 1/8 of the extent from the center, or when an
    object that touches it changes (old and new bounds);
  - one clipmap at a time, in 8 slices along Z (one per frame); while the
    clipmap is being composed it is not traced and rays move on to the next;
  - no coverage or object grid: they will arrive with the surface cache (F2), which
    needs them for shading the hits.
- **Cull grid built on the CPU** by projecting the objects' spheres, without the
  test against the depth hierarchy (R05-05 SHOULD).
- **Clipmap object grid** on the CPU, its layers shared among the threads, sampling the mesh's
  SDF at the cell center: an object enters only if its
  surface is within half a cell diagonal plus the band. The grid is not made again when something
  changes (`patina::lists`): a clipmap that moves does it by whole cells and keeps the lists of
  those it still covers, and an object that arrives, leaves or moves goes in and out of the cells
  it touches. When many change together (a part of a large world that arrives) all the threads
  look for them.
- **What arrives goes to the GPU a part at a time** (`patina::sdf_gpu`): at most 2,000 places of
  objects in a frame, the rest in the next ones, and when the field of a shape is ready only the
  objects that have that shape are listed again. Without this, the frame in which a city of
  fourteen thousand objects arrived was 131 ms long. Who looked at a shape that goes away does not
  wait for its turn: its place in the atlas is somebody else's at once.
- **The list of what is in the scene** (`patina::scene`) is shared with the render world in parts
  of 256 places: one object that moves copies its part, not the list of a whole city.
- **The lists for the shaders** (`patina::lists`) are made again when most of their places are empty,
  as after a large level. Objects and cards have other numbers then, or there is none left, so the
  new lists say that they are new (`Changes::again`), and the tiles to light and the grids of the
  global field are made again with them. Whose light a tile of the atlas holds is known by the entity
  of its card, not by its number: what stays keeps its light.
- **Moving objects**: a changed transform recomposes the clipmaps
  that touch the old or the new bound. The specification separates static and movable caches; to do if a game
  with lots of physics needs it.

### Sponza in the editor (fix)

Sponza opened in the editor dropped to 2 FPS (500+ ms frames, up to the BRP
timeout). Cause: every frame all the clipmaps came out as needing recomposition:
- the order of the instances changed from one frame to the next (ECS query);
- every finished bake invalidated the whole scene;
- a 192³ clipmap with hundreds of objects per cell cost hundreds of
  ms.

Fixes: instances sorted by entity, invalidation only of the touched clipmaps,
composition in 8 slices, grid pruned with the SDF. Verification
in the editor (own port, Sponza): stable 70–90 FPS for 2 minutes, 25 FPS
with the Overview (6 visualizers per frame). The validation error on the
swapchain (`imageFormat-01778`, STORAGE) does not reproduce on this branch.

### Sponza in the editor with the game in debug (fix)

The editor compiles the game in debug: Sponza froze for minutes (one thread at
100%, editor and BRP stopped). Two causes:
- **Upload of the SDF mesh bricks**: one `write_texture` per brick (512 bytes),
  tens of thousands in the same frame when the library comes from the disk
  cache. With the Vulkan validation layer of debug builds the frame lasted
  minutes. Now consecutive bricks of the same atlas row go in a single
  copy, and at most 4,096 bricks (2 MB) per frame: a journey that meets new
  shapes does not hold a frame. The objects are made again once, when the last
  shape has arrived.
- **Empty but valid clipmaps**: the composition advanced by one slice even
  when the dispatch did not start (pipeline or bind group not yet ready
  at startup). The clipmaps came out valid but empty, and the indirect light stayed black
  forever (it sometimes happened in release in the editor too). Now the slice advances
  only after the dispatch. For the same reason the radiance cache restarts from zero
  if a frame's update does not start.

Verification: Sponza debug in the editor (own port), 24–26 FPS, global SDF
composed, indirect light and visualizers correct. The first upload frame lasts
0.3 s in debug.

## F2 — Proxy scene and surface cache (done, with limits)

What exists:
- **`patina::core::cards`**: card generation of ch. 02, all four steps:
  - 10 cm grid, at most 64 voxels per side (32 above 100,000 triangles);
  - surfels with 32 rays per column that cross all intersections, and
    hemispheric test of the interior surfels;
  - greedy exterior and interior clusters;
  - at most 12 cards, 32 for a chunk of a large mesh; its group has coarse ones too ("Light
    beyond 50 m" above);
  - only exterior cards for double-sided materials.
  - Test: a closed box gives the 6 exterior cards, a room also the interior ones.
- **`patina::core::atlas`**: allocator with 128 pages and sub-allocation by
  size class, and the card's desired resolution (R03-07).
- **`patina::surface_cache`** (main world): per-entity card state,
  resolution by distance, allocation, requests in distance order,
  a budget of capture cameras (`capture_budget`), periodic recapture of the oldest card (R03-20).
- **`patina::surface_cache_gpu`**: 2048² atlas (albedo RGBA8, normal RGBA8,
  emissive RGBA16F, depth R32F) and copy of the capture camera's G-buffer
  into the card's rectangle.
- **Sampling** `sample_cards` (R03-21): cards chosen by the normal,
  four bilinear texels weighted by depth coherence.
- SDF and card bake on a **thread pool of its own** (half of the cores), small
  meshes first. Disk cache also for the cards (`.pcard`).

**How a card is captured.** An orthographic Bevy camera along the card's axis,
with a deferred prepass, draws only the card's entity: it receives for a few
frames an extra `RenderLayers`, the camera's. Lights stay on layer 0,
so the capture cameras do not compute shadows. The camera's G-buffer is copied
into the atlas. This way the capture uses Bevy's materials (textures, emissive,
normal maps) without shaders of its own, and it will also work with Facet, which respects
`RenderLayers` per view.

**Emissive units.** Bevy shows an emissive colour as it is, whatever the
exposure (`emissive_exposure_weight` is 0 for `StandardMaterial` and for the
material graph): an Emissive of 1 is white on screen, 4 is four times brighter.
In the G-buffer it is therefore in the units of the screen, while the cache keeps
radiance times its pre-exposure. The capture divides the emissive by the exposure
of the view Patina lights (the active camera with Patina, `PatinaLights::exposure`)
and multiplies it by the pre-exposure: at Bevy's default EV 9.7 an Emissive of 1
is about 1,000 nits and lights its surroundings as a lamp would. Until this was
done the emissive entered the cache a thousand times too dim, and emissive
meshes lit nothing (GitLab #15). Above 40 (the ray limit, 40 times the
camera white) the light the rays carry is clamped against fireflies.

Problems found and solved along the way:
- **Bevy screenshots blocked.** The bakes ran on the `AsyncComputeTaskPool`,
  where Bevy also completes screenshot readback; now they have a pool
  of their own.
- **Several cards of the same entity in the same frame** overwrote each other's
  render layer; now the layers are decided once per frame, starting from the
  original layer.
- **Card x axis**: it must be `y × z` to match the "right" of the
  capture camera, otherwise the image is mirrored. The card cameras are
  `axes::Unmirrored`, unlike the others.
- **The first captures came out empty**: the capture view draws after a couple
  of frames (Bevy pipelines and render phases). Every capture now waits 2 frames,
  and one that could not be drawn does not reach the atlas ("New materials" below).
- **One card that can never be drawn** kept all the objects of its material without
  light: the material waited, and then the same card was the first in the queue
  again. Now the card waits longer than its material (from half a second to 16),
  so each try is for another one. `RUST_LOG=oxide_render::patina=debug` names it.
- **Hits of large SDF meshes outside the cards' thin box**: the sampling
  bias is now at least one voxel of the mesh.

Verification (screenshots on `patina_test`, camera `-1,4,10 → -6,1.5,-4`):
- `surface_cache.albedo`: cliffs, container, ground, Cornell box walls
  (red, white, green) and inner boxes are sampled correctly from the
  cache. Some parts of the palm stay pink: double-sided vegetation has
  only exterior cards, as in the specification.
- `surface_cache.atlas`: pages with coherent albedo and depth.
- `overview` with the six panels; `card_placement` with the Cornell cards.
- Core tests: 12, all pass.
- Sponza: 1860 cards, 1319 captured after 4 minutes (first bake included), 85
  pages out of 256. The **coverage is poor**, see the limits below.
- Cost: not reliably measurable tonight. The same bench varies from 7
  to 19 ms between two runs, because the machine is compiling for other sessions.
  Per-pass GPU timestamps are needed, to be added.

Differences and limits (to review):
- **Cards of at most 128 texels** (one page), without levels beyond, virtual
  page table or high-resolution pages from feedback (R03-05/06, R03-12…14). Large
  meshes have little detail in the cache.
- **No resample** of the lighting between resolutions (R03-18/19). A card
  keeps its old rectangle until the new one is captured, then the new one is
  among the first to be lit again.
- **Card visibility threshold at 4 texels**: the specification gives no default.
  Beyond it a small object has no light in the cache (a box of 4 m at 50 m, one
  of 2 m at 25); a large mesh has its coarse cards.
- Card bake time: from seconds to minutes for meshes of 100,000+ triangles
  at first start; then from the cache.

## F3 — Surface cache lighting (done, simplified)

What exists (`patina::lighting`, shader `lighting.wesl`):
- **Light atlas** next to the material ones:
  - direct: irradiance, RGBA16F;
  - indirect: irradiance in rgb9e5 inside an R32Uint, which can be read and
    written in the same pass for accumulation;
  - final: radiance, RGBA16F;
  - all with the fixed pre-exposure `2^-4` (R04-01).
- **Direct light** per texel (R04-08…12):
  - Bevy's directional, point and spot lights, with Bevy's units (lux;
    lumen → candela) and the range window. The sun is the one the ground gets
    (see below);
  - the picture of a spot light (`LightPattern`, see [rendering.md](rendering.md)),
    from a copy of 64×64 texels, an average of it (`patina/light_pictures.rs`).
    The copy is drawn again when the picture changes, also in the same texture (a file
    imported again, a video). A new picture, or one that changes after standing still for
    `RADIOSITY_MOST_UPDATES` frames, starts the average of the radiosity and the radiance
    cache again; the frames of a video do not;
  - shadows traced on the global SDF, origin offset along normal and light as
    R04-12, bias of one voxel of the finest clipmap, and of 1.25 voxels of
    their own in the others. No shadow maps (R04-11).
- **Radiosity** (R04-15…20):
  - one probe per 4×4 texel block, 16 rays with cosine distribution (one
    per texel of the block), one in each of 4×4 cells of the hemisphere,
    moved at every update by the R2 sequence;
  - hits shaded with the previous frame's final cache light;
  - misses: the sky (`sky_light`: the view's environment map, plus `GlobalAmbientLight` as radiance), so the cache has the light of the sky and passes it on;
  - ray intensity limit;
  - temporal accumulation `1/(1+n)` per tile. n ≤ 4 while the lights change;
    once they stand still it grows until the average covers 128 frames, what 4
    updates take with a full atlas, and at most 64 updates
    (`lighting::radiosity_updates`). A tile whose place in the atlas belonged
    to another card starts again from one update. The value is rounded at random
    to the 9 bits of rgb9e5, or so long an average would stop short of it.
- **The sun of the cache** (`patina::atmosphere`, #180). In a view with the
  atmosphere Bevy multiplies its direct light by the transmittance of the air
  towards the sun and by the part of the disc above the horizon; the cache did
  not, and the bounce was too white at noon (the clear sky lets through 0.92,
  0.82, 0.67 of red, green, blue) and far too strong at sunset (0.43, 0.15,
  0.02 at 5°, a tenth of the red and nothing else at half a degree). Now
  `gather_lights` gives every directional light the same two numbers, before
  the average of the clouds: without an atmosphere they are 1.
  - They are computed on the CPU, with the sums, the steps and the medium of
    Bevy's table. The table itself belongs to a view and is drawn with it, after
    the cache was lit: it would be that of the frame before, and the limit of
    the rays and the detection of changes need the number on the CPU.
  - One number for the whole cache, for a point on the ground under the camera:
    on a mountain of some thousand metres the sun is a little stronger than
    that.
  - Who reads `PatinaLights` gets this sun: the cache, and through it the gather,
    the radiance cache, the reflections, the fog volume and the reflections of
    the water; and the limit of the rays (never less than a white surface in
    full sun), since no surface of the cache is lit by more. Who reads the
    `DirectionalLight` or Bevy's lights does not change: the direct light, the
    clouds and the light through the leaves apply the transmittance by
    themselves, while the height fog, the overcast sky, the far rain and the
    water take the sun above the air, as before.
- **Composition** `(direct + indirect) · albedo/π + emissive`, albedo
  limited to 0.99, finite values (R04-21).
- **Global SDF hit → surface cache.** The 16³ object grid built to
  compose each clipmap now stays on the GPU. At a hit the objects of the
  cell within two voxels are sampled (like the specification's object grid, §5.5),
  beyond the finest clipmap the closest one first.
- **Amortized work**: 2048 tiles (1/32 of the atlas) per frame. First the tiles
  whose place in the atlas belonged to another card or to nobody, up to three
  quarters of them, then the others in rotation, the coarse cards with a part
  of their own. In turn with the rest a card
  that had just come stayed without light, or with somebody else's, for up to
  32 frames. Multiple bounces from the feedback of the final
  light (R04-23).

Verification (screenshots on `patina_test`):
- `surface_cache.direct`: shadows of the Cornell box and of the container on the ground, the
  point light inside the Cornell, the cliff lit by the sun.
- `surface_cache.indirect`: green of the right wall on the ground outside the
  box, red inside, orange bounce from the cliff.
- `scene`: the lit proxy scene, as the rays see it.

Differences from the specification and limits:
- **A single budget and simple rotation** instead of the 16-bucket priority
  histogram and the two separate budgets (R04-02…05).
- **Probes without SH** (R04-19): each texel takes the mean irradiance of its
  4×4 block, so blocks are visible; no spatial filter between probes
  (R04-18).
- **Shadows on the global SDF** (26 cm voxels): on very irregular surfaces
  (cliffs) patches of blocky self-shadowing remain. The SDF meshes would give more precise shadows
  near surfaces.
- **No tile shadow mask** or 2×2 optimizations (R04-10, R04-13); no
  IES or rect light; of the pictures of the lights, only those of the spots.
- **No dithering** of low-precision writes (R04-22).
- **No resample** of the light when a card changes resolution (R04-24):
  the card restarts from zero.

## F4 — Final gather and composite (done, simplified)

What exists (`patina::gather`, shaders `gather.wesl` and `composite.wesl`):
- **Probes**:
  - one per 16×16 pixel tile, with a common jitter that changes every frame
    over 8 positions (R07-01);
  - position and normal from the G-buffer;
  - no adaptive probes (R07-02/03).
- **Rays**:
  - 8×8 per probe on an equal-area octahedron, with per-probe and per-frame jitter;
  - directions below the surface are reflected into the hemisphere;
  - trace chain (R07-07): SDF meshes of the probe's froxel (F1 cull grid)
    up to 1.8 m, then global SDF up to 100 m, then sky;
  - radiance from the hits with the surface cache's final light (F3);
  - ray intensity limit.
- **SH L1 per probe** (R07-11, which asks for L2), per-pixel interpolation of the 4
  nearby probes with bilinear weight × plane weight `exp2(-10000 (d/z)²)` (R07-04)
  and fallback without plane weight.
- **Spatial filter between probes** (R07-10): 3×3 passes over the SH of the
  probes, ping-pong between two buffers. A neighbour counts with a looser plane
  weight `exp2(-1000 (d/z)²)` (seen from the centre probe) times
  `smoothstep(0, 0.75, n·n')`, so light does not cross depth edges or sharp
  corners, while probes on rock and foliage, whose normals rarely agree, still
  average. `r.patina.screen_probe_spatial_filter_passes`
  (`gi.ScreenProbeGather.SpatialFilterNumPasses`), default 3, 0 turns it off.
- **Temporal accumulation** with the prepass motion vectors (R07-16): the history
  is read bilinearly from the four texels around the previous position, each
  rejected when its depth differs by more than 10%. The new frame weighs
  `1 / frames`, where `frames` (an R32F texture next to the history) restarts at
  1 after a disocclusion and grows up to `r.patina.screen_probe_max_frames_accumulated`
  (`gi.ScreenProbeGather.Temporal.MaxFramesAccumulated`), default 20: a
  disoccluded area converges at once instead of at 10% per frame.
- **Spatial denoise** of the accumulated irradiance: a horizontal and a vertical
  pass, nine taps 6 px apart (wider than a probe tile, whose error all its
  pixels share), weighted by `exp2(-1000 (d/z)²)` from the pixel's plane and by
  `(n·n')⁴`. The neighbours weigh `r.patina.screen_probe_denoise / √frames`
  (default 2, 0 turns it off): strong where the history is short (camera
  motion, disocclusions), mild on a still image, which keeps its detail. The
  result is not fed back into the history. About 0.2 ms at 1600×900.
- **Composite** after Bevy's deferred lighting and before the opaque pass:
  additive sum `irradiance × diffuse color / π`, brought back from the
  fixed pre-exposure to the view's exposure; nothing on unlit materials
  (R01-23).
- Patina cameras receive `AmbientLight { brightness: 0 }`: Bevy's constant
  ambient light is removed, the gather replaces it (the sky enters
  from the rays). Bevy's environment map is not added to them either: see
  "The light of the sky".
- `--oxide-timing` (any game with Patina) writes the passes' GPU times to the log.

Verification on `patina_test`:
- `compare` and Lit against `--no-patina`: with Patina the shadowed faces of the Cornell
  boxes take the green and red of the walls and the light follows
  occlusion. Without it, Bevy's constant ambient gives a uniform gray.
- `indirect_diffuse`: smooth irradiance with the color of the walls on the boxes.
- Temporal noise of `indirect_diffuse` with the default camera, still: per-pixel
  standard deviation of the luminance over separate screenshots (after 20 s),
  relative to the mean. Without the spatial filter and 10 frames 0.0045; with 3
  passes and 10 frames 0.0025; with 3 passes and 20 frames (the default)
  0.0016. Flat surfaces become still; what is left is on the cliff, the
  foliage and the edges.
- Noise by region (cliff, fern, floor), relative standard deviation of the
  luminance over 16 frames (`--oxide-screenshot-count 16`, optionally
  `--oxide-screenshot-interval`). Without accumulation
  (`r.patina.screen_probe_max_frames_accumulated=1`, what a moving camera
  shows): before the looser probe filter and the denoise 0.030 / 0.052 /
  0.0076, after 0.012 / 0.030 / 0.0068. Still, frames 0.5 s apart with the
  default accumulation: 0.0022 / 0.0033 / 0.0014 before, 0.0012 / 0.0025 /
  0.0012 after. The converged image shows no new leaks or blur.
- Frame to frame in the lit image, what flickered most with a still camera
  was the reflections (the mirror floor and the chrome sphere), not the
  diffuse indirect light: see F6 for their measurements.
- GPU: final gather 0.15 ms at 1600×900 (RTX 4080, `--oxide-timing`). The
  surface cache and global SDF passes were not measured: they run with their own encoders outside
  Bevy's graph.

Differences and limits:
- **No screen trace** on the depth buffer (R07-07, first stage): details
  below the resolution of the SDF meshes cast no shadow.
- **No importance sampling** (R07-06) or rough specular (R07-14). The short-range
  occlusion (F4 of the plan, R09-01…10) is there in its screen-space version: see
  "Short-range occlusion".
- **The spatial filter works on SH**, not on the octahedral radiance with the
  angle error of the hit distance as in the specification: neighbours are
  accepted by plane and normal only. On foliage the error of a probe covers its
  whole 16 px tile and changes with the jitter of the placement, so the noise
  stays higher than on flat surfaces (no adaptive probes yet).
- **SH L1 instead of L2.**
- With the very strong sun of `patina_test` the difference in deep shadows is
  small.

## F5 — Radiance cache (done)

What exists (`radiance_cache.rs`, `radiance_cache*.wesl`), an opaque instance of the
screen probes (ch. 06 §2):
- **Probe clipmap**: 4 levels of 48³ cells around the camera, the first
  with a half-extent of 25 m (cells of 1.04 / 2.08 / 4.17 / 8.33 m). Each level
  snaps to its cell, so the probes sit on multiples of the cell and
  those of different levels coincide.
- **Indirection** of 4 × 48³ words, rebuilt every frame: it is cleared, the
  screen probes mark the eight probes that interpolation will read (fade
  of one cell at the border, dither 0), the previous frame's probes survive if they are
  still in the clipmap and marked less than 8 frames ago, the others go back to the
  free list.
- **Allocation** from the free list or from the allocator, up to 8192 probes; beyond that,
  the probe is lost as in the specification.
- **Priority**: 16-bucket histogram. New probes (bucket 0) are always traced;
  then what counts is the age of the light since the last use, divided by
  level + 1. Budget of 256 probes per frame × update rate,
  at most 1024.
- **Trace**: 16×16 rays per probe on the equal-area octahedron, without jitter, from
  `TMin = √3 · cell` to the maximum distance, against the global SDF with the
  surface cache light; sky on misses.
- **Spatial filter** with the six neighbors of the same clipmap: angle weight
  (threshold 0.2 rad, the neighbor's distance limited to ours) and
  two-way visibility test at 2 · TMin. **Temporal accumulation** with weight 0.25,
  zeroed for new probes.
- **Final atlas** 2304×1152 RGBA16F, 18×18 texels per probe with the octahedral
  border, filterable.
- **Lookup** in the final gather: the ray stops at `TMin + √3 · cell`
  (3.6 m in the first clipmap); if it hit nothing it reads the eight probes
  with trilinear weights and parallax correction on a sphere of 1.5 · TMin.
  If no probe has data yet, the ray goes on to the end.
- **Reset** (R06-16): first frame, pre-exposure change, on
  re-enabling, and when the global light clearly changes
  (`PatinaLights::same_global_light`): the number of the lights, a color or the
  sky by 5%, the direction of a directional by a degree; not the position of
  local lights. So a sun that crosses the sky does not restart it at every
  frame: in between, the probes follow as their turn comes. The 5% of a
  directional light is of what it has above the air: near the horizon the air
  takes 5% of the rest every few hundredths of a degree, and a sunset would be
  a new light every few frames. A light that is black on both sides is the same
  wherever it is, so the sun under the horizon restarts nothing. From 2° down to
  the night that is ten restarts at most, at any speed of the day; the average
  of the radiosity (`SteadyLights`) has the same rule. The reset frame retraces
  up to 1024 probes.
- `PatinaSettings::radiance_cache` (default on), or
  `--oxide-patina-no-radiance-cache` for comparisons.

Verification:
- `cargo test -p oxide_render`:
  - probes on multiples of the cell, coinciding across levels;
  - clipmaps still while the camera stays in the cell;
  - the light signature changes with color, sun, sky and number of lights, not
    with a moving local light, nor at every frame of a sun that crosses the sky.
- Visualizers `radiance_cache` (probe spheres) and `radiance_cache.atlas`, on
  `patina_test`, Sponza and in the editor: probes allocated around the visible
  surfaces, about a third of the atlas used.
- Sponza, 1600×900, RTX 4080, `--oxide-timing`:

  | | final gather | radiance cache | total |
  |---|---|---|---|
  | without cache | 1.25 ms | — | 1.25 ms |
  | with cache | 0.91 ms | 0.31 ms | 1.22 ms |

  The gather's long rays cost a quarter less and the cache pays them back.
  `indirect_diffuse` with the cache is cleaner in large spaces (upper
  loggia, floor). High-frequency noise drops by 8%.
- Editor with Sponza: 75–85 FPS with the cache on.

Differences and limits:
- **Probes of 16×16 rays** instead of 32×32 and a single mip: a 32 atlas with
  8192 probes would be 4× larger and the trace 4× more expensive.
- **Uniform cost**: no half or double resolution probes by distance
  (§2.3.4) and no "force downsample".
- **No `T²/…` correction** of the intensity in the parallax.
- **No adaptive probes** and no instances for
  translucency and the irradiance field.
- **Reflections do not read the cache yet**: they trace to the end.
- The cache is per view: two Patina cameras have two caches.

## F7 — Hardware ray tracing (done)

What exists (`hardware_rt.rs`, `hardware_rt.wesl`):
- **Solari scene**: `bevy_solari::scene::RaytracingScenePlugin` (BLAS, TLAS,
  bindless buffers), feature `bevy_solari` of Bevy in `oxide_render`. The
  `SolariLightingPlugin` is not there: the light stays Patina's.
- **RT copies of the meshes**: Solari wants exactly position, normal, UV and
  tangent with 32-bit indices. For each visible entity with `Mesh3d` and
  `StandardMaterial` Patina creates an internal child (`PatinaInternal`, hidden
  in the editor) with `RaytracingMesh3d`:
  - the copy has the real positions; normals, UVs and tangents are filler;
  - there is a single neutral material;
  - up to 4 million vertices converted per frame, one copy per source
    mesh.
  Solari does not look at visibility: the child loses its `RaytracingMesh3d` when
  the entity hides (Sponza variants).
- **Ray queries** in the final gather, in the reflections and in the radiance cache
  probe trace, in place of SDF meshes and global SDF:
  - geometric normal from the hit triangle, no culling;
  - light from the surface cache with the objects of the finest clipmap's cell
    (like the global SDF hits). A hit seen in a reflection also gets the light of
    the environment map, which the cache does not have.
- **Pipeline variants** with `HARDWARE_RT`: the `hardware_rt.wesl` module is
  imported only with `@if(HARDWARE_RT)`, so without RT the shaders contain
  neither ray queries nor binding arrays.
- **One decision for the whole view** (R01-04): `PatinaSettings::hardware_ray_tracing`
  (off by default, `--oxide-patina-hardware-rt`). It also requires that the GPU has
  Solari's features, that all visible meshes have the copy, and that the TLAS
  and pipelines are ready in the frame. Otherwise the distance fields are used.
- `HardwareRtStatus` (main world → render world): supported, requested, meshes
  ready, meshes waiting.

Verification (RTX 4080, 1600×900):
- `cargo test -p oxide_render`:
  - the decision: GPU without the feature or meshes in preparation → distance field;
    `rt_compare` → right half;
  - the copy satisfies Solari's compatibility check (U16 → U32 indices,
    attributes in order), lines are discarded.
- `rt_compare` on `patina_test`, on Sponza and in the editor (own port): the two
  halves are consistent.
- On Sponza the RT image is cleaner: no dark patches at the base of the
  columns and under the loggia. The large meshes' distance fields (voxels up to
  0.67 m) occlude too close to the floor. Mean luminance of the indirect light
  35 with SDF, 45 with RT.
- Sponza `--bench --oxide-timing`:

  | | gather | radiance cache | reflections | frame (var. 1 / 2 / 3) |
  |---|---|---|---|---|
  | distance field | 0.90 ms | 0.31 ms | 0.13 ms | 16.6 / 16.1 / 18.4 ms |
  | ray tracing | 0.60–0.72 ms | 0.33–0.41 ms | 0.11–0.13 ms | 16.7 / 16.4 / 20.1 ms |

  Patina's passes cost less with ray queries. In variant 3 the frame
  costs 1.7 ms more for the TLAS of 10,000 candles.

Problems encountered:
- **It never started in some games (#191).** Bevy makes the resources of the ray
  tracing scene in `RenderStartup` (`init_gpu_resource`), in no order with the
  systems of others. Patina's pipelines looked for them in the same schedule: when
  they came first they had no variant with hardware rays, and the view stayed on
  the distance fields until the game was started again, Ultra included. They are
  now ordered after them (`hardware_rt::after_the_scene`). `HardwareRtInUse` tells
  what the last view really traced with: `rt_compare` says so in its label, and the
  log warns when the rays asked for have not started after 20 seconds.
- With the RT copies on the entities themselves, so with their materials,
  variant 3 of Sponza froze: CPU and GPU stopped, no frames. The 10,000
  emissive flames become Solari lights. With the children and the neutral material the
  freeze disappears. The exact cause inside Solari is not isolated.

Differences and limits:
- **No hit lighting** or material evaluation at hits: the light comes
  from the surface cache, so where cards are missing (Sponza) hits are black
  as with the distance fields.
- **World cache** (off by default in the specification) not implemented; the
  `world_cache` visualizer is not registered.
- **Surface cache shadows** still with the distance fields: the lighting
  passes run in their own encoders outside the graph.
- **Far field** (§2.3.9) and trace of distant instances not separated: the TLAS is
  a single one.
- The RT copies duplicate the vertices in GPU memory (48 bytes per vertex, with
  filler normals, UVs and tangents); not measured.
- **Without ray queries** Solari's plugin does not load (warning in the log), the
  `HARDWARE_RT` variants are not created and Patina stays on the distance fields,
  even with `hardware_ray_tracing` on or in Ultra; `rt_compare` writes
  "hardware RT not supported by this GPU" in the label. To test it on a
  GPU that has them: `OXIDE_DISABLE_RAY_QUERY=1` in the environment of the game (or
  of the editor, which passes it to the game) creates the device without the feature.
  Tested on PatinaTest (RTX 4080 without ray queries, Development game): Cornell
  box with colored bounces, reflections on the sphere and on the slab, 137 FPS
  in the viewport; in Ultra with `hardware_ray_tracing` on no errors
  (`docs/patina/senza_ray_query.jpg`).

## F8 — Polish (done, simplified)

### Scalability levels (R01-29)

`Patina::quality` (`PatinaQuality`), per camera, and the
`global_illumination` group of the `RenderSettings`:
- `mode`:
  - `Game` (default): leaves Patina as the game set it, but sets its
    quality;
  - `Off`: removes Patina from the camera, and Bevy's light remains;
  - `Patina`: puts it on, with the chosen quality.
- `quality`:

  | Level | What it does | Patina on Sponza (GPU ms) |
  |---|---|---|
  | Low | irradiance field gather, cache light at half speed | 0.47 |
  | Medium | screen probes without SDF meshes, no reflection rays | 1.09 |
  | High (default) | screen probes with SDF meshes and reflections | 1.34 |
  | Ultra | like High, plus hardware ray tracing if available and double the radiance cache probes | 1.08 (with RT) |

- `--oxide-patina-quality low|medium|high|ultra` for testing.
- Without SDF meshes the global SDF starts two voxels of the finest clipmap away:
  starting from zero it hit the surface itself and Medium came out nearly black.
- The surface cache light is shared by all views: it slows down only if
  all Patina cameras are Low.

### Irradiance field gather (R09-18…21)

The Low quality uses the view's radiance cache as an irradiance field:
- TMin 0;
- after the filter, each traced probe saves L1 SH of the irradiance and a
  validity: it is not valid with more than a quarter of the rays hitting within
  5% of a cell, that is probes inside geometry;
- per pixel, the eight surrounding probes with trilinear weights × back-face
  weight (squared wrap), then the same temporal accumulation as the gather;
- no rays per screen probe: the screen probes serve only to mark.

Differences: no probe relocation or occlusion test (distance variance);
areas under porticoes get less light than with the screen probes.

### Volume for translucents and fog (ch. 09 §4)

`translucency_volume.rs`:
- **Froxels**: 32 px, 26 exponential slices (`log2(d + 1) · 4`) up to 80 m.
- **Rays**: 9 per froxel, on the 3×3 octahedron with position (Halton)
  and direction jitter. Global SDF up to handoff, then opaque radiance cache (only
  if the eight probes are nearly all there: froxels do not mark), then the rest
  of the ray or the sky.
- **Content**: mean radiance and luminance band 1, temporal accumulation
  0.9 reprojected.
- **When it runs**: only on cameras with Bevy's `VolumetricFog` and at least one
  `FogVolume`, or with the `patina.translucency_volume` visualizer. Cost
  0.52 ms on `patina_test`.
- **Consumer**: an additive pass after Bevy's volumetric fog. Along the
  pixel's ray, slice by slice, the scattering of the `FogVolume`s (density ×
  scattering × color, isotropic phase) diffuses the froxel's radiance, with
  extinction per segment.
- `patina_test --fog`: a fog box above the scene, with the
  `VolumetricLight` on the sun.

Differences:
- **Bevy's translucent materials do not read the volume**: their shaders would
  have to be touched. They keep Bevy's ambient light.
- No spatial filter, no dedicated radiance cache (§4.5), isotropic
  phase instead of Henyey-Greenstein.

## F6 — Reflections (partial)

What exists (`reflections.wesl`, in the gather system):
- **Dedicated rays** on pixels with roughness below 0.4
  (`gi.Reflections.MaxRoughnessToTrace`):
  - one per 2×2 block, with the traced pixel rotating every frame (R08-05);
  - direction from a GGX sample of the normal, exact mirror below 0.001
    (R08-06). The samples of a pixel follow the R2 sequence over the frames,
    shifted by a random offset per pixel, so the accumulation converges
    faster than with white noise;
  - chain screen trace → SDF meshes → global SDF → sky, with the surface
    cache light at SDF hits. In the global SDF a ray passes over its own
    surface (`trace_far`): leaving a floor at a low angle it stays for metres
    within the half voxel where the field already says "surface", and the
    floor mirrored itself in a dark band towards the horizon;
  - intensity limit.
- **Screen trace** first (ch. 08 §3): up to 48 steps along the ray projected
  on screen (at most 40 m), with the depth of the ray interpolated in screen
  space and a hit where the ray goes behind the depth buffer by less than
  max(0.2 m, 4% of the depth), refined by bisection. The light of the hit
  comes from the previous frame (`SceneColorHistory`, a copy of Bevy's main
  texture after the main pass), reprojected with the motion vectors and
  divided by the view exposure. A hit is rejected, and the ray goes on to the
  distance fields, when it is a back face, was off screen in the previous
  frame, is closer than 10 cm (under the bulge of a sphere the depth buffer
  shows the sphere itself) or is not on the ray (the edge of an object in
  front). So what is on screen reflects with its real shape and material: the
  chrome sphere next to a mirror floor reflects as chrome, not as the coarse
  shape of its distance field, which has only the light of the cache.
- **Metals in the cache** (#190, step 1). The cache keeps diffuse light alone,
  and a metal has none: where a ray hit one it found black, and mirror spheres
  next to each other reflected one another as black shapes. The capture now
  gives a metal the albedo it would have if it were fully rough
  (`cached_albedo` in `card_capture.wesl`): its colour times 4/3 (1 − ln 2) =
  0.409, what the GGX lobe of roughness 1 sends back on average over the
  hemisphere (one bounce, so rather less than more). Everything that is not
  metal is as before. The albedo of the atlas is the only one a hit has, so
  this covers every ray (mesh and global distance fields, hardware, the
  radiosity of the cache itself) and everything that is in the scene through a
  stand-in (terrain, foliage, Facet fallback meshes), and the water. It is a
  colour, not a picture: mirrors inside mirrors are step 2.
- **The sky**: a ray that nothing stops brings back the environment map along
  its direction (`sky_light`), read as wide as the roughness of the surface
  makes its reflection; what the rays hit has the light of the sky from the
  surface cache. Bevy adds no environment map on a view with Patina, so there
  is nothing to take away from it (see "The light of the sky"; #138 below is
  the story of when there was). The settings do not also turn on Bevy's
  screen-space reflections on a camera with Patina: the rays look on the
  screen first already, and the same reflection would be added twice.
- **Reconstruction** at full resolution from the valid rays of the nearby 2×2
  blocks, weighted by distance and taken only from the same surface (plane
  and normal of the traced pixel).
- **Temporal accumulation** with reprojection: bilinear history that skips
  texels of another surface, new frame weighted 1 / frames up to
  `r.patina.reflections_max_frames_accumulated` (32). The history is clamped
  to the spread of this frame's rays: ±4σ with a still view, so a moving light
  is followed, ±2σ while the view moves, since the surface motion vectors do
  not follow a reflection. The hit distance of the rays is averaged the same
  way.
- **Spatial filter** after the accumulation (R08-20, simplified), two passes
  (horizontal, vertical) of 9 taps. Each pixel averages its neighbours on the
  same surface (plane, normal, similar roughness) over the screen footprint of
  its specular lobe: angle roughness² (GGX alpha) divided by how much one pixel
  turns the reflected direction, twice the change of the normal (curvature)
  plus (depth + hit distance) / (hit distance × focal length). A flat surface
  blurs distant reflections and keeps contacts sharp; a convex one, which
  shrinks what it reflects, is blurred little; mirrors not at all. A short
  history widens the footprint up to twice; at most 16 px.
  `r.patina.reflections_denoise` scales it (1, 0 off).
- **Specular composite.** Reflections below the maximum roughness and the
  rough specular above, approximated with irradiance / π, are blended with
  a fade of 0.1 (R08-01). The result is multiplied by Karis's approximate
  environment BRDF, with F0 from the G-buffer's reflectance and metallic
  (R08-23).
- `patina_test` now has a glossy floor and a chrome sphere.

Verification:
- The chrome sphere reflects ground, sky and the Cornell's red/green edges.
  Without Patina, and without an environment map, it would be black outside the
  light reflections.
- `compare`: on the left the shadowed faces of the boxes are black, on the right
  they have the indirect light.

- The glossy floor reflects the red wall, the boxes and the green of the
  Cornell box, also in the Lit image.
- Flicker of the lit image with the default camera still, relative standard
  deviation of the luminance over 16 consecutive frames (mirror floor /
  chrome sphere): 0.0037 / 0.0047 with the old accumulation (weight 0.25,
  white-noise samples, unweighted reconstruction); 0.0017 / 0.0014 now. With
  32 frames and no clamp on a still view it would be 0.0014 / 0.0011, with 16
  frames 0.0021 / 0.0019. While the camera moves the reflections show no
  trails. The cost did not change measurably.
- Spatial filter, same measurement (filter off → on). Default materials
  (roughness 0.08 / 0.12, almost mirrors, so the footprint is small): still
  0.0019 / 0.0016 → 0.0016 / 0.0014, without accumulation
  (`r.patina.reflections_max_frames_accumulated=1`, what a moving camera
  shows) 0.0099 / 0.0129 → 0.0067 / 0.0111; the sphere stays sharp and the
  grain on the floor next to it goes. Both at roughness 0.3 (a temporary
  change of `patina_test`): still 0.0048 / 0.0023 → 0.0022 / 0.0014, without
  accumulation 0.0276 / 0.0181 → 0.0086 / 0.0078, and the floor loses its
  grain. The whole reflections pass takes 0.23 ms at 1600×900 with or without
  the filter (RTX 4080, `--oxide-timing`).
- Screen trace: the Showcase glossy floor reflects the sky, the red wall and
  the inside of the Cornell box, and the sphere reflects the ground under it;
  the `patina_test` mirror floor reflects the cliff, the fern and the box. The
  reflections pass takes 0.14 ms in the Showcase at 1600×900 (RTX 4080).

**Problem found and solved.** The floor at first reflected only the ground's light.
The 80 m ground has a coarse SDF mesh (0.67 m voxel) and the
rays, starting 5 cm above, "hit" it immediately with the constant bias. Now the
surface expansion grows with the distance from the origin (R05-06),
as the specification asks. This also removes self-intersections from the gather's
probes.

**The same problem, at grazing angles.** On the glossy floor of the
Showcase template (Patina level) the rays still hit the ground: the expansion
grows by half a metre per metre, faster than a ray climbs below about 27°,
up to a quarter of a voxel (16 cm). The ground is Bevy's `Plane3d`, two
triangles of 80 m: splitting by triangle gave two 80 m chunks. Now triangles
longer than 2 m are bisected before the split (`chunks::MAX_EDGE`), so the
ground has 4 m chunks with 10 cm voxels like any large mesh.

**Reflections missing from the built game (Showcase, Play detached).**
- The start level is loaded in `PostStartup`, and clearing the scene
  despawned every entity with a `Transform`, Patina's capture cameras
  included: they are marked `EditorOnly` only at the next `PreUpdate`. With no
  capture cameras the surface cache stays empty and every hit is black. In the
  editor the level is loaded later, so it did not show. The scene now leaves
  out `PatinaInternal` and `RenderInternal` entities.
- With the atmosphere's environment map the rays that reached the sky added
  `GlobalAmbientLight`, about nothing next to the real sky, and Bevy's sky
  was added on top without objects. They read the environment map now.

**Yellow, red and black reflections under an overcast sky (#138).** A ray that
hit something stored its light minus the sky behind it, read from the sharp
`environment_map`. That map was the wrong one: Bevy lights with the filtered
ones, and the clouds are laid over the sharp one (`weather/overcast.rs`) in the
main pass, after Patina's rays had read it. So a clear blue sky was taken away
from the light of a grey one, and blue, then green, then red went below zero.
Ambient occlusion was not counted either: at a contact Bevy adds less sky than
the whole. The rays then read no sky at all, and the composite took away a share
of what Bevy added; since 29 December 2026 Bevy adds none and the rays read the
filtered map, the one Bevy lights with (see "The light of the sky").

**Objects vanishing from reflections for a moment.** When the camera moved
and a card changed resolution, its old rectangle was freed at once and the
card stayed without light until the new capture (two frames of wait, the
queue, then the relight), so it disappeared from the rays and from the
reflections. Now the card keeps its old rectangle until the capture at the
new resolution is done (`CardState::pending`).

**Black spots that stayed in the reflections of a room (#237).** A beam was at
the height of the lamps, and gone from there the spots were gone too. The
shadow of a spot light divides by how far in front of the light a point is,
which is zero on a surface level with it; no light gets there, but zero times a
shadow that is not a number is not a number. Those pixels of the scene went
into the rays, and an average over the frames never gets rid of one: it spread.
The quotient has a floor now (the corrections to Bevy's shaders in `axes.rs`),
and so have the terms of the light that divide by a cosine. And whatever a
material or a game puts on the screen, nothing that is not a number, is below
zero or is more than a half float holds goes into an average over the frames:
every ray and every history passes from `storable` (`sdf_scene.wesl`), in the
surface cache, the radiance cache, the gather, the reflections and the volume
of the fog. The temporal antialiasing has its own (`temporal_upscale.wesl`). It
looks at the bits: a compiler may take `x == x` for always true.

Differences from the specification:
- the screen trace marches linearly on the full-resolution depth buffer, not
  on the HZB, and does not continue from where it left the screen;
- where screen hits and distance field hits disagree the reflection
  flickers: at the contact of the chrome sphere of `patina_test` the screen
  sees the floor in its shadow and the cache, whose shadows are coarser, sees
  it lit;
- no resolve with the neighbors' BRDF weights (R08-17);
- the spatial filter is separable and weighs only geometry and roughness:
  no BRDF weights or bilateral on the hit distance (R08-20…22); the clamp is
  on RGB, not in YCoCg;
- reflections of translucents other than water (R08-03): the water has its own
  rays, from the depth it leaves after the transparent pass (`water_reflections.wesl`,
  see [water.md](water.md), *Look*), from Medium up and in hardware where the view
  traces in hardware; other translucents still reflect the environment map;
- large primitives fill the distance field atlas (131 072 bricks): the beach
  of the showcase Ocean level, a 70 × 90 × 8 m box, takes about 109 000 bricks
  at 10 cm, the headland (40 × 24 × 14 m) 27 000, and one of them is left
  without indirect light. The density does not drop for meshes that size. The
  atlas keeps only the meshes the scene uses (a level left behind frees its
  bricks);
- no hit lighting (R08-13).

Separate problems, not Patina's:
- In some scanned models the import does not produce the `_H` (height) textures that the glTF
  references: "Path not found …_4K_H.ktx2".

## The light of the sky

Until 29 December 2026 the light of the sky did not come from Patina: Bevy lit every surface with the environment map of the atmosphere (diffuse and specular), the same amount in an open meadow, under a tree and in a room, and the composite took away an estimate of the hidden share, never more than 81% of it (nothing at Low quality). Measured against a path trace of the same scenes: 93% of the light in the shaded colonnade of Sponza was sky that the occlusion could not remove, and creases and contacts were up to 50% brighter than the path trace.

Now the sky is a light of Patina's, and what is in the way hides exactly its part of it:

- **Bevy adds no environment map on a view with Patina.** `light_without_environment` (`gather.rs`) replaces the pipeline of Bevy's deferred lighting of the view with the same one compiled without `ENVIRONMENT_MAP` (same key, same layout, so the bind groups of the view fit): direct light, shadows and fog are unchanged. Translucent materials, which Bevy draws by itself, keep the map; so do the cameras without Patina. Reflection probes light only those too.
- **A ray that leaves the scene brings back the sky.** `sky_light(dir, blur)` in `sdf_scene.wesl` reads the environment map of the view Patina lights (the filtered one, as Bevy lights with it: clouds, overcast and the ground of the planet below the horizon are in it), plus `GlobalAmbientLight` as before. `blur` reads a wider part of the sky for the rays that stand for many. The map, its sampler and its numbers are in the global bind group of the scene (group 2), so every tracing shader has them: the screen probes (`gather.wesl`), the radiance cache, the radiosity of the surface cache (`lighting.wesl`) and the reflections. Without an environment map the sky is the ambient light alone, as it always was.
- **The cache has the sky.** The radiosity of a card reads it where its rays leave the scene, so a surface lit by the sky sends that light on: a room is lit by its window, and the shade outdoors by the ground around it. What a ray hits is no longer given the environment's irradiance on top (the reflections did, for lack of it in the cache).
- **Low quality has it too**: the probes of the irradiance field see the sky where nothing is in their way. `sg.overall Low` no longer makes the picture brighter by removing the occlusion.
- **Where Patina has nothing yet** (the gather has not run on the view, a pixel has no probe and no field) the composite and the gather use the open sky, as Bevy would have added it.
- **What a surface mirrors without rays of its own** (roughness above 0.4, or Medium and Low) is the irradiance of the gather as before. The share of it that comes straight from the sky is shaped by the environment map (the sky along the reflection over the sky the surface scatters), as far as the surface is under the open sky, so a wet road still mirrors the horizon; the amount stays the gather's.
- **The crown of a tree lets part of the sky through.** The trees of the foliage are in the scene as solid shapes with the outline of their crowns (`MeshData::foliage`, bit 0 of `SdfObject.info.w`): no ray that ends in one reached the sky, and with the exact occlusion the ground of a wood would be black. A ray of diffuse light that goes up and ends in a crown brings back `PatinaSettings::crown_openness` of the sky behind it (`r.patina.crown_openness`, default 0.2, 0 = solid crowns; `light_of_hit`). It is a number for all crowns, not a measure of each.
- **The ground is under its real surface, never over it.** The stand-in of the terrain (`oxide_terrain/src/gi.rs`) has a vertex every four samples, eight metres in the Landscape template: two fifths of the real ground were under it, some places by a metre, and every ray that left that soil for the sky stopped where it started. Those hollows were black pools in the wood (0.0004, against 0.0034 now and 0.0034 with the old limit; no clouds, tone mapper off), and had been a dark stain on rocks before that. Its vertices now go down by the deepest dip of the cells around them, and by a quarter of a voxel more, which is how much thicker than it is a ray takes a distance field to be.
- **A decal has the light of its surface** (`ViewSurfaceLight` in our `bevy_pbr`, written by the composite): Bevy lights a translucent material with the whole map wherever it is, and the stains on the walls of Sponza were light patches in its porch. What does not lie on an opaque surface (a pane, smoke) still has the whole map.
- **A level can let some sky leak in** (`GlobalIlluminationSettings::sky_leaking`, 0): that share of the open sky is added where there is less light than under it. A room lit by a far window is as dark as in a photograph taken for the daylight outside; with 0.05 its walls can be read.

What hides the sky is what Patina traces: terrain, meshes and the nearest trees (`foliage_rt_distance`, `foliage_rt_max_instances`). Grass is not there: the plants carry their own occlusion per vertex (see [facet.md](facet.md)). The scene and its caches are one for all the views, so the sky is the map of one of them (`scene_sky`): two cameras with Patina and different skies share the first one's.

Checked against a path trace of Sponza (Cycles, 512 samples, same sun, a physical sky; light over that of the floor in
the sun, as a multiple of the reference, 31 December 2026):

| | Before | Now |
|---|---|---|
| Niche at the end of the porch | 25 | 0.8 to 0.95 |
| Vault | 31 | 0.94 |
| Wall of the porch | 22 | 1.14 |
| Floor in the shade | 4.0 | 1.28 |
| Facade in the shade | 7.4 | 0.82 |
| Upper gallery | 4.4 | 0.58 |

The shade is still too blue (blue over red 1.2 where the reference has 0.7). It costs nothing on the GPU: in the Landscape 6.5 and 7.4 ms a frame in two places, against 6.2 and 7.5.

Still to do: translucent materials that do not lie on a surface are lit by Bevy with the whole environment map, as before (limit 3 of [renderer-strategy.md](renderer-strategy.md)). At Low quality a probe of the irradiance field on the other side of a thin vault lights a patch of it. The water's traced reflections have their own shader (`water_reflections.wesl`) that added the environment's irradiance to what its rays hit; `patina_gather` gives that term an intensity of zero now that the cache has the sky, and the term itself can go. The fog volume (`translucency_volume.wesl`) still reads only the ambient light on a miss. The foliage subsurface pass adds the sky through a leaf from the environment map without occlusion.

## Short-range occlusion

The final gather has a probe every 16 pixels and distance fields with voxels of centimetres: it has the shade of a wall, a tree or a crate, and nothing of a pebble, the gap between two boards or the foot of a tuft. Screen-space ambient occlusion did nothing for it: Bevy's dimmed only the sky Bevy added, and the composite then counted "the darker of the two" against its own estimate (measured: every crease ratio the same to the third decimal with it on and off).

`ShortRangeOcclusion` (a component of the camera; the rendering settings put it there from `ambient_occlusion`, on by default) runs a pass of Patina's own, `short_range_occlusion.wesl`, after the gather:

- horizon-based (Jimenez et al. 2016): for 2 directions on the screen (1 at Low, 3 at Ultra), turned per pixel by a pattern that repeats every 4×4 pixels, the highest thing on each side of the pixel within the radius (4 samples a side at High, 3 below, 6 at Ultra), and the cosine-weighted arc left between the two horizons. Depth and normal come from the G-buffer; the directions are walked in view space and projected, so a mirrored view needs nothing special;
- **the radius is the spacing of the screen probes, 16 pixels**, and `radius` metres at most. Everything larger is already in the gather: with the exact occlusion of the sky the creases of the calibration scene are on the path-traced reference without any of it, and Bevy's SSAO on top (0.73 m) took them 20–40% below it, with a dark halo in every corner;
- the composite averages the 4×4 pixels around each pixel that are on its plane (the pattern of the directions comes out even), then dims what the surface scatters, with the multi-bounce fit so that a bright surface is not left grey, and what a rough surface mirrors (Lagarde's specular occlusion). Not the traced reflections, and never the direct light;
- an open surface is 1: unlike Bevy's SSAO, whose six sectors per direction take about a tenth of the ambient light off every flat surface.

Why not Bevy's SSAO for this: its radius is in metres, one for the whole view, so near the camera it repeats what the gather has and far away it sees nothing; its bias on open surfaces would dim all of Patina's light; and it costs more (measured below). A camera without Patina still gets it.

A game without rendering settings (no Sky, no `RenderSettings`) adds the component to its camera by itself. Limits: no temporal filter of its own (with TAA or TSR the pattern changes at every frame and they average it; without, the 4×4 average is all there is), no bent normal (the irradiance and the specular occlusion use the scalar), nothing on forward and translucent materials.

## Characters

Patina's scene is made of meshes that keep the shape they were modelled with. A mesh with a skin does not: until 2 January 2027 it entered the distance fields, the cards and the ray tracing copies in its pose at rest, arms wide, and where its node was, not where its joints had taken it. The rays that left its real surface could start inside that shape, and its light and its shade were those of something else in another place. A character in the shade looked glued on.

- **A mesh with a skin is not in the scene** (`KeepsItsShape` in `scene.rs`, for the list of the instances, the bakes and the ray tracing copies). If the skin is added or taken off later, the scene follows. So a character throws no colour on what is around it, and a traced reflection shows it only where it is on the screen. One with morph targets and no skin stays: it is where its node says, and its shape at rest is close to what is seen of it.
- **Its shadow comes from capsules on its bones** (`body_shadows.rs`, `core/capsules.rs`, `body_shadows.wesl`). Each joint has the capsule that fits the surface it moves, clothes included; then the neighbours that lose the least shape become one until there are 15 at most, so the fingers end up in a hand. It is done once per model, and again when its mesh or its skin changes (a new import), on a thread of its own, from the vertices, their weights and the matrices of the skin at rest. All the meshes with a skin on the same joints (body, head, clothes) are one body.
- **At every frame** the capsules follow the `GlobalTransform` of their joints, for the 64 characters nearest to the cameras within 40 m. Those at the edge have less of their shadow, so none appears all at once; the log says it once when there are more than 64. A view draws only those whose shadow can be in its picture and that are on its render layers.
- **How much light a capsule hides** has a closed form: no rays, no history, no noise when a leg moves. It is the share of the hemisphere of the surface, weighted by the cosine, within a hundredth of an integral ray by ray (test). The shadow falls away from where the light mostly comes from: the screen probes of the gather know it (their SH), averaged over some frames, and the share is scaled by the light that comes from the side of the capsule. At Low quality there are no screen probes and the light counts as even.
- **The composite** multiplies what a surface scatters, and what a rough one mirrors, by what gets past the bodies. All of it, on a pale floor as on a dark one: the multi-bounce fit of the short-range occlusion is for a crease whose sides have one colour and light each other, and under a body it would take most of the shadow off a pale floor. It is on top of the occlusion of the material. With the short-range occlusion the darker of the two counts: where a foot stands both have found the same contact. Not on traced reflections, and never on the direct light.
- **On itself a body keeps half of its shadow**: a capsule around loose clothes reaches past the limb, and in full an arm would leave a black stain on its own coat.
- **From afar one capsule stands for all of them**, with the radius that hides as much. The shadow ends at four times the radius of the body, about four metres for a person, where a hundredth of the light is hidden.
- **Cost**: nothing without characters near the camera. With them, a tile of 8×8 pixels reads its depths and looks at the bodies once; only the pixels that a shadow can reach work out the capsules. Not measured yet.

`r.patina.character_shadows` is the strength (1, 0 off; off at `sg.gi` Low). A mesh with `NotShadowCaster` has no shadow here either (the arms of a first-person view, a ghost), nor has one with a translucent material.

Limits: a mesh whose vertices are only on the GPU cannot be fitted; a big hollow thing with a skin (a house with skinned doors) is filled by its capsules; fingers and swords leave no outline; the light of lamps without shadow maps is not touched; the fog and the translucent materials do not see these shadows.

The fit and the closed form are adapted from code under the MIT license: see `crates/oxide_render/NOTICE.md`, which the manifest of the crate names and `oxide-package` puts among the licenses of a game.

## Facet models and foliage (issue #25)

Facet replaces `Mesh3d` with `FacetMesh3d` for virtualized models and packs terrain foliage into `FacetInstances`. Patina now feeds those geometries into its distance fields, surface cache and hardware ray tracing using the coarse fallback mesh that Facet already builds (`FacetAsset::fallback_mesh`, Phase 0 of [mega-geometry.md](mega-geometry.md)):

- **Fallback cache (`patina/facet_fallback.rs`)**: `FacetFallbackMeshes` builds and caches one shared Bevy `Mesh` per `(AssetId<FacetAsset>, mesh_index)` and evicts entries when the `FacetAsset` is modified or removed.
- **Transient source skip (`facet/asset.rs`)**: `FacetSources::will_replace` lets Patina's SDF baker and hardware RT sync skip the transient full-resolution glTF `Mesh3d` during the frames before `replace_gltf_meshes` swaps in `FacetMesh3d`, avoiding a temporary full-mesh SDF bake and BLAS allocation.
- **Surface cache without Facet view buffers (`patina/surface_cache.rs`)**: for `FacetMesh3d` entities, `apply_capture_layers` spawns a temporary `PatinaCardProxy` child (`RenderInternal`, `NotShadowCaster`) carrying the fallback `Mesh3d` and the entity's material (`StandardMaterial`, `GraphMaterialAsset` or `CustomMaterial`) on the capture camera's layers only, instead of drawing Facet on all 16 capture cameras (saving ~96 MiB of Facet view buffers per capture camera). Switching a model between `Mesh3d` and `FacetMesh3d` while a level is open frees and re-allocates its cards and updates `HasRtProxy` automatically.
- **Hardware ray tracing (`patina/hardware_rt.rs`)**: accepts `FacetMesh3d` and Opaque/Masked `GraphMaterialAsset` (translucent materials remain excluded via `SceneMaterials::is_translucent`), drops the `pending == 0` blocker so one streaming mesh no longer kicks the entire view back to SDF, guards `raytracing_copy` and `mesh_triangles` against `RENDER_WORLD`-only meshes, and logs unique RT copy VRAM.
- **Foliage proxies (`patina/facet_fallback.rs`)**: nearby `FacetInstances` batches spawn hidden `PatinaFoliageProxy` entities (`RenderLayers::none()`, `NotShadowCaster`) capped by `PatinaSettings::foliage_rt_distance` (default 70 m) and `PatinaSettings::foliage_rt_max_instances` (default 96; they were 120 m and 256 until the woods of the Landscape template, where that many trees, each an entity with tens of cards, cost up to 10 ms of CPU a frame). Small unshadowed ground cover (`cast_shadows = false`, radius < 1.5 m) is skipped; shadow-casting trees win priority by solid angle. Each batch caches a `BatchSummary` (world AABB + eligibility) keyed on the `Arc` pointer so unshadowed grass cells and out-of-range tree cells are skipped in O(1) on resync instead of scanning every instance. Camera movement uses 20 m hysteresis, 1.0 s cooldown, 1.2× keep margin, and incremental spawning (at most 8 proxies per move) so camera motion does not flood the surface-cache capture queue. Supports both `StandardMaterial` and `GraphMaterialAsset`.
- **Distance fields of foliage** (`FOLIAGE_SDF`, `patina/sdf.rs`): a proxy is one whole volume of 4 voxels per metre (at most 72 per axis), not the 4 m pieces of a building at full resolution. A crown is a cloud: finer voxels find the gaps between the leaves and fill the atlas (28 meshes of a wood were left without indirect light).
- **Probes on leaves** (`gather.wesl`): a screen probe that lands on a leaf (the subsurface strength in the G-buffer says so) has no normal and gathers over the whole sphere; every leaf pixel then takes the light of its own side plus what comes through from the other one. With hemispheres a crown was full of black specks: neighbouring leaves look opposite ways, and the probe of one had nothing to give to the next. Sphere and hemisphere probes are never mixed, and the denoiser is looser between leaves, whose normals are noise anyway.
- **The terrain has stand-ins only near the camera** (`oxide_terrain/src/gi.rs`, 400 m): the rays go 200 m, and the 64 blocks of a valley of four kilometres took the whole atlas.
- **Whose distance counts**: the resolution of the cards and the choice of the foliage follow the active camera with the highest order (`surface_cache::viewer_position`). In the editor the level's camera has Patina too but is off: while it was the one that counted, small objects near the viewport's camera had no cards at all and were black in reflections.
- **New materials**: Bevy leaves out of a view what it cannot draw yet: an object whose textures still load, or whose shader still compiles. Such a capture was empty, it went into the atlas all the same, and all the cards were captured a second time, and those of new objects a third, hoping that by then the shader was there. When it was not, the ground of a valley gave no light back for minutes. Now the render world looks at what the view had to draw (`Drawn::whole` in `surface_cache_gpu.rs`): if anything is missing the atlas keeps what it has, and the answer goes back to the main world (`CaptureReports`), which tries the material again after 0.1 seconds, then 0.2, up to 1. A capture that is in the atlas is good, and it is taken once. An edited material is captured again after 1.5 and 6 seconds too (`RECAPTURE_AFTER`): it is drawn as it was while its new textures load.
- **Objects with another scale on each axis** (a cube made into a wall, a floor or a roof): the distances of the field are in the space of the mesh, and only the smallest scale is safe for them. Outside the box of the mesh `object_distance` measures the box itself, along the axes of the world. With the smallest scale alone a roof of 14 × 14 × 0.3 m was half a metre from everything in the level: no ray reached the sun, and the shade under it was black (#245).
- **Giant primitives (`patina/core/chunks.rs`)**: primitives wider than 96 m (such as Showcase `facet`'s 400 × 400 m ground plane) scale their chunk size to stay at ≤ 64 chunks instead of generating 10,000 chunks and overflowing the 131,072-brick SDF atlas. Regular 64 m terrain blocks and 80 m ground planes keep 4 m chunks.
- **Per-model fallback triangle budget**: `GltfSettings::facet_fallback_triangles` (Import Settings -> Virtual Geometry -> "RT fallback", or `content.settings facet_fallback_triangles=<n>`, `128..=500000`, `0`/unset = auto).

Verification (20 December 2026, RTX 4080, 1600×900, `dev` profile with `oxide_render` and `oxide_terrain` at `opt-level = 3`):

| Showcase `facet` (83 × 330k-tri Facet rocks + 400 m ground) | Result |
|---|---|
| Unique RT copies VRAM (`--oxide-patina-hardware-rt`) | 0.70 MiB (2 copies, 84 active instances, 0 pending; down from 11.25 MiB if full mesh were copied) |
| Rock fallback SDF bake (`20,316` tris) | 1 chunk, 62 bricks, 6 cards (45 ms cold, 1 ms cached) |
| 400 m ground SDF bake | 64 chunks, 46,144 bricks, 64 cards (0 `"distance field atlas full"` warnings; previously 10,000 chunks / 1,167,392 bricks overflow) |
| Surface cache total cards | 562 (previously 10,498) |
| Patina GPU passes (HW RT) | `final_gather` 1.55–1.86 ms, `radiance_cache` 0.70–1.05 ms, `surface_cache_lighting` 0.58–0.91 ms, `reflections` 0.17–0.23 ms, `composite` 0.06 ms, `tlas_build` 0.19 ms |
| Patina GPU passes (SDF) | `final_gather` 1.38 ms, `radiance_cache` 0.72 ms, `surface_cache_lighting` 0.68 ms, `reflections` 0.18 ms, `composite` 0.06 ms |

Landscape template (`terrain_demo --bench`, pine + grass converted to Facet, 1600×900, `development` profile, 144 Hz display floor ≈ 6.94 ms):
- Pine trees enter Patina SDF, surface cache and hardware RT (0.01 MiB for 2 unique pine RT copies; grass skipped in O(1) via cached batch summaries).
- Baseline Landscape (`valley.oxterrain`): `--no-patina` 6.94 ms (p99 7.51 ms), Patina SDF 8.11 ms (p99 16.83 ms; GPU `final_gather` 0.49 ms, `facet` 0.46 ms, `facet_shadows` 0.30 ms), Patina HW RT 8.31 ms (p99 17.04 ms; `tlas_build` 0.06 ms).
- Dense ~200k-plant stress scene (Grass density 950 @ 180 m, Pine density 4.5, 4 shadow cascades): `--no-patina` 6.94 ms (p99 7.71 ms), Patina SDF 8.71 ms (p99 18.28 ms; GPU `facet` 0.58 ms, `facet_shadows` 0.36 ms across all 4 cascades).
