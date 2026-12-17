# Patina: implementation plan

Patina is OxideEngine's dynamic global illumination and reflection system. It computes
diffuse interreflection, sky light with occlusion, light from emissives and specular
reflections, without baking and with a fixed per-frame budget.

The spec is in `C:\Users\paolo\realtime-gi-spec\`: README and chapters 01–09, plus chapter 10 with
all the numbered requirements `Rnn-mm`. This plan says in what order and in what form we bring it into
Oxide. The formulas, constants and formats are in the spec and are not repeated here.

## Decisions made

- Name: **Patina**. It is a module of `crates/oxide_render` (`oxide_render::patina`), next to Facet
  (`oxide_render::facet`).
- It is turned on **per camera**. Cameras without the component use Bevy's standard lighting.
- **Budget**: ≤ 4 ms of GPU at 1600×900 on Sponza with the RTX 4080.
- **Full scope**:
  - card-based surface cache (ch. 02–04);
  - path **without hardware ray tracing**, on distance fields, which becomes the common base;
  - hardware ray tracing (through the `bevy_solari` scene) as an accelerator, later on.
- **Order**: work goes in parallel with Facet. Phases F0–F6 run on normal meshes; the hook into Facet
  comes when Facet is ready; then F7–F8.
- **Shaders** only WGSL/WESL. **Comments** in Italian.

## Architecture

### Modules

| Module | Bevy | Contents |
|---|---|---|
| `patina::core` | no | CPU algorithms testable without a GPU: card generation (ch. 02), brick-based SDF mesh bake (ch. 05 §3.1), page allocator and page table (ch. 03), priority histogram and budget (ch. 04 §3), direction generator (ch. 01 §1.2) |
| `patina` | yes (feature `bevy`, default) | Plugin, components, extract, persistent GPU resources, render nodes, `.wesl` shaders |
| `patina::debug` | yes | Debug views: proxy scene, coverage, atlas, probes |

`oxide_import` uses `patina::core` with `default-features = false`, as it already does for `facet::core`.

**Who creates `oxide_render`**: the first session to start creates the crate, the other extends it.

- Feature `bevy` by default.
- `bevy = "=0.20.1"` in the workspace, because we use Bevy shader internals.
- The workspace rule on who may depend on Bevy already names `oxide_render`.
- **Warning**: Facet's plan takes `oxide_render` as already present and empty on `dev`. At commit
  1da45ba it does not exist yet.

### Hooking into Bevy

- **Component on the camera `Patina`** (reflected):
  - requires `Hdr`, `DepthPrepass`, `DeferredPrepass`, `MotionVectorPrepass` and `Msaa::Off`;
  - carries the per-view settings (gather method, quality, distances);
  - the global settings live in the reflected resource `PatinaSettings`.
- **Tunables** named as in the spec, with prefix `patina.` in place of `gi.`. They become reflected
  fields, so they are read and changed from the editor and from `oxide editor game.brp` without new code.
- **Materials**: Patina needs all the opaque geometry in the G-buffer, so scenes with Patina use
  `DefaultOpaqueRendererMethod::deferred()`. Forward-only materials stay visible but do not receive
  GI, as in the spec (R01-02: deferred shading only).
- **Order in the frame**: nodes in the `Core3d` graph, in the order of ch. 01 §1.4.
  1. **Before the prepass**: scene update.
     - A CPU task on `AsyncComputeTaskPool` launched in `PostUpdate`: feedback readback,
       card culling, choice of the pages to capture.
     - GPU side: resample, upload, capture, dilation, copy into the atlases.
  2. **Before the opaque pass**: surface cache lighting.
  3. **After the deferred prepass**: tile classification, final gather, radiance cache,
     reflections.
  4. **After `deferred_lighting`**: additive composite (`sceneColour + indirect`, R01-23).
     - On cameras with Patina, `GlobalAmbientLight` and the diffuse environment map must be turned off: sky
       light comes from the traced rays.
- **No async compute**: wgpu has a single queue. The three-flag state machine of ch. 01 §1.4
  reduces to the "nothing async" case: gather, reflections and composite in a single call. The
  names and hook points remain, so a possible second queue does not change the interface.
- **Per-view state**: a component in the render world for each camera entity, with the temporal histories.
  - It is cleared on:
    - resolution change;
    - camera cut;
    - tunable change (R07-17);
    - Play-In-Editor, hot restart and scene change: a `PatinaReset` message emitted by
      `oxide_runtime`.
  - It is freed when the component disappears from the camera (R01-25).
- **Lighting format**: `patina.LightingDataFormat`, with default 11:11:10 float (R01-08).
  - If on DX12/Vulkan, with wgpu 30, `Rg11b10Ufloat` is not writable as storage, the default becomes
    16F. Verified in F0.
  - **Fixed pre-exposure** `2^-4` for all the light in the cache.

### Units

The spec is in centimeters, Bevy in meters: all distances are divided by 100. Examples:

| Quantity | Spec | Oxide |
|---|---|---|
| Surface bias | 5 | 0.05 m |
| Trace distance on SDF meshes | 180 | 1.8 m |
| Cull grid radius / card trace end | 4000 | 40 m |
| Half-extent of the first global SDF clipmap | 2500 | 25 m |
| Card distance bucket | `log2(max(1, d − 1000))` | `log2(max(1, (d − 10) · 100))` |
| Max trace distance (post-process) | 20000 | 200 m |
| Minimum object radius in the cull | 30 | 0.3 m |

The constants all live in a single file, `patina::core::units`, with a test that checks the
conversion.

### Asset pipeline

Two import steps per mesh, in the `oxide_project` database, cached by key like the KTX2 files. The
options are set in the `.oxmeta` sidecar (`[patina] cards`, `[patina] sdf_resolution_scale`).

1. **Cards**: card generation of ch. 02 (10 cm voxels, surfels, clusters, at most 12 cards).
2. **SDF mesh**: sparse bake into 8³ bricks, 3 mips, 4-voxel band (ch. 05 §3.1). The bake uses a CPU
   BVH with distance queries and ray-based sign, in parallel with `rayon`.

The game loads them as assets next to the mesh. A mesh without Patina data does not enter the proxy
scene, and in the coverage view it shows up as "absent" (R09-33).

### High-polygon test meshes

Besides Sponza, we use the Megascans in `A:\FabLibraryCache\`: 107 glTF with their `.bin` files, in
folders by GUID, ~42 GB.

- The files in `A:` **are not modified**. The ones that are needed are copied into the test project
  `N:\OxideProjects\PatinaTest` (`Content/Megascans/…`) and imported with `oxide import`.
- Initial selection, to cover the spec's cases:
  - large surfaces and rocks (`beach_cliff`, `rocky_sand`): multiple cards, distance fields of large
    meshes, contact with the ground;
  - alpha-masked and double-sided vegetation (`desert_cotton`, the largest `.bin`, ~46 MB;
    `cotton_grass`, `aloe_vera`): card rule for double-sided meshes (R02-06), trace with
    dithered transparency (R05-07), foliage probes (R07-04);
  - small, dense objects: minimum-radius culling (R05-05).
- Other assets downloaded from the network with Chrome only if a case is missing, asking the user first
  for every download.
- `games/patina_test` loads both the synthetic scenes (Cornell box, corridor, emissives) and a
  Megascans scene with cliff, vegetation and scattered objects, with a fixed-path camera for the bench.

## Visualizers (mandatory, one or more per phase)

They are editor view modes that show the intermediate buffers, modeled on Lumen's visualizations in
Unreal's viewport. They can be chosen:
- from the viewport's view menu, in the "Patina" section;
- from the control API, with `viewport.view_mode` `{ "mode": "patina.<name>" }`;
- from the game, with the BRP method `oxide.view.set_mode`.

**Rule**: each phase F1–F7 is considered closed only if its visualizers work from the editor and
from the control API. They are not left for the end.

**Infrastructure (F0)**:
- `ViewMode` in `oxide_protocol` gains a variant `Visualize(Visualization)`.
  `Visualization` is a `Copy` enum shared with Facet, with stable serde names (`patina.surface_cache.albedo`,
  `facet.clusters`, …).
- `PROTOCOL_VERSION` is incremented only once, together with Facet.
- The viewport menu is built from the list the game declares (`oxide.view.modes`), so a new
  mode needs no editor code.
- On the render side, a visualization node after the composite replaces the image with the chosen buffer
  and a legend (name, scale, units).
- There are also:
  - **Patina Overview**: 3×2 grid with proxy scene, coverage, direct light, indirect light, gather
    and reflections, like the "Lumen Overview";
  - **split screen** for A/B comparisons: with/without Patina, SDF/hardware RT.
- UI texts in English go through the editor's i18n.

| Phase | Visualizer (id `patina.*`) | What it shows |
|---|---|---|
| F1 | `mesh_sdf` | Primary rays against the SDF meshes only: normals and sphere tracing steps (heatmap) |
| F1 | `global_sdf` | Primary rays against the global SDF: normals, clipmap hit by color, steps |
| F1 | `sdf_cull_grid` | Objects per cull grid cell (heatmap) |
| F2 | `card_placement` | Each mesh's cards as boxes colored by direction, overlaid on the scene |
| F2 | `surface_cache.albedo` / `.normal` / `.emissive` / `.depth` | The proxy scene (traced primary rays) shaded by a single cache channel (R09-32) |
| F2 | `surface_cache.coverage` | Pink: hit without a valid sample; yellow: object absent from the cache (R09-33) |
| F2 | `surface_cache.resolution` | Resolution level of the sampled page |
| F2 | `surface_cache.feedback` | Recently used pages and high-resolution pages requested by the feedback |
| F2 | `surface_cache.atlas` | The 2D physical atlas as an overlay, selectable per channel |
| F3 | `surface_cache.direct` / `.indirect` / `.final` | Direct light, radiosity and final light of the cache on the proxy scene |
| F3 | `surface_cache.updates` | Heatmap of the pages updated this frame, direct and indirect (budget) |
| F3 | `scene` | The "Lumen Scene": final light of the cache, that is what the rays see |
| F4 | `screen_probes` | Positions of the uniform and adaptive probes, colored by type and validity |
| F4 | `screen_probe_radiance` | Octahedral radiance of the grid probes (atlas) |
| F4 | `trace_stage` | Which tracer resolved the ray: screen, mesh SDF, global SDF, cache, sky |
| F4 | `indirect_diffuse` | Only the diffuse indirect light, before the composite |
| F4 | `short_range_ao` | Short-range AO and bent normal |
| F4 | `screen_trace` | Result of the screen traces: hit, uncertain, missed |
| F5 | `radiance_cache` | Spheres of the radiance cache probes with their radiance, color by clipmap |
| F5 | `radiance_cache.atlas` | The probe atlas and the allocator occupancy |
| F6 | `reflections` | Only the traced reflections, before the composite |
| F6 | `reflection_rays` | Pixels with dedicated rays versus the gather's rough specular (roughness threshold) |
| F6 | `reflections.denoiser` | Raw input, after the resolve, after the temporal, after the spatial |
| F7 | `rt_compare` | SDF / hardware RT split screen on the same view, plus the absolute difference |
| F7 | `world_cache` | World cache cells colored by level, with their radiance |

## Phases

Each phase ends with a verifiable commit and a note in `docs/patina.md`. This is also part of each
phase's "done": the phase's visualizers, listed in the table above, work from the menu and from
`viewport.view_mode`, and their screenshots on Sponza and on the Megascans scene go in the note. Where a visual
comparison is needed, the test bench is Sponza (`games/sponza`, variants 1–3, `--bench`) plus a new
test scene, `games/patina_test`: Cornell box, corridor with indirect light, emissive, moving objects.

### F0 — Foundations

- Crate `oxide_render`, if Facet has not already created it.
- Plugin and component `Patina`, `PatinaSettings`, per-view state.
- Feature `render` in `OxidePlugins`.
- Deferred camera in Sponza and in `patina_test`.
- Pre-exposure and lighting format; per-pass GPU diagnostics (Bevy's timestamp queries).
- Visualizer infrastructure (see above): `ViewMode::Visualize`, list of modes declared by the
  game, "Patina" menu in the viewport, visualization node, Overview and split screen.
- Test project `N:\OxideProjects\PatinaTest` with the Megascans copied from `A:` and imported.

**Done when**:
- Sponza in deferred looks the same as before to the eye;
- the bench records the FPS and ms reference, also on the Megascans scene;
- a test visualizer (the G-buffer normals) can be chosen from the menu and with
  `viewport.view_mode`.

Requirements: R01-01, R01-08, R01-09 (bind groups with black or empty fallbacks), R01-25.

### F1 — Distance field

- SDF mesh bake at import (with tests on the core).
- `R8Unorm` 3D brick atlas and indirection table on the GPU.
- Clipmap global SDF composed on the GPU from the SDF meshes, with sparse pages and a coarse mip;
  incremental update for the clipmaps that scroll.
- Froxel cull grid.
- Tracers: mesh SDF, then global SDF, then sky (ch. 05 §5).
- Debug view with normals and distance of the primary rays.

**Done when**:
- Sponza's SDF view has the right shape, without holes or obvious leaks;
- the bake of Sponza with candles finishes in acceptable time (to measure: target < 2 min);
- the debug trace stays under 1 ms.

Requirements: R01-05, R01-10, R05-01…R05-11.

### F2 — Proxy scene and surface cache

**F2a, proxy scene (ch. 02)**:
- card loading;
- primitive groups per instance;
- distance culling;
- per-card resolution;
- GPU buffers with stable indices and upload of dirty elements only.

**F2b, surface cache (ch. 03)**:
- atlas of 128 pages (albedo, normal, emissive, depth);
- page table and allocator;
- priority requests with a budget of 300 captures;
- orthographic capture with raster of normal meshes at the lowest LOD;
- dilation, copy and resample;
- feedback from the rays with asynchronous readback;
- cache sampling at a hit.

**Done when**:
- the proxy scene view shows albedo and emissive sampled from the cache;
- the coverage view is almost all valid on Sponza;
- moving the camera, the page resolution follows the distance and the feedback;
- the core tests pass (allocator, page table, priorities).

Requirements: R02-01…R02-19 (heightfield excluded), R03-01…R03-23, R01-11…R01-13, R01-26…R01-28.

### F3 — Surface cache lighting (ch. 04)

- Update context: tile budget, 16-bucket histogram, page lists.
- Direct light per tile with at most 8 lights and shadows traced on the SDFs; no shadow maps (R04-11).
- Radiosity with grid probes, two-band SH and temporal accumulation.
- Combine: `(direct + indirect) · albedo / π + emissive`.
- Detection of global light changes.

**Done when**:
- in the proxy scene view the Cornell box shows color bleeding and a second bounce that
  emerges in a few frames;
- turning off the sun, the cache updates within ~1 s;
- the cost is ≤ 0.8 ms.

Requirements: R01-14…R01-17, R04-01…R04-24.

### F4 — Screen probe final gather and composite

- Tile classification.
- Uniform and adaptive probes.
- 8×8 rays per probe with importance sampling.
- Trace chain: screen trace on HZB, then mesh SDF, then global SDF, then sky. The radiance cache
  arrives in F5.
- Spatial filter, SH, per-pixel interpolation, diffuse and rough specular integration, temporal
  accumulation.
- Short-range AO, in a screen-space version.
- Composite into Bevy's G-buffer with the four outputs (R01-23).

**Done when**:
- Sponza with Patina shows stable indirect light, without fireflies or obvious ghosting, while moving the
  camera;
- the A/B comparison with and without Patina goes in `docs/patina.md` with the screenshots;
- the whole path fits in the 4 ms (see the breakdown below).

Requirements: R01-06, R01-07, R01-20…R01-23, R05-12…R05-14, R07-01…R07-18, R09-01…R09-10.

### F5 — Radiance cache (ch. 06, first part)

- Probe clipmap, indirection, allocation and free list.
- Budgeted tracing, filter, accumulation over 4 frames, lookup with reprojection.
- The final gather rays get shorter and the cache acts as the handoff.

**Done when**:
- in Sponza there is less noise in large spaces and long rays cost less, at equal quality
  (measure before and after);
- a global light change invalidates everything (R06-16).

Requirements: R06-01…R06-18.

### F6 — Reflections (ch. 08)

- GGX rays below roughness 0.4, at full resolution, 2×1 or 2×2.
- Trace chain as in F4.
- Resolve, temporal and spatial denoiser.
- Composite with the gather's rough specular.
- Reflections of water and of first-layer translucents: only if a game needs them, otherwise
  after F8.

**Done when**:
- glossy floors and metals in `patina_test` and in Sponza reflect the off-screen scene;
- the transition to rough specular is not visible;
- the cost fits the budget.

Requirements: R08-01…R08-12, R08-15…R08-23, R01-24.

### Hooking into Facet (when Facet is ready)

Facet exposes, as a stable interface:

1. **Card capture**:
   - a function that rasterizes Facet meshes in multiple orthographic views (one per card
     page), in batches, at the coarsest LOD;
   - it writes into the albedo, normal, emissive and depth targets of the capture atlas.
   - It is the visibility-buffer route with per-material shading on 8×8 tiles (R03-16). On the Patina side the
     capture sits behind the `CardCaptureBackend` trait: in F2b normal meshes implement it, then Facet.
2. **Fallback mesh** per instance (coarse LOD, indexed): needed for the SDF mesh bake and,
   in F7, for the BLASes.
3. **Stable instance ids** and add, remove, transform and invalidation events, to
   keep Patina's buffer indices stable (R02-14).
4. **G-buffer**: Facet writes into Bevy's deferred G-buffer with depth prepass and motion vectors. Its
   plan already covers it (M7).

**Done when** variant 3 of Sponza (candles) under Facet has GI and coverage like normal meshes.

### F7 — Hardware ray tracing

- Ray tracing scene of `bevy_solari` 0.20.1 (BLAS/TLAS, bindless materials and lights), with ray
  query tracing in place of the SDFs when `patina.HardwareRayTracing` = 1 and the GPU allows it (R01-04).
- A single decision for the whole view family; surface cache shadows with ray queries.
- Optional world cache, off by default as in the spec. Reusing Solari's is to be evaluated.
- No hit lighting: wgpu has no ray generation pipeline. The fallback is bindless evaluation of the
  materials in compute, only if needed.

**Done when** the image is consistent with `patina.HardwareRayTracing` 0 and 1 on Sponza and the hardware
variant does not cost more.

Requirements: R01-04, R01-18, R01-19, R05-15…R05-18, R05-22, R06-19…R06-29.

### F8 — Polish

- Volume for translucents and volumetric fog (ch. 09).
- Scalability presets low/medium/high/ultra (R01-29).
- Irradiance field gather for the low tier (R09-18…R09-21).

## 4 ms budget (initial target, to correct with measurements)

| Pass | ms |
|---|---|
| Scene update and capture | 0.3 |
| Surface cache lighting | 0.8 |
| Radiance cache | 0.3 |
| Final gather (probes, trace, filters, integration, temporal) | 1.6 |
| Short-range AO and composite | 0.3 |
| Reflections (2×2 on glossy surfaces, denoiser) | 0.7 |
| **Total** | **4.0** |

If it overruns, these levers are touched, in this order:
1. lighting update factor;
2. reflection resolution;
3. screen probe downsample from 16 to 32;
4. radiance cache resolution.

## Verification

- `cargo test -p oxide_render --no-default-features`: core tests (cards, SDF bake, allocator,
  histogram, units).
- `sponza.exe --bench` with and without Patina: FPS and ms per pass, in the table of `docs/patina.md`.
- `games/patina_test`: reference screenshots per scene, compared by eye at every phase.
- Visualizers from the editor via the control API: `oxide editor`, with a control port of its own so as not to
  disturb other sessions, `viewport.view_mode` for every mode of the phase, screenshots. The tunables are
  checked via BRP.
- Megascans scene of `games/patina_test` (project `N:\OxideProjects\PatinaTest`) with the fixed-path
  camera, in the bench next to Sponza.
- Without RT: on this machine (RTX 4080) the F0–F6 path uses no ray queries by construction. It is also
  verified by starting `patina_test` without wgpu's RT features.

## Risks

| Risk | Mitigation |
|---|---|
| Volume of work (F2–F4 are the bulk of the spec) | Small, verifiable phases; heightfield, far field, ReSTIR and hit lighting out of scope |
| Cost of the SDF bake on huge meshes (candles: 19.5 M triangles) | Parallel bake, cache by key, resolution from the sidecar; with Facet the fallback mesh is baked |
| wgpu 30 storage formats (11:11:10) | Fallback to 16F with the spec's tunable |
| No async compute | Budget computed entirely on the graphics queue |
| Bevy 0.20 internals (`Core3d` nodes, deferred G-buffer, prepass) | Only public points are touched; `=0.20.1` is pinned; Facet uses the same ones |
| Editor child window and `STORAGE_BINDING` on the main texture | The composite writes with a render pass, not as storage |
| Solari is experimental (F7) | F7 is an accelerator: without it, Patina already works |
| Conflicts with Facet in `oxide_render` | Separate modules; the shared files are `lib.rs`, `Cargo.toml` and the camera plugin: small changes and frequent rebases on `dev` |

## Out of scope

- ReSTIR gather
- Far field
- Heightfield and voxels for hair
- Hit lighting
- Ray-traced translucency
- Stereo optimizations
- Multi-GPU
- Path-traced variant
