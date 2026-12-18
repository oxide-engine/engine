# VFX: GPU particles

## Choice: our own system in `oxide_render`, not `bevy_hanabi`

`bevy_hanabi` 0.20.0 (the latest, for Bevy 0.20) was weighed against a
system of our own in WESL compute.

| | `bevy_hanabi` 0.20 | Our system |
|---|---|---|
| Compatible with Bevy 0.20.1 | yes | yes (same code as the renderer) |
| Simulation | GPU, very optimised (indirect dispatch, batching, sorting) | GPU: one dispatch per emitter, one draw per renderer |
| Modules | a graph of expressions, many modules | a stack of modules, one shader generated per stack |
| **Soft particles, collisions with the depth** | **no**: the generated shaders do not read the depth | yes, from the depth of the prepass (Facet included) |
| Effect format | `EffectAsset`, verbose RON tied to the version | `.oxfx`, short RON, the same the editor writes |
| Live changes | changing values or structure rebuilds | values are a uniform; only the stack builds a shader |
| Deferred, Facet, Patina | Bevy phases (Transparent3d) | a pass after the transparent one, depth of Bevy and Facet; the light is a `PointLight` Patina reads |
| Upkeep | ~45 000 external lines, waits for each Bevy release | ~3 000 lines of ours, updated with the renderer |

Ours covers what is needed, adds soft particles and collisions with the
scene depth, and fits the rest of the renderer with no translation layer.

![Fire, smoke and sparks on a Facet sphere (`cargo run -p oxide_render --example vfx_demo`)](rendering/vfx-demo.png)

## Use

- **The Effect Editor**: double click a `.oxfx` in the Content Browser (below).
- **In the scene**: *Add › Particle Effect* (or *+ Particle Effect* in the
  Particles panel) makes an effect with the definition in the component;
  *Save as Asset* writes it to `Content/effects/<name>.oxfx` and links the
  effect to the file; *Edit Effect* opens the file in the Effect Editor.
- **In code**: `ParticleEffect { effect: "effects/fire.oxfx".into(), ..default() }`
  on an entity with a `Transform`.
- **The Third Person template** (`oxide new --template third_person`) has a campfire (`Campfire`) with
  `effects/fire.oxfx` (additive fire with a light), `effects/smoke.oxfx`
  (translucent smoke with soft particles) and `effects/sparks.oxfx`
  (stretched sparks in bursts, with gravity).
- **The Live template** (`games/live_demo`, `oxide new --template live`) has,
  besides the club effects, `effects/swirl.oxfx` (motes carried up in a
  spiral by the vector field `fields/swirl.fga`) and `effects/surface.oxfx`
  (sparks born on the surface of the mesh the effect is on, or of its
  parent: put it on a shape or under one in the Outliner).
- **Lit particles**: *Lighting* on a Sprite or a Ribbon, *Unlit* (the
  default: the colour as it is, for what glows) or *Lit* (the scene lights
  the colour, for smoke and dust); *Light Wrap* softens the side away from
  the light. From the CLI:
  `oxide editor effect.set path=effects/smoke.oxfx field=sprite.lighting value=Lit`.

## The file: an emitter and a stack of modules

`EffectDef` (`crates/oxide_render/src/effect_model/`) is the file, the
component of the game and the document of the editor, which does not link
Bevy (with the `bevy` feature the same types are also `Reflect`):

```ron
// Sparks that rise and fall.
(
    capacity: 1024,
    modules: [
        SpawnRate(rate: 25.0),
        SpawnBurst(count: 60, interval: 1.5),
        Lifetime(seconds: (0.6, 1.4)),
        Velocity(speed: (2.5, 5.0), spread: 45.0),
        Gravity(acceleration: (0.0, -9.81, 0.0)),
        Drag(amount: 0.4),
        ColorOverLife(
            start: LinearRgba(red: 1.0, green: 0.85, blue: 0.5, alpha: 1.0),
            middle: LinearRgba(red: 1.0, green: 0.5, blue: 0.15, alpha: 1.0),
            end: LinearRgba(red: 0.8, green: 0.2, blue: 0.05, alpha: 0.0),
            intensity: 12.0,
        ),
        SizeOverLife(start: 0.03, end: 0.015, random: 0.3),
        Sprite(stretch: 0.06, soft_distance: 0.0),
    ],
)
```

Missing parameters take their default, `enabled: false` switches a module
off without removing it, and colours can be `Srgba(…)` (read as sRGB,
written linear).

| Stage | Modules |
|---|---|
| **Emitter** (CPU, every frame) | `SpawnRate` (`rate`), `SpawnBurst` (`count`, `interval`: 0 = once at the start) |
| **Particle Spawn** (GPU, at birth) | `Lifetime`, `Shape` (`Point`, `Sphere`, `Hemisphere` ("Dome"), `Disc`, `Box`, `Ring`; `radius`, `size`, `axis`, `surface`), `MeshSurface` (`mesh`, `offset`), `Velocity` (`speed`, `mode`: `Direction` or `Outward` ("From Shape"), `direction`, `spread`), `Rotation` (`spin`, `random_start`), `CameraBox` (`size`, `offset`, `wrap`), `GroundSurface` (`radius`, `offset`) |
| **Particle Update** (GPU, every frame) | `Gravity`, `Drag`, `Turbulence` (`strength`, `frequency`, `speed`), `Attractor` (`position`, `strength`, `radius`, `kill_radius`), `Vortex` (`center`, `axis`, `strength`, `pull`), `VectorField` (`field`, `strength`, `tightness`, `scale`, `tile`), `Collision` (`bounce`, `friction`, `radius`, `thickness`, `kill`, `source`: `Camera` or `Above`), `Wind` (`strength`, `response`) |
| **Render** | `ColorOverLife` (`start`, `middle`, `end`, `middle_time`, `intensity`), `SizeOverLife` (`start`, `end`, `random`), `Sprite` (`texture`, `columns`, `rows`, `fps`, `stretch`, `blend`, `soft_distance`, `lighting`, `wrap`), `Ribbon` (`texture`, `width`, `blend`, `soft_distance`, `lighting`, `wrap`), `Light` (`intensity`, `color`, `range`, `flicker`, `shadows`) |

Each kind is a row of a table (`effect_model/modules.rs`): its parameters
with label, unit, tooltip, widget and limits serve the game, the editor, the
control API and the Live bindings at once. A parameter is named
`<module id>.<parameter>`: the id of a module is its kind (`gravity`), with
`_2`, `_3`… for the second and third of the same kind (`attractor_2`). A
module id alone means its first parameter (`spawn_rate` is
`spawn_rate.rate`). `capacity` is the only field of the emitter.

- **Positions** of the Spawn modules (shape, mesh, attractor and vortex
  centres, the box of a vector field) are in the space of the effect; the
  velocity and the forces are in the world (X forward, Y right, Z up, in
  metres: gravity is `(0, 0, -9.81)`).
- **Mesh Surface**: `mesh` names a model of the Content (`props/rock.glb`,
  its first mesh, or `rock.glb#Mesh2/Primitive0`); empty, the mesh of the
  effect's own entity or of its parent, where it is. Triangles are chosen by
  area (at most 65 536, a bigger mesh is thinned out evenly).
- **Vector Field**: a `.fga` file of the Content (the text format of Houdini
  and other tools: grid size, box, one vector per cell; at most 256 cells per
  side), an asset of kind *Vector Field*, copied at import. `tightness` 0 adds
  the field as a force, 1 makes it the velocity; `tile` repeats it outside
  its box, otherwise it does nothing there. The numbers of the file are used as
  they are, in the axes of the engine and in metres; a file in centimetres takes
  `scale` 0.01.
- **Collision** bounces particles off the surface the camera sees in front
  of them, from the depth of the prepass (Bevy and Facet) and its normal:
  `radius` keeps them off the surface, `thickness` is how far behind the
  surface a particle still counts as hitting it (thin walls), `kill` makes
  them die instead. What the camera does not see does not collide. With
  `source: Above` they hit the precipitation depth map of the weather instead
  (the level seen from above, tilted with the wind): rain stops on roofs and
  does not fall under them.
- **Camera Box** spawns in a box around the camera and, with `wrap`, moves
  particles that leave it to the other side: rain and snow that are always
  around the player with a bounded count.
- **Ground Surface** spawns on the ground under the precipitation depth map,
  in a disc around the camera: splashes where the rain lands.
- **Wind** pulls the velocity toward the weather's wind (with gusts) at
  `response` per second, times `strength`.
- **Ribbon** joins the particles in the order they were born (the ring of
  the buffer), wide as their size times `width`: a trail, or a band with a
  high spawn rate.
- **Renderers**: every Sprite and Ribbon draws the same particles, each with
  its blend; none draws nothing (a Light alone is possible). `blend: Alpha`
  ("Solid") sorts the particles back to front; `Additive` ("Glow") needs no
  order.
- **Lighting** (`lighting: Unlit | Lit`, `wrap` 0–1): a lit renderer
  multiplies the colour of the particle, as an albedo, by the light that
  reaches it: the directional lights with their cascaded shadows, the point
  and spot lights of the scene (without their shadows), Bevy's ambient light
  of the view and, in views with Patina, the sky (`GlobalAmbientLight`). The
  light is computed per pixel, with the normal of the near half of a ball
  (facing the camera in the middle, turning away at the edges), so the sun
  lights one side of a puff of smoke; `wrap` lets the light reach around it
  (0: like a ball, 1: even, like thin smoke). `intensity` of Color over Life
  is then a multiplier of the albedo.

## Live changes, files and shaders

- **Shader per stack.** `codegen::wesl` writes one WESL shader for the kinds
  of the modules that are on, in their order (`StackKey`): the birth
  (`spawn_particle`), the update (`simulate`), colour and size along the
  life, and a vertex and fragment entry point per renderer (`vertex_0`,
  `fragment_0`…). Values are not in the shader: every parameter is a
  `vec4` slot of the uniform `emitter.modules` (`codegen::pack`).
  Changing a value rewrites the uniform; adding, removing, moving or
  switching a module makes another shader, and so does *Lighting*: a lit
  renderer is part of the stack (`sprite:lit`), so unlit effects carry no
  lighting code at all. Shaders stay cached by stack
  (`vfx::EffectShaders`), so going back costs nothing, and while a new one
  compiles the effect keeps playing with the old shader and the old values.
- **Edits and files.** A change from the editor to an effect from a file is
  written back by the game (`oxide_runtime::render::write_back_effects`) and
  the other effects that use the file follow. A file changed outside (hot
  reload) arrives with the reimport and the components follow it
  (`sync_from_files`).
- **Live bindings** (`ParticleEffect("Sparks").gravity.acceleration`) do not
  touch the definition: they write [`ParticleOverrides`], a component that is
  not saved, applied on top of the definition at extraction (so no file is
  rewritten, nothing enters undo, the shader stays). See `docs/live.md`,
  "Phase 6 decisions: modular particles".

## Simulation and drawing

(`crates/oxide_render/src/vfx/render.rs`)
- **Ring buffer.** Each emitter has a buffer of `capacity` particles (48
  bytes each). Every frame the CPU works out how many are born (rates with
  accumulation, bursts) and from which cell; new particles take the next
  cells of the ring. With a `capacity` below the particles alive at steady
  state the oldest are replaced early: the editor says so, and a test checks
  the files of the repository.
- **Simulation.** One compute dispatch per emitter, once per frame, in one
  of the 3D views that see the emitter (render layers): the biggest one with
  a depth prepass and without MSAA (in the editor the viewport, not a probe
  bake or a small output), otherwise the first one; collisions use that
  view's depth.
- **Sorting.** An emitter with an `Alpha` renderer is sorted back to front
  in every view that draws it (`vfx/sort.wesl`): a counting sort on the GPU
  with a 12-bit key of the log of the depth (12 cm to 8 km, steps of about
  0.3 % of the depth), four dispatches (clear, keys, offsets, scatter), then
  an indirect draw of the living particles only. Each view sorts again, so
  every camera sees the right order. Emitters are drawn far to near, by the
  distance of their origin. `OXIDE_VFX_SORT=0` turns sorting off, to compare.
- **Drawing.** After the transparent pass of each 3D view, one draw per
  renderer: `capacity` instances (dead particles collapse), or the living
  ones in order when sorted; over the lighting in the HDR target, with the
  depth test of the scene and without writing it. A lit renderer draws with
  Bevy's mesh view bind group (lights, shadow maps, clusters) in group 0;
  its shader (and only its) imports Bevy's lighting code.
- **Soft particles.** In views with a depth prepass (all the deferred ones)
  a particle fades within `soft_distance` of the surface behind it. With
  MSAA soft particles and collisions are off.
- **Time.** Real time: in the editor particles move with the simulation
  paused too, as in Unreal's preview.
- **Light.** The first Light module that is on is a `PointLight` child of
  the effect (hidden from the Outliner, not saved), with a flicker of three
  sines. Patina lights it like the others.
- **Counting.** The preview of the editor counts living particles on the GPU
  (`count.wesl`).

## The Effect Editor

A `.oxfx` opens in a document of its own (`crates/oxide_editor/src/effect/`):
the preview on the left, the stack of modules on the right.

**Preview.** The game renders it off screen (`oxide.vfx.preview`,
`oxide_render::vfx::preview`) and shares it in memory. Each document has its
studio, on a render layer of its own with its own clock. Orbit dragging,
pan with the right button (or Shift), zoom with the wheel. Restart, Pause,
Loop, speeds from 0.1× to 2×, the floor grid, Reset View (frames the paths
of the effect) and the number of living particles.

**The stack.** Four groups, like Niagara: *Emitter* (Max Particles and the
spawn modules, with the warning when the capacity is short), *Particle
Spawn*, *Particle Update*, *Render*. Each group has **+ Add** with the kinds
it can take, each with its icon and a line on what it does. A module has
its header (icon, title, on/off switch, move up, move down, remove) and its
parameters; a click selects it, then **Delete** removes it and
**Alt+↑ / Alt+↓** move it inside its group (the tooltips say so).
Color over Life has the colour bar (the middle colour moves by dragging),
Size over Life the curve with its two ends draggable; parameters that do
not count with the other values (the radius of a point) are hidden. Changes
show in the preview at once; the effects of the scene update on Save.
*Edit as Text* shows the RON.

### Control API

Every method opens the document if needed and, except `list`, `modules`,
`text` and `shader`, answers with the state: capacity, the particles needed
at steady state, the stack (`[{ index, id, kind, stage, enabled, selected,
collapsed, params }]`), unsaved changes, preview.

| Method | Parameters |
|---|---|
| `effect.list` | — |
| `effect.modules` | — : every kind with its stage and parameters |
| `effect.state`, `effect.undo`, `effect.redo`, `effect.save`, `effect.revert` | `{ "path" }` |
| `effect.set` | `{ "path", "field": "<module id>.<param>" \| "<module id>" \| "capacity", "value" }` |
| `effect.module.add` | `{ "path", "kind", "index"? }`: by default at the end of its stage; answers `added: { index, id }` |
| `effect.module.remove` | `{ "path", "module": <id> \| <index> }` |
| `effect.module.move` | `{ "path", "module", "to" }` |
| `effect.module.enable` | `{ "path", "module", "enabled" }` |
| `effect.module.select` | `{ "path", "module"?: <id> \| <index> \| null, "collapsed"? }` |
| `effect.shader` | `{ "path" }`: the generated WESL, the stack and the number of slots |
| `effect.preview` | `{ "path", "restart"?, "paused"?, "speed"?, "looping"?, "floor"?, "yaw"?, "pitch"?, "distance"?, "reset"? }` |
| `effect.text` | `{ "path", "text"?, "edit"? }` |

From the CLI: `oxide editor effect.module.add path=effects/fire.oxfx kind=collision`.

### A stack, not a graph

A stack covers what effects need today: the order of the modules is the
order of the shader, and a module is one block of code with its slots. A
graph pays off with attributes chosen by the user and read between modules,
events (birth, death, collision) that start other emitters, and several
emitters in one effect; it would generate the same kind of shader
(`effect_model::codegen`, like `material_graph` for materials). The first
useful step before a graph would be several emitters in one `.oxfx`: the
campfire of the template uses three, in three entities.

## Effects in the scene

![The campfire of the template in the editor, with the Particles panel](rendering/vfx-editor.png)

**Particles panel** (a tab next to Details): the effects of the scene (file
or *inline*, ▶ if emitting); a click selects one; below, the inspector of
`ParticleEffect`; *+ Particle Effect*, *⟲ Restart*, *Edit Effect* (with a
file), *Save as Asset* (inline).

| Method | Parameters | Answer |
|---|---|---|
| `vfx.list` | — | `[{ entity, name, effect, playing }]` |
| `vfx.restart` | `{ "entity" }` | |
| `vfx.save` | `{ "entity", "path"? }` | `{ path, file }` |
| `entity.create` | `{ "kind": "particle_effect" }` | |
| `panel.show` | `"particles"` | |

## Limits

- Sorting is per emitter: particles of two emitters that cross are not
  interleaved (the emitters are ordered by the distance of their origin).
  Particles within about 0.3 % of each other's depth keep no particular
  order. Each sorted emitter costs about 0.02 ms per view even with few
  particles (see Measures).
- Lit particles take no shadows from point and spot lights, no light from
  Patina's radiance cache (the sky stands in for the indirect light, also
  indoors) and do not cast shadows. The light is computed for every pixel
  of every layer of particles: big lit particles that overlap a lot cost
  more than unlit ones (see Measures).
- Collisions see only what one camera sees (the biggest view with a depth
  prepass that sees the emitter): a particle behind a wall that camera
  cannot see goes through it, and the depth lags one frame behind the
  particles. Off with MSAA.
- One vector field and one mesh surface per effect (the first module that is
  on); the Mesh Surface of a skinned mesh uses the rest pose.
- Ribbons join particles in birth order: with bursts, the ends of two bursts
  are not joined but a ribbon with several emitters' worth of spawn rate
  zigzags.
- Particles are drawn in every 3D view with a render layer in common,
  probe bakes included.
- An effect just saved with *Save as Asset* reaches the cache of the project
  only after the editor's import: until then the `AssetServer` logs
  `Path not found` and the effect uses its definition.

## Measures

GPU time of the particle passes (`vfx_simulate`, `vfx_sort`, `vfx_draw`),
release build of
`cargo run -p oxide_render --release --example vfx_demo -- --measure [flags]`
(1280×720, deferred, RTX 4080, average of frames 300–900, three runs each).
`--stress --count n` keeps about n particles alive (n/2 a second, sphere,
turbulence, gravity, drag); `--alpha` draws them with `Alpha` blending
(sorted), `--lit` makes the `Alpha` sprites lit; `OXIDE_VFX_SORT=0` turns
sorting off. The earlier measures (generated shader against the fixed one)
are in `docs/live.md`, "Phase 6 decisions: modular particles".

| Scene | Simulate | Sort | Draw |
|---|---|---|---|
| Template campfire (smoke `Alpha`, sorted) | 0.014 ms | 0.024 ms | 0.034 ms |
| Campfire, lit smoke | 0.015 ms | 0.024 ms | 0.056 ms |
| 10 000 `Alpha`, sorted | 0.013 ms | 0.028 ms | 0.010 ms |
| 10 000 `Alpha`, not sorted | 0.014 ms | — | 0.013 ms |
| 10 000 `Alpha`, sorted and lit | 0.014 ms | 0.028 ms | 0.013 ms |
| 100 000 `Alpha`, sorted | 0.042 ms | 0.073 ms | 0.076 ms |
| 100 000 `Alpha`, not sorted | 0.043 ms | — | 0.076 ms |
| 100 000 `Alpha`, sorted and lit | 0.042 ms | 0.073 ms | 0.081 ms |
| 100 000 additive (unlit, not sorted) | 0.047 ms | — | 0.081 ms |

- **Sorting** costs about 0.02 ms per sorted emitter and view whatever the
  count (clearing and scanning the 4096 keys in one workgroup), plus the
  keys and the scatter: 0.073 ms at 100 000 particles. With 16 384 keys the
  fixed part was 0.05 ms. The indirect draw of the living particles only
  pays some of it back (0.010 against 0.013 ms at 10 000). Unlit and additive
  emitters do not sort and cost what they did.
- **Lighting** is per pixel: it costs with the area the particles cover, not
  with their number. The campfire's big smoke puffs go from 0.034 to
  0.056 ms (one sun with shadows, the fire's point light); the small stress
  particles add 0.003–0.005 ms. An unlit renderer compiles the same shader
  as before and costs the same.
- The campfire with lit smoke: `docs/rendering/vfx-demo.png` is the unlit
  one; `vfx_demo --lit --screenshot <file>` gives the lit one.
