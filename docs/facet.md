# Facet: virtualized geometry

Facet draws meshes of any density at a cost tied to the pixels on screen, not to the triangles. Each mesh is split into clusters of at most 128 triangles, organized in a DAG of levels of detail. For each view the GPU picks the cut of the DAG that projects about one pixel of error, discards what is out of view or hidden, rasterizes into a 64-bit visibility buffer and writes Bevy's deferred G-buffer.

Code in `crates/oxide_render/src/facet`:

| Part | Where | Bevy |
|---|---|---|
| DAG builder, hierarchy, paged format, reference selection and residency, conformance checks | `core/` | no |
| `.facet` asset, replacement of glTF primitives | `asset.rs` | yes |
| Render world: buffers, culling, raster, occlusion, materials, shadows | `render.rs`, `material.rs` | yes |
| WESL module of the materials pass and of the raster for a graph material | `graph.rs` | no |
| Raster groups of the Masked graph materials | `shaders/bins.wesl` | yes |
| Page streaming (I/O threads, prefetch) | `streaming.rs`, `readback.rs` | yes |
| Shaders | `shaders/{cull,facet,hzb}.wesl` | |

`facet::core` does not depend on Bevy: the import (`oxide_import`), the CLI and the editor use it. The plugin (`FacetPlugin`) sits behind the `bevy` feature of `oxide_render` and `OxidePlugins` adds it with the `render` feature of the runtime.

## Usage

1. **Virtual Geometry (Facet)** in Import Settings, in the Import dialog
   (or its Advanced table), or `content.settings virtual_geometry=true`: all
   write `virtual_geometry` in the glTF's line of the asset registry
   (`Content/.oxassets`). The switch shows the Facet mark, ice blue when on
   (`ui::facet_switch`). Only for foliage exported from Fab (marked
   BLEND but cut out, with `COLOR_0` holding another engine shader data rather than a
   tint) also `alpha_blend_as_mask` and `ignore_vertex_colors`:

   ```text
   {"path":"foliage/fern.gltf","guid":"…","gltf":{"virtual_geometry":true,"alpha_blend_as_mask":true,"ignore_vertex_colors":true}}
   ```

2. `oxide import` writes next to the glTF `<glTF>.facet` (hierarchy, tables, root pages) and `<glTF>.facet_pages` (streaming pages). The position grid is set per project with `[import] facet_position_precision` (step `2^-n` m, default 14).
3. `oxide facet <glTF>` prints the numbers of each primitive and checks all the pages.
4. The game does not change: the glTF primitives that have Facet are drawn by Facet in place of the normal mesh, with their `StandardMaterial` or with the graph material they have in the scene.

**Showcase**: the Showcase template (`oxide new --template showcase`) has `levels/facet.scn.ron`, 83 copies of a generated 330,000-triangle rock (more than 20 million triangles) with Virtual Geometry on in `Content/.oxassets`; anyone can open it, unlike the test scene below.

**Test scene**: the project `C:\OxideProjects\FacetTest` has `[game] dir` pointing to `games/facet_test`, so it opens from the editor (`oxide editor launch --project C:\OxideProjects\FacetTest`) with the Megascans in six files of six copies each. The same content without the editor: `cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project C:/OxideProjects/FacetTest`.

![FacetTest in the editor](rendering/facet-test-editor.png)

Materials:
- opaque and `MASK` (alpha mask, also in shadows) are Facet's;
- `BLEND` stays a normal mesh, and the import reports it, unless `alpha_blend_as_mask = true`: then the primitive enters Facet and is drawn as an alpha mask at 0.5. Facet does not draw transparency (why: "Transparency" below);
- per-vertex colors (`COLOR_0`) multiply the base color, as in Bevy; if they are all white they are not saved; `ignore_vertex_colors = true` discards them (it applies to Facet primitives, not to normal meshes with `--facet-off`);
- opaque and Masked graph materials, also with World Position Offset or Displacement, are Facet's; transparent ones stay normal meshes (details in `docs/material-graph.md`, "Facet");
- **Tessellation** (Import Settings, with Virtual Geometry on; `facet_tessellation` in the asset registry, `content.settings facet_tessellation=0.02`): the primitives are subdivided before the clusters are built, until no edge is longer than that many metres (at most 8 million triangles per primitive, `core::tessellate`: long edges cut in half, the mesh stays closed). It is for the Displacement of graph materials, which moves the vertices Facet has: a plane exported with two triangles would not move. The LOD then simplifies the subdivided mesh, so far away the displacement is read at fewer vertices; since a flat subdivided surface has no geometric error, each simplified level of a tessellated mesh counts as off by at least half its mean edge (`SourceMesh::detail_floor`), or its coarsest level would be drawn up close (`docs/material-graph.md`, "Displacement");
- **RT fallback budget** (Import Settings, with Virtual Geometry on -> "RT fallback"; `facet_fallback_triangles` in the asset registry, `content.settings facet_fallback_triangles=8000`, range `128..=500000`, `0`/unset = auto ~1/16 of source triangles capped at 64,000): overrides the target triangle budget of the coarse fallback mesh stored inside the `.facet` file for Patina's SDF, surface cache and hardware ray tracing;
- without `NORMAL` the import computes smooth area-weighted normals. Bevy would make them flat by duplicating vertices, but for Facet every edge would become a seam and simplification would stall.

## How it works

**Build** (`core::dag`, `core::hierarchy`)
- Leaf clusters from meshoptimizer: at most 128 triangles and 255 vertices.
- At each level the clusters are grouped (about 16 per group). Each group is merged and simplified to half, with the vertices shared with other groups locked; positions and seams are compared by position. Then it is split again into parent clusters.
- Parents have error = max(simplification error, errors of the children) and a sphere that contains those of the children: errors are monotonic going up.
- Groups that do not shrink go through a vertex-clustering simplification; if that is not enough either, they stay roots.
- The culling hierarchy is a tree with 4 children per DAG level.

**Format** (`core::format`, `core::encode`)
- 128 KiB pages, the same on disk and on the GPU.
- 128-byte cluster headers.
- Bit-packed positions on a single grid per mesh, so locked vertices decode to the same floats.
- Octahedral normals, UVs quantized per cluster, 8-bit indices.
- Optional per-vertex colors, linear RGBA8 (`color_offset` in the header, 0 if absent).
- Root pages (with the root clusters) are always resident.

**Selection** (`core::cut`, `core::residency`, `cull.wesl`)
- A cluster is drawn if its projected error is at most one pixel at Ultra quality, 1.5 at High (`r.facet.pixel_error`: more is faster, less is finer) and its parent's exceeds it.
- With partial pages, a cluster whose children are not available acts as a streaming leaf.
- A group is available if the pages of its children are resident and so are the groups of the parents: this keeps the cut single.

**Frame** (`render.rs`)
1. Culling, pass 1: instances, hierarchy level by level, clusters. Frustum, LOD and occlusion are tested against the previous frame's depth pyramid; hidden ones go into lists to retest.
2. Raster: software (compute, fixed point, top-left rule) for small clusters, hardware for the others, into an `R64Uint` visibility buffer with `atomicMax`. With the alpha mask the raster discards pixels below the threshold: it reads threshold, alpha and UV transform per material slot, and the color texture from a binding array of 256 textures (raster group 1: group 0 holds the view uniform with a dynamic offset, which cannot live in a binding array). It skips the clusters of Masked graph materials: after culling, `bins.wesl` groups them by material and each group goes through the hardware raster with the pipeline of its graph, which evaluates the mask (`docs/material-graph.md`, "Facet").
   Deferred views do these two steps **before Bevy's prepass** (`early_pass`, `facet_early` in the profiler) and write their depth at once: the terrain and the other meshes behind a plant fail the depth test and are never shaded, which in a wood is most of the ground.
3. Pyramid from the current depth (Bevy + pass 1), then pass 2 on the deferred ones.
4. Deferred views:
   - depth and material index per pixel;
   - one pass per material rebuilds the attributes and writes Bevy's G-buffer; a graph material has its own pipeline, and every 2×2 quad evaluates the graph once per triangle so that screen derivatives stay correct;
   - if the view has `NormalPrepass` and `MotionVectorPrepass`, the same pass writes normal and motion vector (Bevy conventions: clip without jitter, view and transforms of the previous frame), for TAA, SSAO and the other effects that read them;
   - lights and shadows are done by Bevy.

   Forward views: provisional shading.
5. Pyramid for the next frame. Readback of the counters and of the streaming requests, without blocking.

Shadows: each light view (directional cascade, cube face of a point light, spot) picks its own cut. The error is projected twice: with the light view's projection, in texels of its shadow map (for an orthographic cascade the scale is `0.5 · P[1][1] · side`, texels per meter, the same across the whole cascade; for perspective lights, that of a camera with their aperture), and with the main camera, in pixels; the smaller of the two applies. So a far cascade, with large texels, takes coarse clusters even for objects close to the camera, and no light view goes finer than the camera needs (near cascades have more texels per meter than screen pixels: with the texel error alone, shadows cost 15 times the triangles of before). The minimum of two monotonic errors is monotonic: the cut stays single. The texel threshold is 2.5 texels at Ultra quality and 4 at the others (`r.facet.shadow_error`). It was half a texel while the levels of foliage lost their area: a coarser one made its shadows thinner. Now they keep it. Error under the normal bias of Bevy's shadows (1.8 texels by default): no extra acne. Culling with the sides of the light's frustum (without the near plane: what lies behind casts anyway), no occlusion. Depth-only hardware raster into the shadow map, with the alpha mask test and the groups of the Masked graph materials. With `--facet-shadow-raster auto`, small clusters (radius under 32 texels, all in front of the near plane) go instead to the software raster, which writes depth with `atomicMax` into an R32 texture as large as the largest shadow map; a full-screen pass copies it into the shadow map (GreaterEqual test, depth clamped to [0, 1] like the unclipped depth of the cascades) and clears the texture for the next light view. Measured, it is slower than hardware alone (Sponza 2.28 against 2.15 ms, Megascans from afar 1.30 against 1.18 ms: the full-screen copy costs more than it saves), so it is the default only with many instances; same image (0.008% of the pixels beyond 8). Cascades are camera views (`ViewLightEntities`); the faces of point lights and the spots are root views shared by the cameras, and Facet draws in them the instances of the first camera with its LOD (`shared_shadow_pass`). Light views ask for the streaming pages their cut needs (no prefetch); the vanishing distance of bulk instances stays the one from the camera.

Streaming:
- Pool of 128 KiB slots.
- The traversal asks for the missing pages and stamps the used ones.
- The CPU picks the most urgent ones with their dependencies, reserves the slots (frees with LRU) and reads them from the `.facet_pages` by ranges on two I/O threads: the render does not wait for the disk. At most 512 pages being read and 128 installs per frame.
- A page that was read is installed only when its parents are resident, even if the reads finish out of order.
- Prefetch: slots with projected error between 0.5 and 1 pixel (they would be needed with the camera up to twice as close) are traversed only to ask for their pages, with negative priority. The CPU serves them after all the others, only with free slots, and never frees pages for them; prefetch does not stamp use, so its pages are the first to give up their place.
- Page table and group availability are recomputed at every change.
- When a model is added or goes away the pool is made again, and the pages of the others are copied from the old one: they do not go back to their root pages, nor to the disk.

## Command-line options

| Option | Effect |
|---|---|
| `--facet-view <name>` | debug view: `triangles`, `clusters`, `instances`, `vis_buffer`, `groups`, `lod_level`, `raster_mode`, `overdraw`, `occlusion_pass`, `pages` (also the reflected resource `FacetDebugView`, via BRP) |
| `--facet-stats` | GPU and streaming counters in the log every 2 s: pool, requests, reads in progress, prefetch, worst streaming frame, total missed pages |
| `--facet-pool-mib <n>` | the most the streaming page pool may take (default 768). The pool is as large as the pages of the models in the scene, up to this |
| `--facet-deferred` | makes the 3D cameras deferred (Bevy's G-buffer and lighting) |
| `--facet-off` | normal meshes even where Facet is present, for comparison |
| `OXIDE_DISABLE_FACET_FEATURES=1` | an environment variable: the device is made without the features Facet needs, to see what an older graphics card shows |
| `--facet-fallback` | fallback meshes in place of the originals ("Evaluate" view) |
| `--facet-cpu-cut` | cut chosen by the CPU instead of the GPU |
| `--facet-raster sw\|hw` | software raster only or hardware only |
| `--facet-no-occlusion` | occlusion off |
| `--facet-shadow-camera-lod` | shadows with the main camera's LOD instead of the light view's (as it was before), for comparison |
| `--facet-shadow-raster auto\|sw\|hw` | shadows: software raster for small clusters, software only (where possible), hardware only. By default `auto` for the light views with more than 20,000 instances, `hw` for the others |
| `--facet-shadow-every-frame` | far cascades drawn at every frame, as the near ones (see "Far shadows") |
| `--facet-no-prefetch` | page prefetch off |
| `--facet-sync-streaming` | page reads on the render thread (comparison) |
| `--facet-screenshot <png>` | saves the window after `--facet-screenshot-delay` s (default 10) and exits |

## Checks

**Tests without a GPU** (`cargo test -p oxide_render --no-default-features`), those of the spec:
- monotonicity invariants;
- single cut on different views;
- no cracks on a closed sphere with seams, at uniform and variable threshold;
- hierarchy equal to brute force;
- separate islands;
- determinism;
- format round trip;
- random partial residency without cracks or overlaps;
- streaming convergence, also with reads on threads (and parents always resident before children);
- minimum pool;
- prefetch does not free pages;
- per-vertex colors round trip; smooth normals.

**Check examples** (`crates/oxide_render/examples`):
- `facet_motion`: reads back the prepass textures and compares a Facet sphere with a Bevy mesh moving the same way;
- `facet_alpha [--bevy] [--opaque]`: panels with a holed texture, per-vertex colors and shadows, as Facet or as Bevy meshes;
- `facet_demo --facet-deferred --taa`: Bevy's TAA on top of Facet.

**On screen** (screenshots in `docs/facet/`):

| Test | Result |
|---|---|
| GPU cut against CPU cut (`facet_demo`) | identical images |
| Software-only raster against hardware-only | 11 pixels different out of 1.44 M, all under the threshold |
| Occlusion on against off | 0 pixels different; 9 instances behind a wall discarded |
| Streaming from the roots only | converges to the fully resident image |
| 1 MiB pool | coarser but complete |
| Sponza, 10k candles (19.5 M triangles) | 186 FPS against 80 for the normal meshes, same deferred camera; 0.61% of the pixels with a difference beyond 90 |
| Sponza, residency | 405 pages resident out of 4392 (50 MiB out of 502) |
| 6 Megascans (2.5 M triangles, project `C:/OxideProjects/FacetTest`) | import in 1.6 s; 3.6% of the pixels with a difference beyond 60 from the normal meshes |
| Motion vector (`facet_motion`) | same motion vector as the Bevy mesh within 0.04%; still sphere 6·10⁻⁸; mean normals specular |
| TAA on top of Facet (`facet_demo --facet-deferred --taa`) | no errors, antialiased edges |
| Alpha mask and per-vertex colors (`facet_alpha`, Facet against Bevy) | 0.007% of pixels different (dots on the edges of the holes); far panels go through the software raster |
| Megascans foliage (5 `BLEND` plants with `alpha_blend_as_mask` and `ignore_vertex_colors`) | 6 glTF out of 6 in Facet, cutout and shadows, texture colors (`docs/facet/megascans-vegetazione.png`) |
| Asynchronous streaming, Sponza candles | worst streaming frame during loading: 124 ms synchronous, 3 ms with the I/O threads; same final image (0.03% of pixels) |
| Prefetch, Sponza candles | 603 pages resident against 476 without; same image |
| Prefetch, Megascans with the camera approaching (`facet_megascans --dolly`) | missed pages 181 against 498 without (−64%); identical final image |
| Shadows with the light view's LOD, Megascans close (`facet_megascans --facet-deferred`, against `--facet-shadow-camera-lod`) | 4 cascades: 3.49 M triangles against 4.12 M (−15%; the third and fourth 1.02 and 0.73 M against 1.17 and 1.17 M); 0.056% of the pixels with a difference beyond 8 (between two identical runs 0.011%); GPU shadow time 1.94 against 2.09 ms in one run, within the noise of the loaded machine (in other runs 1.4–2.0 against 1.3–2.2 ms) |
| Same comparison, Megascans from afar (`--far`) | 2.54 M triangles against 2.71 M; 0.008% of the pixels beyond 8; with the software raster for small clusters 1.28 and 1.33 ms, hardware only 1.18 and 1.19 ms, before 1.18 and 1.23 ms |
| Same comparison, Sponza candles (`sponza --variant 3 --no-patina`, two alternating runs) | 4 cascades: 1.92 M triangles against 4.26 M (−55%); 2.14 and 2.17 ms against 2.80 and 2.81 ms of GPU for Facet's shadows (−23%; with the software raster 2.31 and 2.28 ms); 0.019% of the pixels beyond 8, between two identical runs 0.015% |
| Shadow threshold at one texel instead of half | 2.87 M triangles, but the palm shadows in the second cascade get thinner (0.56% of the pixels beyond 8): default at half a texel |
| Point light (`facet_megascans --point-light`) | before, Facet did not draw into the shadow maps of point lights and spots (no shadow from the rocks); now 6 faces, 1.18 M triangles in total, rock shadow as with `--facet-off` (also in forward); the `render/facet_shadows_shared` diagnostic records one face per frame, 0.16–0.48 ms |
| Bulk foliage core (`terrain_demo`, `development` profile, 1600×900, issue #36) | ~200k+ plants (2.68 M visible triangles at eye level, 4 shadow cascades): `facet` GPU 0.58 ms, `facet_shadows` GPU 0.36 ms (non-shadow grass batches skipped on CPU before compute dispatch; shadow-casting pine cells frustum-culled per cascade); `--no-patina` 6.94 ms (p99 7.71 ms), Patina SDF 8.71 ms (p99 18.28 ms). Opaque and Masked + Simple Wind graph materials (`FoliageType::material`) run through `FacetInstances` with shadows, weather-driven wind (`ViewWeather`), Bayer distance fade and per-instance `color_variation` |
| Two-sided foliage subsurface (`terrain_demo` & Landscape `Sky`, `development` profile, 1600×900, issue #36) | `render/foliage_subsurface` GPU 0.016–0.025 ms (CPU 0.002 ms) when enabled, 0.000 ms (skipped on CPU) when off; `terrain_demo --bench` 8.16 ms on vs 8.25 ms off (Patina SDF), 6.94 ms `--no-patina`; verified sunset backlit vs sun-behind, noon, Patina on/off, shadow-cascade occlusion, Masked + Simple Wind graph material with/without `Subsurface`, and `--oxide-forward` |

## Bulk foliage (`FacetInstances`, issue #36)

Terrain vegetation packs each 32 m cell and mesh primitive into a `FacetInstances` batch (`bulk.rs`), keeping tens or hundreds of thousands of plants in a single persistent GPU instance buffer:

- **Spatial cell & shadow cascade culling**: each batch stores a world AABB (expanded by WPO + wind sway margins) and its `max_draw_distance`. Before dispatching `cull_instances`, `BulkInstances::visible_ranges` skips `!cast_shadows` batches on the CPU for shadow views (zero GPU threads dispatched for grass in shadow cascades), frustum-culls batch bounds against the view (5 planes for cameras, 4 planes for shadow views), distance-culls against the camera, and coalesces adjacent visible buffer ranges into a single compute pass.
- **Graph materials on foliage**: `FacetInstances::graph_material` carries Opaque and Masked `GraphMaterialAsset` handles (including materials with `Simple Wind` / WPO or Displacement), exposed in `FoliageType::material` (Landscape panel -> Material picker and `terrain.foliage.set`). Only translucent graph materials fall back to plain meshes.
- **Weather-driven wind & motion vectors**: `extract_wind` reads `ViewWeather` (`wind_now`, `gust`, `active`; see [weather.md](weather.md)) into Instance 0 alongside the previous frame's time and wind state. Built-in Facet wind (`facet.wesl`) uses travelling gusts aligned with `wind_now` (calm breeze to 22 m/s storm, clamped to `±0.6 × height`, still at 0 m/s), and both built-in wind and graph WPO evaluate previous-frame positions for exact TAA motion vectors. The pace of the swaying follows the wind, so its phase is summed frame by frame on the CPU (`bulk::advance_phase`) and never computed as `time × pace`: with gusts that shakes the plants, the faster the longer the game has run.
- **Copies that are moved** (an orchard dragged in the editor) are written again with how far each has come (`BulkInstance::shift`). It counts for one frame, in the motion vectors only: without it the temporal filter took them for still, and they left a trail.
- **How a plant bends** (`bend` in `facet.wesl`), in three levels. The whole plant is a pole held at the foot: along a trunk everything moves together, with the square of the height, and what is over 3 m tall takes longer to come back. The limbs swing on it, more the farther they reach from the trunk, each side of the plant in its own time. Every leaf trembles by itself, by less than a centimetre. A plant is often several bulk instances (wood, leaves, needles), and each has to bend by the height of the whole: `Foot::tall`, which the terrain takes from the highest of its pieces. No wave may depend on the height alone: until December 2026 one made for grass did, and a tree 20 m high moved in pieces 5 m long, each on its own. Every pace is a multiple of 0.1, because the phase starts again at 20π (a test reads them in the shader).
- **Pop-free distance fade & color variation**: instances with a `draw_distance` fade smoothly over the last 15% of their range (clamped to 2–20 m, measured from the main camera in Instance 0 so shadow cascades match) using a 4×4 Bayer screen-door dither in hardware, software, shadow and graph rasters. `FoliageType::color_variation` (`0.0..=0.5`, default `0.15`) applies a deterministic spatial-hash brightness and subtle warm/cool hue shift per plant on both standard and graph materials.
- **Two-sided light transmission (`foliage_sss.rs`)**: `FoliageType::subsurface` (`0.0..=1.0`, default `0.0`, Landscape panel and `foliage.set`) and the Material Output `Subsurface` pin pack a 4-bit subsurface strength into bits 4..7 of the deferred G-buffer flags (`g.a`, preserved through the weather surface pass and ignored by Bevy's deferred lighting). When any active foliage batch or graph material enables subsurface transmission, an additive post-deferred pass (`foliage_subsurface_pass`) renders backlit + wrapped directional sunlight (respecting directional shadow cascades) and back-hemisphere sky irradiance (environment map or fallback ambient, matching Patina on and off); when nothing in the scene uses it, the pass is skipped on the CPU at zero GPU cost. Forward graph materials evaluate the same transmission directly. `foliage_light.wesl` holds the light itself, shared with `cloud_shadows.wesl`, which takes it away under the clouds: the pass goes after Patina's light and before the cloud shadows (`CloudShadowSystems`), because both swap the textures of the picture. The sun has the colour the atmosphere gives it, and past the last shadow cascade the light fades out.

- **Leaves keep their own normal**: until December 2026 every instance with wind had the normal of its leaves turned up (`n.z = abs(n.z)`), so that a blade of grass seen from below was not black. With the light through the leaves that is not needed, and it flattened every crown: the sun lit the underside of a tree like its top. The normal now only turns towards who looks, and never past the edge of what can be seen (`LEAST_FACING`): a normal map on a leaf seen edge on would turn it away from the eye, and such a pixel mirrors the sky as a pale dot.
- **Vertex paint**: an instance can have its own vertex colors, painted in the editor ([vertex-paint.md](vertex-paint.md)). The clusters stay shared: the shader finds the color by the position of the vertex on the grid, so one table serves every level of detail.
- **Occlusion per vertex**: on an opaque material the alpha of the vertex colors (`COLOR_0`) is ambient occlusion, how much of the sky the vertex sees: it goes to the occlusion of the G-buffer and dims only the ambient light (Bevy's environment map and Patina's indirect light), never the sun. The plants of the Landscape template carry it, computed per plant when they are converted (`tools/forest_pack`): the inside of a crown and the foot of a tuft are darker than their tips. The red, green and blue stay a tint, as before.

## Loose pieces: coarse levels keep the area (issue #38)

A tree, a tuft of grass or a twig of needles is thousands of pieces that share no vertex. Collapsing edges cannot simplify them: past a point every collapse deletes a whole piece (the cheapest edge around), and pruning deletes the small ones on purpose. From ten metres a meadow fell apart into dark specks and a young tree was bare.

`dag::build` now tells such groups apart (`loose_width`: at least 8 free pieces, at most 48 triangles each on average, and most of their area in leaves: a branch has a surface that closes on itself, a leaf an open edge for every triangle) and treats them in two steps:

1. edges collapse only while a piece keeps its shape: the error allowed is a quarter of the typical width of the pieces, and nothing is pruned. When normals and seams stop this, the shape alone decides, with an error of up to 0.4 of the width: a leaf of a maple goes on from a dozen triangles to a few (the tree from 412,000 to 50,000 at 100 m);
2. when that stalls, `thin_islands` makes the pieces fewer and larger, so that the area they cover stays the same (what another engine calls Preserve Area). The thinnest pieces go first: as many of them as it takes to lose about 45% of the triangles, one in two along a space-filling order (whatever its size, so what stays is spread like what was there: keeping the larger one of each pair left a pine its wood and took its needles, and from a hundred metres it was brown). Those that stay grow in **width** alone until they are a third as wide as they are long, then in both directions: a blade of grass becomes a wider blade, never a taller one.

The enlarged pieces are new vertices, added to the `SourceMesh` (which is why `build` takes it mutable). The error of the level is that of the **typical** piece that grew (half of the enlarged area is below it): its mean width, or how far its ends moved. It is never less than half of the error of the worst piece. So a level comes in while its needles and blades are about one pixel wide and its leaves two (`loose_pixels`): a leaf two pixels wide is a leaf, but a needle two pixels wide is one too, and a pine at forty metres was a maple. With three the trees of a far slope were made of shards. It was half the width of the widest piece until 22 December 2026, and one twig among the needles was enough to make every level of a pine wait until it was four times farther than it had to be. Pieces already wider than the ones being thinned stay as they are until the others catch up. (Until December 2026 every piece grew at every level, in length too, and the error was the width that three quarters of them did not reach: at twenty metres a meadow had blades like maize leaves and a pine looked like a palm.) A piece that crosses the border of a group stays as it is. Tests: `loose_pieces_keep_their_area`, `loose_pieces_are_never_larger_than_their_error`.

## Objects that stand still

An ordinary object with virtual geometry is an entity, and until December 2026 every frame wrote all of them again for the GPU: with the hundred thousand placed objects of a [large world](large-worlds.md) that alone was several milliseconds. Now an instance that has not moved for a few frames gets a place of its own in the buffer that the plants use (`facet/settled.rs`), and is not looked at again until something happens to it: it moves, its material or its mesh changes, somebody paints it, it is removed. A frame writes only what came, went or moved, so what a still city costs the processor does not depend on how large it is.

Which materials are drawn is known from the same places, and the bind group of a material is made again only when something in it changed.

What only some views see, what is painted and what moves stays in the list that is written each frame. Selection outlines, the shadows and the ray tracing fallback of Patina find the entity of an instance in both places.

`FacetAsset::from_mesh` makes virtual geometry of a mesh that has none, in the background: the far away copies of a large world use it for the models imported without.

## Thousands of cells, one dispatch

The plants of every cell and kind of a landscape are a range of their own in the buffer of the instances. Until 22 December 2026 the culling had a dispatch for each range (neighbouring ones merged), and the GPU waits between one dispatch and the next. After a walk hardly any two ranges are neighbours any more: the same view of the valley of the Landscape template cost 1.6 ms of culling at the start and 4.4 after a tour, a meadow 5.4. Now a view has a list of blocks of at most 64 instances (`InstanceBlocks`) and one dispatch goes through all of them, a workgroup per block: 0.6 and 0.8 ms, however long one has walked, and the shadows gain as much.

`r.facet.stats 1` writes in the log, every two seconds, how many instances, blocks, nodes and leaves are examined and what is drawn. In the profiler the time of Facet is split into its stages (culling, small and large triangles, materials, depth pyramid).

## Branches, and triangles below a pixel

The bark of a tree is hundreds of thin tubes, and three things kept it whole until half a kilometre away (17,000 triangles for a pine at 200 m; now 26):

- **The error of the normals.** The simplifier measures how far a normal or a UV is off as a length too, and on a branch two centimetres thick that length is as long as the branch. Once the triangles of a group are narrower than a pixel nobody sees where a normal points: when the error is larger than the triangles are wide (`triangle_width`, by area), `reduce_group` tries again with the shape alone to decide (normals and UVs at a twentieth of their weight, seams free to close: `SimplifyOptions::Permissive`), and the error is how far the surface moved, at least the width of the triangles.
- **The seams of the UVs**, which stop a tube at eight triangles a joint: the same second attempt runs when the first one stalls.
- **Pruning**, where a branch that goes counts as an error as long as the branch. When there is nothing left to simplify, or it costs less, the thinnest branches go (`drop_thinnest`) and the error is their width. Branches do not grow as leaves do, or from afar a crown is full of brown sausages; the twigs among the needles go too, when they are thinner than the error of the level.

The levels also go on past the last cluster, down to `ROOT_TRIANGLES` (12): one full cluster is little for a statue, not for the hundred thousand trees of a valley, which could not go under 128 triangles for each of their materials.

`oxide facet <model>` prints the clusters and levels of a model.

## Far shadows

In a wood the shadow maps cost more than the picture: 27 ms out of 42 in the Landscape template, each of the three outer cascades with a hundred thousand trees in it. Three things brought them to 4.4 ms, together with the levels of detail above:

- **Far cascades are not drawn at every frame** (`facet/far_shadows.rs`). The cascades that begin more than 40 m away take turns, one in each frame, and are drawn into a depth texture that stays; every frame copies it into Bevy's shadow map (`copy_far_shadow`). One that ends within 150 m is drawn whole at its turn, within 600 m in two pieces, beyond in four: the pieces share out the plants (`piece_of`: always the same plants in the same piece) and go to a second texture, which takes the place of the first when it is whole. So the frames cost about the same, where one in six used to cost four milliseconds more than the others. The matrix has to stay too, so `hold_far_cascades` replaces Bevy's, fitted to what the camera sees at that moment, with one around the ball that the slice sweeps while the camera turns, with a margin of 5% for walking; the map being made has a matrix of its own (`light_view_uniform`), placed where the camera will be when it is shown. The margin grows, up to 40%, with a camera that goes faster than about 180 m/s, and the ball with an angle of view that opens: a zoom is a camera that moves, not another cascade. (Until 24 December 2026 it was one, and a rail whose shot opened for three seconds paid 9 ms of shadows in each of those frames instead of 3.) A cut of the camera or a turn of the sun draw them whole, at once. Bevy's meshes, the terrain and the Facet instances that move, or moved in the last 24 frames, are still drawn at every frame, with the matrix that is shown. Only where there are `FacetInstances`: elsewhere Bevy's fit makes a better use of the texels (the ball is about a third wider). `--facet-shadow-every-frame` turns it off, to compare.
- **The software raster for the light views with more than 20,000 instances** (`--facet-shadow-raster`, now by content). The hardware draws 128 triangles for every cluster, those it does not have too, and the trees of a far slope have a dozen each.
- **An error of up to 2.5 texels** instead of 1.5.

How far they go is up to the level (`bounds` of the `CascadeShadowConfig` of the sun): beyond the last cascade everything is in full sun, and a wooded slope there turns into flat speckles of light. The Landscape template goes to 3 km (14, 70, 380, 3000 m) instead of 800 m, for about half a millisecond of GPU in the mean of a capture (RTX 4080), since the last cascade is drawn once in six frames; a single frame says little about it. Its texels are more than four metres wide, enough for the shade of one tree on the next. The shadows fade out over the last fifth of the last cascade, in every level (a correction to Bevy's `shadows.wesl` in `axes.rs`): Bevy stops them with a cut, which slides over the landscape with the camera.

## Transparency

`BLEND` materials stay normal Bevy meshes: decided on 2026-12-11 after reading the renderer. It is not a "not yet", it is a "not worth it as it stands":

- **Facet has no forward shading.** Its materials write the G-buffer (hand-packed in `material_fragment`) and Bevy's deferred pass does the lighting; forward views have only provisional shading. A transparent object is lit in its own draw, with lights, shadows, probes and fog: it would need a second copy of the `StandardMaterial` fragment on the view layout of Bevy's meshes, with its dozens of per-view shader defs, to keep aligned with every Bevy update. Glass with `specular_transmission` then goes into yet another phase (`Transmissive3d`).
- **The cluster order would change every frame.** Bevy sorts transparent meshes from the farthest and, inside a mesh, draws triangles in index order: wrong from some angles, but stable. Facet's culling writes the clusters with atomic counters, in a different order every frame: where a plant or a glass overlaps itself, pixels would flicker. It would need a per-instance cluster sort on the GPU, every frame, before the raster.
- **The gain is small.** Truly transparent geometry (glass, liquids, effects) has few triangles; the large Fab assets marked `BLEND` are cut-out foliage, which `alpha_blend_as_mask` already brings into Facet with LOD, streaming and shadows. Even virtual geometry in another engine does not draw translucent materials.
- TAA and Patina would not be the problem: Bevy's transparents write neither motion vectors nor G-buffer, and Patina does not light them (its translucency volume is read only by the fog); Facet would do the same.

If it were really needed (a dense transparent asset, for example a scanned glass chandelier), the clean way is: culling and LOD as for shadows, with occlusion only against the opaque pyramid; clusters grouped per instance as `bins.wesl` does for materials; a forward fragment built on the pipeline that Bevy's `MeshPipeline::specialize` gives, to get its shader defs; one `Transparent3d` item per instance with its distance, as Bevy does; and the instance's clusters sorted before the raster.

## Status

Done: core of the spec (§3–9), materials in the deferred G-buffer (also opaque and Masked graph ones), shadows, fallback meshes, Patina GI/SDF/surface-cache/hardware-RT integration (including distance-capped foliage proxies for `FacetInstances`, see [patina.md](patina.md)), motion vector and normal prepass, alpha mask, per-vertex colors, asynchronous streaming with prefetch, debug views in the visualizer framework.

## Limits and next steps

- Materials: no transparency (`BLEND` stays a normal mesh or becomes an alpha mask; see "Transparency"). Of the graph materials, the opaque and the Masked, also with World Position Offset or Displacement; Masked, World Position Offset and Displacement always go to the hardware raster, and culling enlarges the clusters moved by Max WPO Displacement and by the reach of Displacement. The density for Displacement is fixed at import (Tessellation), not adaptive on screen as in virtual geometry Tessellation (roadmap). The `COLOR_0` of Fab foliage is another engine shader data (wind, masks; mean ≈ 0.3, alpha down to 0), not a tint: without `ignore_vertex_colors` Facet multiplies it like Bevy and the leaves come out dark and full of holes. At most 256 distinct alpha-mask textures per frame; the others use only the base color's alpha.
- Motion vector and normal prepass only in the deferred path: in provisional forward Facet does not write the prepass. With TAA, culling uses the view without jitter and the raster the one with jitter: a difference of fractions of a pixel, which with the depth pyramid could give rare occlusion errors on edges (not seen in tests, not measured).
- The comparison mode `--facet-raster sw` discards triangles wider than 128 px (a simplified flat plane has some): automatically those clusters go to hardware.
- Streaming: pages are read by ranges from disk or `.oxpak` (runtime reader, `FacetPageSource`) on I/O threads; writes into the pool (`write_buffer`) stay on the render thread, at most 32 per frame (4 MiB: with 128, walking through a wood of models of half a million triangles cost ten more milliseconds a frame for as long as pages kept coming). The original meshes of the replaced primitives are freed: on Sponza with candles Facet uses 1.6 GB of working set against 2.0 for the normal meshes.
- Shadows are drawn with an error of up to 2.5 texels of the shadow map at Ultra quality, 4 at High and below (`r.facet.shadow_error`; it was 0.5, then 1.5): they are filtered over a few texels anyway. In the wood of the Landscape template 4 texels take 6–7 million triangles instead of 14 and 0.5 ms less; about 1 % of the pixels change. At 6 it is 3–5 %.
- Shadows: no occlusion (the pyramid would have to be built for each light view, and Bevy's shadow maps are cleared every frame: there is no previous-frame depth to reuse). Point-light and spot views use the instances and the LOD of the first camera with Facet: with several cameras, an object outside that one and inside another does not cast the shadow of that light.

## Measurements to redo on an idle machine

The FPS measurements of these phases were taken with the CPU busy with other sessions (builds, the Patina test; on 2 December at 50% load also during the streaming tests), so they are valid only as comparisons within the same moment. To redo with the machine free:

| Measurement | Command | Value taken under load |
|---|---|---|
| Sponza candles, Facet against normal meshes, without Patina | `sponza --variant 3 --no-patina` and `--facet-off` | 186 against 80 FPS (taken before Patina, idle machine: to confirm) |
| Sponza candles with Patina | `sponza --variant 3` and `--facet-off` | 54 against 60 FPS |
| Sponza candles forward | `sponza --variant 3 --oxide-forward` | 35 FPS |
| Screenshot with `--facet-off` | `sponza --variant 3 --facet-off --facet-screenshot …` | it once came out black: repeat and see whether it is a timing problem |
| Cost of prefetch (extra traversal) and of asynchronous streaming at steady state | `--facet-stats`, with and without `--facet-no-prefetch` | not measured in FPS |
| Cost of the alpha test in the raster and of the extra prepass outputs | `facet_alpha`, `facet_motion` | not measured |
| GPU time per pass | needs a profile (timestamp query or Nsight) | never measured |
- Debug views: registered in the common visualizer framework (`facet.<name>`): the editor's Visualize menu, `viewport.view_mode`, `--oxide-view facet.clusters`. `--facet-view` remains for Facet used without the runtime.
- Page compression on disk (zstd per page, postponed), compute shade binning, mesh shaders.
