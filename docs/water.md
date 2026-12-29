# Water

**Status: phases 1–5 implemented; phase 6 in progress (hull buoyancy, wakes, bodies in
the flow, domains joined to Surface water, spray done); phase 7 done (Patina's
reflection rays on the water, computed caustics).** Decisions taken with the user on
2026-12-18. Zones, used here for the underwater look and for local sea states, are in
[zones.md](zones.md).

What runs today:

- **Surface**: Ocean, Lake (closed spline) and River (open spline) bodies. JONSWAP + swell
  + TMA spectrum, FFT on the GPU in up to four cascades (`oxide_render::water`), CDLOD
  ocean patches, a flow-mapped river ribbon, absorption, shore fade from the bed depth,
  wave scale from zones (`Water.wave_scale`). Wind from the weather (`LevelWind`) or the
  body's own.
- **Surface look** (from gasgiant's FFT-Ocean, web-ocean and Crest, see *Sources*):
  slopes divided by the sideways stretch of the choppiness, so crests are as steep as the
  folded surface; a **turbulence** per cascade (the Jacobian with a memory: it drops at
  once where the water folds and climbs back at 0.5 per second of water time) summed into
  foam: fresh foam from the Jacobian now (below 0.48), aged foam from the turbulence
  (below 0.6); a procedural lace (Worley cells stretched along the wind) cut at that
  coverage, so foam is crisp white patches and streaks, its mean far away; light through
  the crests (`crest² · toSun⁴ · (½ − ½ L·N)³`, about twice a lit white surface at its
  strongest).
- **Caustics**, computed from the waves themselves, no texture: the sun refracted by the
  surface lands where the slope sends it (`x + d·k·∇h`, `k = 1 − 1/1.33`), so the light
  on the bed under the point it entered is `1 / |det(I + d·k·H)|`, `H` the curvature of
  the height from the slopes around that point (three samples of the cascades, two
  phases on flowing water). Only the sun's share of the light on the ground is
  focused, in the sun's shadow map; they fade where a pixel on the bed is larger than
  the net of light (the view ray meeting the bed at a grazing angle far away) and with
  depth. `look.caustics` scales them (1: as the waves make them).
- **Showcase**: the template has an Ocean level (sea, beach, Calm Bay zone, a boat to
  steer) and a River level (a river into a baked Flow domain with a weir).
- **Query**: `WaterQuery::at` on the CPU, the same function as the GPU (Newton steps on the
  sideways motion). `water.query` in the control API.
- **Under water**: per-camera `CameraWater`, the underwater pass with meniscus, the wet
  lens (`oxide_render::lens_wetness`, shared with the weather: `sheet` is the water's,
  `drops` the rain's).
- **Buoyancy**: `Buoyancy` with pontoons generated from the collider, forces through
  `oxide_physics::Forces`; `mode: Hull` for boats (`oxide_water_core::hull`, after Kerner):
  every triangle of the hull (the collider's, or the convex hull of the mesh) cut along the
  surface, hydrostatic pressure on the wet pieces, pressure drag and suction, ITTC 1957
  skin friction. Heel, trim and the slowing of a boat come out right; it costs a water
  query per corner of the hull.
- **Wakes** (Crest's dynamic waves, `oxide_water_core::wakes`): a 64 × 64 m grid at 25 cm
  around the camera, the wave equation stepped at 60 Hz on the CPU, land reflecting, the
  edges feathered; every floating body pushes on it as spheres along its length and churns
  foam. Drawn over every Surface body, and part of the query, so boats rock on each
  other's wakes. Its CPU time is in the Water panel.
- **Flow**: domains, Source / Drain / Level / Force modifiers, closed and open borders, edges
  **joined to the Surface water** beyond them (its level and current drive a band of four
  cells, water crosses both ways, waves leaving are absorbed), floating bodies as
  **obstacles** (their weight pressing on the surface over their footprint, so the bow wave
  and the wake come from the equations), bed read from the colliders by rays (moving
  bodies left out), the three modes, Simulate in the background, Bake to
  `.oxflow`, cost measured or estimated, warnings with their fix, the Water panel
  (Window › Water, Shift+7), `water.bodies`, `water.cost`, `flow.simulate`, `flow.bake`,
  `flow.set_mode`.

Differences from the design below, to close in later phases:

- **Refraction and reflections from a copy of the scene** (`oxide_render::water::scene`),
  not Bevy's `ScreenSpaceTransmission` (its copy and the atmosphere's sky are not ordered
  against each other; on Oxide's cameras the water showed a black sky and no ground). The
  main view's colour is copied after the opaque objects and Facet's forward pass, before
  the transparent pass; the water reads it only in that view (it compares the eye the
  copy was taken from), other views blend as before. Under the surface the scene is bent
  by the slope (Crest, Waterways) and fades with its own path through the water.
  Reflections march the depth as Patina's screen trace (48 steps, a hit within
  max(0.2 m, 4 % of the depth), on the ray and facing it), along a normal halfway to the
  vertical so the image is the stretched one water shows, and what they hit takes the
  place of the sky Bevy's environment map gives in that direction.
- Off screen, and where the screen march finds nothing, Patina's rays take over
  (R08-03). The water is not in Patina's G-buffer, so its depth is kept instead: after the
  transparent pass, where the depth differs from the one after the opaque objects, the
  water drew. On the next frame Patina rebuilds each of those pixels with that frame's
  camera, takes the normal from its neighbours and sends a mirror ray along the chain of
  its own reflections, one scalability path per level:
  - **Low**: no rays, the sky of the environment map;
  - **Medium**: the global SDF, lit by the surface cache;
  - **High**: the SDF meshes first, then the global SDF;
  - **Ultra with hardware ray tracing** (GPU support and the TLAS ready, Patina's own
    decision per view, also its split-screen comparison): ray queries against the TLAS.
  What a ray hits replaces the sky in that direction, as on screen; the water reads it at
  the pixel its point had on the previous frame. The rays cost one dispatch at full
  resolution over the water's pixels only; the frame Patina does not trace (turned off,
  another view), the image is cleared so a stale one is never read.
- **At every resolution** (`r.screen_percentage`, the resolution of the viewport, TSR): the
  images of the scene are as large as the window and hold the picture in the pixels it was
  drawn in, the viewport of the view. Refraction, reflections, caustics, foam and shore read
  them through that viewport, so the resolution may change at every frame without new images;
  Patina looks for the water of the frame before in the pixels that frame was drawn in. A
  frame without a copy (the window just grew, a multisampled view) says so in the alpha of the
  colour, and the water blends as in the other views. A level without water has no images.
- **The sky in a direction** is read from the environment map with the axes of the cubes
  (`cube_direction` in `docs/axes.md`, `.yzx` in a shader), not with the flip of Bevy's shaders:
  it is what a reflection takes away before it adds what it hit, and with another part of the
  sky the reflections took its colour.
- The water writes depth: a crest hides the water behind it, and things under the
  surface are seen through the blend, not through a depth-tested refraction.
- Light under water is an approximation: the sky's share is taken as a fifth of the sun
  when the level lights with a map (no ambient colour), and seen from inside the water the
  scattering colour is 4 to 12 times brighter (sideways and forward scattering), the most
  looking up.
- `Buoyancy` caps the lift at three times a pontoon's share of the weight, so a body much
  lighter than water (a physics cube without `Mass` has the density of air) rides high
  instead of being thrown out of it. Give floating things a real `Mass`.

- The Flow solver runs on the **CPU**, on every thread (`oxide_water_core::flow`, the
  scheme of *Solver* below on a staggered grid), not yet on the GPU. Costs are therefore
  CPU time; the domain is drawn from a texture refreshed when the state changes.
- The query's `deterministic` flag is false where the wakes of floating bodies touch the
  water (they come from physics).
- The editor's camera does not get a wet lens (it still sees under water).
- What the design asks for and is not done yet is listed in *What is left*, below.

## What is left

Checked against this document and the Showcase levels on 2026-12-19. The design
sections below describe the finished system; these are the parts of it that do not run
yet.

**Flow**

- **Full GPU readback for buoyancy on GPU-simulated domains.** Large Live domains (`> 32,768` cells) now run on the GPU compute solver (`oxide_render::water::flow_gpu`, `flow.wesl`); smaller domains stay on CPU for zero-latency buoyancy and `.oxflow` baking. Chained domains (`FlowEdge::Domain`), river spline domain proposal (`oxide.flow.propose_domain`), and automatic `Live → BakedLocal` distance LOD are implemented.

**The editor and the cost**

- *Show › Water Cost* (`ShowFlags::water_cost`) and the non-deterministic gameplay query warning (`WaterQuery::at_for_gameplay`) are implemented.

**Multiplayer** (phase 6)

- The rules are written (see *Multiplayer*), but the authority does not send its coarse
  state of Live domains (level per region) to correct the clients.

**Looks**

- Underwater caustics, volumetric sun shafts (god rays), wave-tilted waterline meniscus,
  suspended underwater motes, shoreline wetness (`WaterWetness` in `weather/surface.wesl`),
  raindrop ripple rings, open-sea breaking-crest spray (`crest_spray`), and oriented
  hull cutout exclusion boxes (`WaterExclusion`) are implemented.
- **The editor's camera** gets no wet lens and still sees under water.

**Showcase, River level**

The level has a river into a Baked + local domain (with a weir, boulder, and floating
props `Drift Log` and `Floating Crate`) emptying into an `Outlet Lake`. Remaining from
the design in *Showcase*:

- replacing the primitive banks/bed with a sculpted terrain;
- a breakable dam demonstrating the `Baked → Live` switch while the game runs.

**Order proposed**

1. Asynchronous GPU readback for buoyancy on large GPU-simulated Live domains.
2. Sculpted terrain and breakable dam in the River showcase.
3. Material graph water output node (*Scene Color*, *Refraction*, *Water Depth*, *Foam*, *Flow*).
4. Multiplayer coarse state replication for Live domains.

## Design

Water in OxideEngine is **two systems that work together**, not one system with a
checkbox:

- **Surface**: water that looks very good, is cheap and is shaped by the artist. Waves
  come from a spectrum, not from a simulation. Buoyancy is ready to use.
- **Flow**: real fluid dynamics on the GPU. Water that runs downhill, fills, floods and
  reacts, with rivers drawn as a path, and with the controls to scale its cost.

Both are finished features with a small, fixed scope. The reference for what to avoid is
the usual Water plugin, experimental since 4.26.

## Lessons from the usual Water

| What another engine does | What goes wrong | What we do |
|---|---|---|
| Water bodies carve the landscape | Rivers split on reload, sculpting blocked, oceans flatten the map | Water **reads** the terrain and never writes it. No carving, not even as an option |
| One class per kind of body (ocean, lake, river, custom) | Different rules, poor transitions, no bays | One surface model; a lake or a river is an *input* of it |
| A global water zone with one info texture | Axis-aligned, streaming races, one ocean per world | Data centred on the camera, built from whatever is near |
| Gerstner for gameplay, the simulation added later as a separate plugin | Looks, buoyancy and simulation disagree on where the water is | **One water query** that both systems answer |
| Underwater as a post-process of a volume | Artefacts at the waterline | A mask of the surface, per pixel |
| Features shipped as experimental for years | Nobody can rely on them | Each phase below ends complete, documented and in the Showcase |

## One query

Everything that is not drawing asks the same question through one API, in Rust, Tarsia
and the control API:

```text
water at (position) → surface height, normal, velocity, depth, body, deterministic?
```

Buoyancy, particles, audio, the camera ("am I under water?"), gameplay and zones use only
this. Surface and Flow both answer it; where a Flow domain covers a point, its answer
wins and fades into Surface's at the domain border.

`deterministic` says whether every machine gets the same answer (see *Multiplayer*).

## Surface

### Bodies

A **Water Body** is an entity with a shape and a look:

| Shape | Use |
|---|---|
| Ocean | unbounded, at one level; the level can differ per body |
| Lake | a closed spline at one level |
| River | an open spline with width and level per point; flows along it |

They differ only in how they write the shared data below. Two bodies that touch (a river
into the sea) blend over a width set on the smaller one.

### Shared data

Around the camera, in nested rings of growing cell size (as Crest's LODs), the system
keeps textures that any **input** writes into: displacement, foam, flow, depth of the
bed, level, mask. Inputs are the spectrum of each body, the terrain (depth), the river
splines (flow, level), Flow domains (everything), ripples from objects, and "paint"
inputs an artist places (calm here, foam there, no water inside this hull).

The mesh, the shading, the query and the particles read those textures and do not know
which input wrote them. This is what lets the two systems be one water on screen.

### Waves

- **Spectrum**: FFT in compute, 3–4 cascades of 256², from parameters an artist
  understands: wind speed and direction, fetch, swell (height, direction, length),
  choppiness, and a depth that shortens and steepens waves near the shore. A spectrum
  preview in Details shows what the numbers do.
- **Simple**: a sum of Gerstner waves, for lakes, low scalability levels and stylised
  games. Same parameters where they apply.
- Waves fade with the depth of the bed, so they do not walk onto the beach at full
  height. Depth comes from the terrain heightfield and, where asked, from a top-down
  capture of static meshes (*Top-down capture* below).
- That depth is a grid of 320 m around the camera, measured by rays on what stands still
  (no characters, doors or loose bodies). Only the cells under what came, went or was moved
  are measured again (`oxide_physics::StillChanged`), and those that come in as the camera
  goes on: at most 2048 rays a frame, and the shore is drawn again at most ten times a
  second. A mesh without a collider that has been moving for a second does not count until
  it stops.
- **Wind comes from the weather** ([weather.md](weather.md)): a body has
  `wind: FromWeather` by default, or its own values. A storm raises the sea by itself.
  The sea does not follow the wind at once: the spectrum moves towards the new wind over
  a response time (minutes, set on the body). Only the steady wind counts; gusts are for
  looks and do not reach the waves. The wind a body uses is the weather **of the level**,
  a function of the level's time, so the waves stay the same for every player.
- Local changes (a sheltered bay, a storm front) are zone overrides on the body's wave
  parameters. They are evaluated **at the place of the water**, not at the camera: the
  zones are drawn into the shared data as a scale of the waves, and the CPU query asks
  `Zones` at its own position. Two players looking at the same bay see the same sea.
- **Rain** is an input: the weather publishes its intensity and its map of what is under
  cover, and the surface draws the rings of the drops as detail in the normals (no
  displacement, nothing in the query). Rain as a Source of a Flow domain (a flood) is
  possible later and not planned.

### Mesh

A CDLOD quadtree for oceans, with vertex morphing and snapped to the cell grid; lakes and
rivers are meshes built from their spline. No projected grid (it swims). Water is not
drawn by Facet, which does not do translucency.

### Look

A dedicated **water material**, not a general translucent one:

- Absorption and scattering colour per body: clear tropical water and a muddy river are
  two sets of numbers. Light fades with the length of the refracted path.
- Refraction of the scene behind, with a fallback when the refracted pixel is in front of
  the surface.
- Reflections: screen-space first, then the sky and reflection probes; planar reflection
  as an option for calm lakes. Reflections of water inside Patina are requirement R08-03
  of [patina.md](patina.md): done, see *Look* above.
- Foam from the crests (Jacobian of the displacement, accumulated and decaying), at the
  shore (depth) and along rivers (flow); one foam texture set per body.
- Subsurface glow through wave crests towards the sun.
- Roughness that grows with distance from the wave slopes, so far water glitters without
  aliasing.
- Caustics on what is under water, computed from the waves (see *Status*).
- Rivers: flow-mapped normals and foam along the flow.

The water material is editable in the material graph through its own output node, with
the nodes it needs and that are missing today: **Scene Color**, **Refraction**, **Water
Depth**, **Foam**, **Flow**.

### Under water

- A **surface mask** pass (front and back of the surface) tells every pixel whether it is
  above or under water, and gives the waterline on the lens, with a meniscus, when the
  camera is half in.
- Under water: absorption and scattering with distance and with depth below the surface
  (darker as you go down), from the body's own colours; light shafts from the sun's
  shadow map; distortion.
- **Wet lens**: drops and streaks on the camera for a few seconds after it comes out,
  driven by "time since under water". It is one lens pass for the whole engine, with a
  `LensWetness` input per camera that several sources feed (the strongest wins): coming
  out of the water gives a sheet that runs off, the weather's rain gives drops.
- **Wet things**: the "wet surface" look (darker, smoother) belongs to the materials and
  is written with the weather. Water feeds the same input in two ways: a band of wet
  sand and rock along the shore and where a Flow domain has just been (from the shared
  data), and a per-object wetness that rises under water and dries afterwards.
- The system publishes `submersion` (0–1) and `depth` of each camera. The default look
  above is built in; a zone or a Tarsia script can use the same values for more (muffle
  the audio, change the grading).

### Buoyancy

- `Buoyancy` component on a rigid body: a set of **pontoons** (points with a radius),
  generated from the collider and editable in the viewport. Each one asks the water
  query, and applies lift, drag and the push of the current.
- `Hull` mode for boats: hydrostatic and drag forces from the triangles of a simplified
  hull, for correct heel and trim.
- On Surface water the query is answered on the **CPU**: the same wave function (exact
  for Simple; for Spectrum a small CPU FFT of the largest cascades). No GPU readback, no
  delay, the same result on every machine.
- `oxide_physics` gains the force and impulse API it lacks today.

## Flow

### Solver

Shallow water equations on a GPU grid over the terrain, **with velocity advection**
(Chentanez and Müller's scheme, with depth limiting and velocity clamping; a
well-balanced finite-volume flux as the fallback on steep beds). The "virtual pipes"
model is simpler but has no inertia: a stream entering a lake spreads in every
direction, so it is not used for rivers.

It is a heightfield: one water level per point. No caves, no overturning waves; falls
and spray are particles (below).

### Domains

A **Flow Domain** is a box over the level. Inside it:

- The **bed** is the terrain heightfield plus a top-down capture of static meshes,
  captured on request, with a view that colours the slopes too steep for the cell size.
- **Modifiers**: Source (adds water, with a rate and a velocity), Drain, Level (keeps a
  level: a lake, the sea), Force (wind, a jet), Obstacle (moving bodies). All modifiers
  are applied in one compute pass, whatever their number.
- **Borders**: closed, open, or joined to the next domain; where a border meets a Surface
  body, the body drives the level and velocity there and outgoing waves are absorbed, so
  the two waters meet without a seam.

### Rivers from a path

A river is drawn as a spline. The spline sets the source at its head, the outlet at its
mouth, the rate, and proposes the domain (or the chain of domains) that covers it. Then
*Simulate* runs the solver until the flow settles, and *Bake* saves the result as a
**flow state** (`.oxflow`: depth, velocity, foam, bed). The water follows the terrain as
it is; nothing digs a bed for it.

### Three modes per domain

This is the main scalability control.

| Mode | What runs | Cost | Deterministic |
|---|---|---|---|
| **Baked** | Nothing: the state is drawn, with flow and foam from it | None | Yes |
| **Baked + local** | A small window of the solver follows the player or marked bodies, over the baked flow | Small, fixed | No (looks only) |
| **Live** | The whole domain, starting from the baked state or empty | By area | No |

Baked and Live use the same solver and settings, so switching mode at run time (a dam
breaks: Baked → Live) does not jump.

### Scalability

Per domain: cell size, mode, update rate, sub-steps, activation distance (sleeps when far
or not seen), precision. Globally the `r.water.*` variables and the `sg.water` quality
group ([console-variables.md](console-variables.md)): cascades drawn, screen and traced
reflections, caustics, spray density, wakes. They change what is drawn, not the waves the
gameplay reads: the query keeps every cascade. Not yet: turning Live domains into
Baked + local beyond a distance.

### The editor says what it costs

Optimising is the developer's job; the engine's job is to make the cost visible.

- **In Details of a domain**: area, cell size, number of cells, GPU memory, and time per
  frame, measured when the domain is running and estimated from the cell count when it
  is not. A bar shows it against the frame budget of the project.
- **Warnings in plain words**, with the fix next to them: "This domain simulates 4.2
  million cells. Baking it, or a cell size of 2 m, brings it to …".
- **In the viewport**: a selected domain shows its grid density; *Show › Water Cost*
  colours every domain in the level by cost.
- **A Water panel**: every body and domain of the level in one table, with mode, cells,
  memory and time, sortable; totals at the bottom. The profiler has a Water row with the
  same numbers.

### Particles

Spray goes through the VFX system (`oxide_water::spray`); particles do not feed the
solver. Done:

- **Bows**: every floating body, measured by the wakes against the water it moves
  through, leaves its bow (the leading end at the waterline, the stern when it backs up).
  Two emitters per body, one per side of the bow, throw droplets up and outwards as the
  bow parts the water: `130/s` per metre of width per m/s above `1.5 m/s` (forwards, or
  down into the water: a body dropped in splashes), at most `900/s`.
- **Falls**: `FlowState::falls` finds every face the water crosses towards a cell more
  than `0.25 m` lower, with its power (flow over the face × drop). They are gathered in
  2 m squares, the strongest eight of a domain get an emitter at the foot of the fall:
  white water and mist thrown up at a part of the impact speed (`√(2 g·drop)`), carried
  by the weather's wind.
- The droplets die where they meet what the camera sees (the water writes depth), lit by
  the sun and the sky; a level lit by an environment map has no ambient light, and the
  particles take a fifth of the sun as their sky there, as the water does.

Not done: spray from the breaking crests of the open sea (it needs emission on the GPU
from the foam).

### Bodies in the flow

Bodies marked as obstacles write their shape and motion into the solver, so a boat
leaves a wake and a rock splits the stream. Buoyancy on Flow water reads the state
(Baked: on the CPU from the asset, exact; Live: from an asynchronous readback of the
cells around each body, extrapolated to hide the delay).

## Top-down capture

Flow needs the bed under static meshes; the weather needs to know what is under cover so
it does not rain indoors. Both use one piece of `oxide_render`: an orthographic,
depth-only camera that draws Bevy meshes and Facet into a texture, with its matrix. Each
client gives a rectangle, a direction (straight down by default), a resolution and when
to refresh:

- **Flow** looks straight down and gets world heights (`R32Float`, metres): once on
  request, up to 4096², static meshes only, without water and translucents, read back to
  the CPU for the bake.
- **The weather** looks along the direction the rain falls, which the wind tilts, so the
  windward side of a porch gets wet: 64×64 m at 512², following the camera. Tilted, the
  texture holds the depth along that direction, not world heights.

An entity can opt out of either use.

## What is not water

Puddles of the weather are an effect of the materials. They are not water bodies, they
do not answer the water query and nothing floats in them.

## Multiplayer

Water is the same for every player. That fixes what gameplay may depend on:

- **Deterministic everywhere**: Surface waves (a function of the level's time and the
  body's parameters) and Baked flow states. Buoyancy on these gives the same result on
  every machine.
- **Not deterministic**: Live domains and the local windows. GPUs differ, so two machines
  drift apart. The solver runs on each client **for looks**; bodies floating on Live
  water are simulated by the authority and replicated as any other physics body, and the
  authority's coarse state (level per region) is sent to correct the clients.
- The query's `deterministic` flag says which case applies, and the editor warns when
  gameplay logic (a trigger, a Tarsia script) reads water that is not.

## Where the code goes

| Piece | Crate |
|---|---|
| Water query types, `.oxflow` format, CPU waves (no Bevy) | `oxide_water_core` |
| Bodies, domains, solver, buoyancy, underwater state | `oxide_water` (Bevy) |
| Water material, mesh, surface mask, underwater and wet-lens passes | `oxide_render::water` |
| Forces and impulses | `oxide_physics` |
| Spline, zones | `oxide_runtime` ([zones.md](zones.md)) |
| Height texture for other passes | `oxide_terrain` |
| Top-down capture, lens pass | `oxide_render` (shared with the weather) |

## Sources to port from

Designs and shaders are ported; no code is copied from projects without a licence or
with a paid one (Crest 5, Crest for URP/HDRP, Fluid Flux, KWS).

| Project | Licence | What we take |
|---|---|---|
| [wave-harmonic/crest](https://github.com/wave-harmonic/crest) | MIT | Inputs into camera-centred data, the query API |
| [Noniv/web-ocean](https://github.com/Noniv/web-ocean) | MIT | FFT ocean, CDLOD and glitter, already WGSL |
| [2Retr0/GodotOceanWaves](https://github.com/2Retr0/GodotOceanWaves) | MIT | Cascades, TMA spectrum, foam accumulation |
| [gasgiant/FFT-Ocean](https://github.com/gasgiant/FFT-Ocean) | MIT | The clearest reference implementation, subsurface term |
| [lisyarus/webgpu-shallow-water](https://github.com/lisyarus/webgpu-shallow-water) | MIT | Solver structure on WebGPU, modifiers, borders |
| Celeris (WGSL) | MIT, origin to confirm | Wet and dry fronts, well-balanced fluxes |
| [Arnklit/Waterways](https://github.com/Arnklit/Waterways) | MIT | River authoring from a spline |
| [sayhisam1/bevy-aqua](https://github.com/sayhisam1/bevy-aqua) | Apache-2.0 | A Bevy 0.19 reference to read, not a dependency |
| [Zicore/swash](https://github.com/Zicore/swash) | MIT | Startup-baked CDF foam atlas, breaking surf / swash tip / rock slam detection, foam lip contact shadow, hydrodynamic ripple modulation, surf audio sensing |

Papers: Tessendorf 2001 (FFT waves); Horvath 2015 (spectra); Chentanez and Müller 2010
(heightfield water with details); Kerner, "Water interaction model for boats in video
games"; Malan, "Rendering Water in Horizon Forbidden West" (SIGGRAPH 2022).

## Showcase

Two levels in the Showcase template, one per system, kept up to date with the engine:

- `levels/ocean.scn.ron`: an open sea with a coast, a boat that floats and can be
  steered, a sheltered bay (a zone), diving under the surface (underwater, wet lens).
- `levels/river.scn.ron`: a river drawn as a path down a terrain into a lake, baked; a
  stretch in Baked + local with floating props; a dam that breaks into a Live domain.

## Order of work

Each phase ends usable and documented; later ones do not change the format of earlier
ones without updating the levels.

1. **Foundations** ([zones.md](zones.md) 1–4): resolved settings, sphere and region
   zones, splines. Forces in `oxide_physics`. Terrain height texture accessor.
2. **Surface, ocean**: shared data, spectrum, CDLOD mesh, water material with refraction
   and foam, CPU query, pontoon buoyancy. `levels/ocean.scn.ron`.
3. **Under water**: surface mask, underwater pass, wet lens, `submersion` for zones and
   audio.
4. **Lakes and rivers on Surface**: spline bodies, flow maps, blends between bodies.
5. **Flow**: solver, domains, modifiers, bake, the three modes, cost read-outs, Water
   panel. `levels/river.scn.ron`.
6. **Together**: Surface borders on domains, obstacles and wakes, particles, hull
   buoyancy, multiplayer rules.
7. **Reflections in Patina** (R08-03), computed caustics.

Every editor feature has its icon, its tooltip with the shortcut and its control API
method (`water.query`, `water.bodies`, `water.cost`, `flow.simulate`, `flow.bake`,
`flow.set_mode`).
