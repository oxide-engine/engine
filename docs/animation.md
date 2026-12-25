# Animation

Oxide's animation lives in the crate `crates/oxide_animation`. `OxidePlugins`
adds it by itself with the `animation` feature of `oxide_runtime`, which is on
by default. From the game you reach it as `oxide_runtime::animation`.

```rust
use oxide_runtime::animation::prelude::*;

commands.spawn((
    Name::new("Player"),
    CharacterController::default(),
    Animator::new("characters/mannequin/mannequin.oxanim"),
    Transform::from_xyz(0.0, 0.0, 0.9),
)).with_children(|p| {
    // The glTF model (any child with Bevy's AnimationPlayer).
    p.spawn((AssetInstance { path: "characters/mannequin/UAL1_Standard_RM.glb".into() }, Transform::from_xyz(0.0, 0.0, -0.9)));
});

fn drive(mut q: Query<(&mut Animator, &CharacterState)>) {
    for (mut animator, state) in &mut q {
        animator.set_float("speed", state.velocity.xy().length());
        animator.set_bool("grounded", state.grounded);
    }
}
```

## Mannequin and clips

We needed a humanoid mannequin and real animations, with a license that
allows putting them in projects and in the template. The sources, in the
order requested:

| source | what is there | use |
|---|---|---|
| The user's RGBMocap (`N:\Projects\SurviveCanarias\Mocap\rgbmocap`, projects in `S:\RGBMoCap\projects`) | 20 FBX files of getting into and out of a pick-up (Hilux), Unreal skeleton (Manny: `pelvis`, `spine_01…05`, `neck_01…02`, 88 bones), 30 fps, no mesh | one clip, converted to glTF (read-only on the source) and used with retarget as the `car_exit` action |
| non-`.uasset` export of SurviveCanarias | only the same FBX files; Unreal animations are `.uasset` | no more |
| **Quaternius, Universal Animation Library [Standard]** (itch.io, v3.0 of 2026-06-16) | humanoid mannequin (8.5 k vertices, 65 bones with Unreal-style names: `root`, `pelvis`, `spine_01…03`, `Head`, `clavicle_l`…) and 43 clips at 30 fps, in two versions: with root motion (`_RM`) and without | mannequin and locomotion |

Licenses:

- **Universal Animation Library: CC0 1.0** (public domain, `License.txt`
  in the package, copied as `LICENSE-UAL.txt` next to the model). Downloaded
  from <https://quaternius.itch.io/universal-animation-library> (package
  page: <https://quaternius.com/packs/universalanimationlibrary.html>),
  file `Universal Animation Library[Standard].zip`, 15 MB, free version.
- **Our clips** (`Wave`, `Turn_L90`, `Turn_R90`): CC0 like the source they
  are derived from. `tools/animation/ual_clips.py` (Python, standard library
  only) generates them from the UAL glb:
  - `Wave`: `Idle_Loop` with the right arm raised, waving;
  - `Turn_L90` / `Turn_R90`: the steps of `Walk_Loop` in place with the root
    bone rotating ±90°, to test rotation root motion.
- **RGBMocap clip**: a recording by the user (SurviveCanarias project),
  used only in the `AnimTest` test project, not in the repository.

The free UAL lacked the turn in place and the wave: they are our clips above.
The other requests are there: `Idle_Loop`, `Walk_Loop`, `Jog_Fwd_Loop`,
`Sprint_Loop`, `Jump_Start`, `Jump_Loop`, `Jump_Land`, `Punch_Jab`,
`Sword_Attack`, `Roll`, `Hit_Chest` and 30 more.

Conversions:

- RGBMocap FBX → glTF with Blender 5.1 in the background
  (`import_scene.fbx` with `automatic_bone_orientation=False`, GLB export with
  sampling forced to 30 fps, skeleton only). The armature has scale 0.01
  (Unreal centimeters): the retarget works in global coordinates, so the
  scale does not matter.
- UAL: no conversion, the glb files are ready. In the source the mannequin faces
  +Z (glTF convention); the import turns it to +X, the front of every body in
  the engine ([axes.md](axes.md)). It is in T-pose, about 1.8 m tall. The root motion is on the
  `root` bone, a child of the `Armature` node.

Where they are:

| project | content |
|---|---|
| `N:\OxideProjects\AnimTest` (the game depends on `N:\Projects\OxideEngine\crates\oxide_runtime`: it builds when the main checkout has the animation) | original UAL glb (`UAL1_Standard_RM.glb`, 7.6 MB, 43 clips), `UAL1_Oxide_Extra.glb` (skeleton only, our three clips), `mocap/rgbmocap_car_exit.glb` (286 KB), `mannequin.oxanim` |
| `games/gameplay_demo` | `characters/mannequin/Mannequin.glb` (2.3 MB): mannequin with idle, walk, jog, sprint, jump, hit, death and `Wave` (`ual_clips.py subset`) |
| `templates/third_person` | `characters/mannequin/Mannequin.glb` (2.3 MB, the same as `games/gameplay_demo`): the player and the strolling Mannequin, with `mannequin.oxanim` at full size |

Step timings (contact of the toe with the ground, computed from the glb):
walk 0.033 and 0.70 s out of 1.333; jog 0.1 and 0.533 out of 0.933; sprint 0.1
and 0.433 out of 0.667. Root motion speed: walk 0.975 m/s, jog 5.26 m/s,
sprint 8.25 m/s. Used as blend space positions, the feet do not slide.

## The choice: on top of Bevy 0.20 animation

Bevy 0.20 already has:

- `AnimationClip` loaded from glTFs, with curves addressed by
  `AnimationTargetId` (the path of names from the scene root): a clip works
  on every skeleton with the same names;
- `AnimationGraph` (asset) with Clip, Blend and Add nodes, weights and masks
  per bone group (64 groups);
- `AnimationPlayer` with the active animations (weight, time, speed);
- the evaluation: it samples the curves and blends **in parallel per bone**
  (`animate_targets` with `par_iter_mut`), with evaluators per property;
- `AnimationTransitions` (one fade between two animations) and events on
  clips, but with functions in code.

It does not have: state machines, blend spaces, layers with per-entity
weight, root motion, IK, look-at, retarget, events as data, hot reload of a
definition.

**Choice: keep Bevy's evaluation and build the rest on top.** Rewriting
sampling and per-bone blending would gain nothing: it is the most expensive
part and it is already parallel and tested. What is missing is control (who
weighs how much and at what time), and we do it ourselves:

- the time of each clip is kept by our state machine. Bevy receives weights
  and times already computed (`ActiveAnimation` paused with `seek_to`), so
  the clips of blend spaces stay in phase and the fades are ours;
- an `.oxanim` becomes **one** `AnimationGraph` shared by all the entities
  that use it. What changes per entity is in the weights of the
  `ActiveAnimation`s;
- root motion, IK and look-at work on the bones' `Transform`s after Bevy and
  before transform propagation;
- curves are read with `AnimationCurve::sample_clamped` (root motion,
  retarget, additive versions) and new clips are written with
  `AnimatableCurve` + `UnevenSampleAutoCurve`.

### The compiled graph

```text
root (Add)
├── pose (Blend)                    created first: Bevy adds children in order
│   ├── clips of Override layers    one node per (layer, state, clip), layer mask
│   └── one "preview" node per clip
└── clips of Additive layers        additive version of the clip, layer mask
```

- **Override layers with per-entity weight.** The weight of a Bevy Blend node
  belongs to the graph (shared), not to the entity. So all the Override
  layers sit under a single Blend, which takes the normalized weighted
  average, and the weight of each clip is `weight in the layer × layer weight
  × Π(1 − weight of the Override layers above)`. On bones outside a layer's
  mask, its nodes do not contribute and the normalization leaves the pose
  below intact. It is exact with nested masks (body, upper body, arm: the
  normal case); with masks that cross, it is an approximation. The first
  layer never drops to zero weight (1e-4): Bevy skips nodes with zero weight
  and the bones outside the masks would stay still.
- **Additive.** The clip is converted at load time into a difference from the
  reference pose (`q · q_ref⁻¹`, `p − p_ref`; reference: the first frame, or
  `reference: Some((clip, second))`) and Bevy adds it with
  `slerp(I, Δ, weight) · base`.
- **Masks.** Every layer with a mask has a bit. Bones outside the mask enter
  the group of that bit and the layer's node excludes it.

## The `.oxanim` file

RON, types in `oxide_protocol::animation` (the editor and the asset database
read them too). Full example:
`games/gameplay_demo/Content/characters/mannequin/player.oxanim`.

| field | what |
|---|---|
| `model` | glTF in Content: reference skeleton (masks, retarget) and preview model |
| `root_bone` | root motion bone (empty: none) |
| `parameters` | `(name, default: Float(x) \| Bool(b) \| Trigger)` |
| `clips` | `(name, source: "file.glb#Animation", looping, speed, root_motion, retarget, events: [(time, name, sound)])` |
| `layers` | `(name, mode: Override \| Additive, weight, weight_param, fade, mask, mask_exclude, reference, default_state, states, transitions)` |
| state | `(name, motion: Clip("c") \| BlendSpace1D(param, points: [(x, "c")]) \| BlendSpace2D(x, y, points: [((x, y), "c")]), speed, speed_param)` |
| transition | `(from: "State" \| "*", to, when: [(param, test: IsTrue \| IsFalse \| Greater(x) \| Less(x) \| Triggered)], exit_time: Some(0.9), duration)` |

Rules:

- transitions are evaluated at the start of each update, in order: the first
  one fires that has all conditions true and, if set, its exit time (a
  fraction of the state's cycle) reached. `"*"` applies from every other
  state, not during a fade;
- a `Trigger` lasts one update: the transition that uses it consumes it,
  otherwise it turns off by itself;
- interruptible fades: when a transition starts, the current weights of the
  active states go down together (`base × (1 − α)`) and the new one goes up
  (`α`): an interruption starts from the pose you see;
- 1D blend space: the two nearest points, linear. 2D: Delaunay triangulation
  and barycentric weights, outside the hull the nearest point on the edge.
  Looping clips of the same state share the phase (steps land together even
  with different durations);
- validation (clip, state and parameter names, test types) happens at load
  time: with errors the previous version stays, and the errors reach the
  editor (Output Log, Animation panel, graph editor).

The asset database recognizes `.oxanim` files (type `AnimGraph`, "Animation"
filter of the Content Browser), copies them at import like the other text
files and derives their dependencies from the glTFs they name: the game
package brings the model and clips with it. For glTFs it records the
animations (name, duration, channels) and the number of bones.

The importer used to copy only `.gltf` + `.bin`: now `.glb` files are copied
as they are (embedded buffers and images; since then their axes are converted and their
textures compressed too, see `docs/asset-pipeline.md`). Without this, characters downloaded as GLB did not reach the game.

## Runtime

```rust
Animator {
    graph: "characters/mannequin/player.oxanim".into(),
    params: vec![],                     // values set by the game, by name
    speed: 1.0,                         // multiplies the time
    paused: false,
    root_motion: RootMotionMode::Apply, // or Ignore
}
animator.set_float("speed", 3.0);
animator.set_bool("grounded", true);
animator.trigger("jump");
```

- `Animator` goes on the character entity. The glTF model (with the
  `AnimationPlayer` that Bevy puts on the armature root) can be that entity
  itself or a descendant. The graph is compiled once and shared.
- **Root motion.** The `root_bone` loses the horizontal displacement and the
  rotation around Z in the pose (always: clips stay in place). Clips with
  `root_motion: true` in the first layer give a displacement (from the bone
  track sampled at 60 Hz, with the full turns of loops) that, with
  `RootMotionMode::Apply`, goes:
  - to the `CharacterInput` of the first character controller from the
    entity upwards, as a velocity mixed with the one the game wants,
    according to the weight of the clips with root motion (during a roll the
    clip drives, on exit the game takes over again). The rotation goes to the
    `Transform`;
  - otherwise to the entity's `Transform`.

  `AnimatorRuntime::root_velocity` gives the applied velocity.
- **Events.** The `events` of clips fire when the time crosses them, from the
  heaviest clip of each state (in blend spaces just one: no double steps) if
  the state is the current one or weighs at least half. They arrive as an
  `AnimNotify { entity, name, clip, sound, position }` message and as an
  event on the entity (observer). With `sound`, the runtime plays the audio
  clip from Content at the character's position (SFX bus).
- **Look-at** (`LookAt`): bones with their share of rotation (for example
  `spine_03` 0.2, `neck_01` 0.3, `Head` 0.5), an entity or point as target,
  maximum angle from the body's front, soft weight and tracking.
- **Two-bone IK** (`TwoBoneIk`): root-mid-tip chains towards an entity or a
  point, with a pole (direction of the elbow or knee) and weight. Analytic
  solution (law of cosines), lengths preserved, targets out of reach are
  reached in a straight line.
- **Feet on the ground** (`FootIk`): feet rest on slopes and steps using
  physics raycasts, and the pelvis drops for the lowest foot. See below.
- **Retarget** (`retarget: true` on the clip): bones recognized by name
  (Unreal, Mixamo, Rigify, Unity), chains of different length matched in
  proportion, body axes aligned, rest directions of limbs corrected (A-pose
  versus T-pose), pelvis scaled with the heights and horizontal displacement
  passed to the root bone (root motion also for clips that do not have it).
  It is computed at load time, at 30 samples per second.
- **Hot reload.** The `.oxanim` is an `AssetServer` asset: saved by the
  editor (or by another program, through the editor's watcher), the game
  rereads it, recompiles and reconnects the entities, restarting from the
  states with the same name. Parameters stay. A reimported glTF also
  recompiles the graphs that use it.
- **Scenes and hot-restart.** `Animator`, `LookAt`, `TwoBoneIk` and `FootIk`
  are `Reflect`: they are in scenes, in the inspector and in hot-restart
  snapshots. The internal state (`AnimatorRuntime`) is rebuilt.

### Characters that animate themselves

`CharacterAnimation` (`locomotion.rs`) drives the `Animator` of a character with how it really moves, whoever steers it: a player, the game, a path. The state machine gets `speed` (over the ground, m/s), `rate` (1, and more when the character is faster than `fastest_clip`, so that the feet do not slide), `grounded`, and the trigger `jump` when it leaves the ground upwards. The engine Actor **Character** and the players have it (see [actors.md](actors.md)); while the level is edited it does nothing, so the values of the `Animator` stay those of the level.

### Feet on the ground

Clips are made on a flat floor: the plane of the model origin (the parent of
the root bone). `FootIk` measures, under each animated foot, how far the real
ground is above or below that plane, with a vertical physics ray that starts
`ray_above` above the foot and goes down to `ray_below` below the plane.
Then:

- the foot moves by that height difference and keeps its height from the
  ground: a foot raised in the step stays raised, so there is no need to know
  when a foot is planted, and on a plane nothing changes;
- the pelvis drops by the height difference of the lowest foot, up to
  `max_pelvis_drop`, and never rises (on steps going up, the character
  controller already raises it); a foot does not rise more than
  `max_foot_raise`;
- thigh and knee are solved with two-bone IK, with the knee on the side
  where the pose already bends it (or towards `forward` for a straight leg);
- the foot turns towards the ground normal, within `max_foot_angle`;
- height differences, normals and weight are smoothed over `smoothing`
  seconds. In the air (the first `CharacterState` from the entity upwards is
  not `grounded`) the weight goes to zero.

Rays ignore the animated entity, its ancestors (the capsule) and sensors;
`ground_layers` limits the ground to certain layers. The default bones are
those of the mannequin (`pelvis`, `thigh_l`/`calf_l`/`foot_l`, `_r`);
`FootIk::mixamo()` has those of Mixamo. The system runs after root motion and
before `TwoBoneIk`, so the hands start from the pose with the feet already
planted. It is in the crate only with the `physics` feature (on by default).

```rust
commands.spawn((Animator::new("characters/mannequin/player.oxanim"), FootIk { max_pelvis_drop: 0.3, ..default() }, /* capsule, controller */));
```

### Frame order and threads

In `PostUpdate`:

| set | systems | thread |
|---|---|---|
| `AnimationControlSystems::Drive` (before `AnimationSystems`) | graph requests, loading and compilation, connection to models | main |
| | state machines, blend spaces, times, events, root motion | `par_iter_mut`, one entity per task |
| | weights and times in the `AnimationPlayer`s | `par_iter_mut` |
| Bevy's `AnimationSystems` | sampling and blending | parallel per bone |
| `AnimationControlSystems::Post` (before propagation) | root motion removed from bones | `par_iter_mut` |
| | root motion applied | main (writes controller and transform) |
| | feet on the ground (raycasts included) | `par_iter_mut` |
| | IK and look-at | `par_iter_mut` (each skeleton belongs to one entity only) |
| | events | main |

## BRP

Constants and types in `oxide_protocol::animation` (`PROTOCOL_VERSION` 10, control API 10).

| method | parameters | response |
|---|---|---|
| `oxide.animation.list` | — | animated entities: name, graph, current state per layer, error |
| `oxide.animation.inspect` | `{entity}` | `AnimatorState`: parameters, layers (state, time, weight, outgoing states, clips with weight and time), latest events, root motion velocity |
| `oxide.animation.set_param` | `{entity, name, value}` | |
| `oxide.animation.graph` | `{path}` (`.oxanim` or glTF) | definition, errors, clips (duration, loop, root motion and distance, retarget, events), model bones |
| `oxide.animation.save_graph` | `{path, graph}` | writes the RON in Content and reloads it right away |
| `oxide.animation.preview.open` | `{graph}` or `{model}`, `size?` | opens the preview studio (`size` in pixels) |
| `oxide.animation.preview.set` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, restart?, size?, show?, bone?` | `show`: `mesh`, `skeleton`, `bone_names`, `root_motion`; `bone`: the highlighted bone |
| `oxide.animation.preview.frame` | — | where to read the latest image, time and duration, state |
| `oxide.animation.preview.close` | — | |

**Preview.** The studio sits below the level (y = −5000), on render layer 29,
which only its camera sees: model, floor, a directional light and a point
light. The camera renders to an image (`RenderTarget::Image`) as big as the
panel in physical pixels, the GPU readback brings it to the CPU (at most 30
times per second) and passes it to the editor in shared memory, without
compression (`oxide_protocol::shared_image`). If the editor stops asking for
it, the camera turns off. The game draws the bones with gizmos
(`bone_view.rs`), so they are in the same frame as the mesh. The studio is
`EditorOnly` and the model parts are `AssetPart`: no Outliner, no saved
scenes. It animates with real time: it also works with the simulation
paused. The runtime keeps the camera out of the scene's rendering settings,
sky and GI.

## Editor

**Animation editor.** Double-click on an `.oxanim`, or on a glTF that
contains clips, in the Content Browser: a document opens (a tab at the top,
like the other asset editors) with four panels of its own plus Details.

- **Preview**: the animated model, rendered by the game in the preview studio
  and shown as an image. Dragging with the left button orbits around the
  character, the wheel moves closer. Below, the timeline: Play/Pause,
  Restart, Loop, the time bar (dragging it goes to a moment and the preview
  stops), the time and the current clip. Further below, the current state of
  each layer. The **Show** menu turns on mesh, skeleton (always above the
  mesh), bone names and the root motion path.
- **Skeleton** (tab next to Clips): the bone tree. The chosen bone is
  highlighted in the preview. For entities in the scene there is
  **Show › Skeletons** in the viewport.
- **Clips**: the clips with duration and notes (loop, root motion with the
  meters covered in one cycle, retarget, number of events). One click plays
  a clip alone. "State Machine" goes back to the state machine. For a glTF,
  "+ Create State Machine" writes next to it an `.oxanim` with one clip per
  state.
- **State Machine**: no node editor (the user's decision). Instead: the
  parameters with their live controls (a slider for `Float`s, with the scale
  taken from the blend spaces; a switch for `Bool`s; "Fire" for `Trigger`s),
  the layers with weight, the current state highlighted and those going out,
  the table of states and the one of transitions, and the inspector of the
  chosen element: state speed; loop, root motion and speed of its clips;
  fade duration and exit time of transitions. Changes are the document's
  draft, as for shaders and effects: ● on the tab, Save / Revert, a question
  on close. Save writes the RON in Content (the file's comments are not
  kept), Content reimports it and the game reloads it right away.

The layout of these documents stays the default one (it is not remembered per
type, so as not to carry the animation panels over to glTFs without clips).

**Animation panel** (tab next to Details, Window › Animation): the selected
entity if it has an `Animator`, otherwise the list of animated entities (one
click selects it). It shows the graph (Open opens the editor), state, root
motion, parameters editable live, layers with the current state, outgoing
states and clips with weight and time, and the latest events. The Outliner
has an icon for animated entities.

**Control API** (`CONTROL_VERSION` 10), for the CLI and agents:

| method | parameters |
|---|---|
| `animation.list` | — |
| `animation.inspect` | `{entity}` |
| `animation.set_param` | `{entity, name, value}` |
| `animation.graph` | `{path}` |
| `animation.save_graph` | `{path, graph}` |
| `animation.open` | `{path}`: opens the animation editor |
| `animation.preview` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, restart?`: drives the preview and answers with its state (no image) |
| `panel.show` | `"animation"` |

```powershell
oxide editor animation.open path=characters/mannequin/player.oxanim --port 17831
```

```powershell
oxide editor animation.preview '{"clip": "jog", "time": 0.3}' --port 17831
```

## Checks

Tests (`cargo test -p oxide_animation`, 15): 1D and 2D blend spaces
(Delaunay, collinear points, outside the hull), shared phase of blend spaces,
triggers consumed and turned off, exit time, fades, weights of nested layers,
events crossed with the loop wrap, preview of a clip, root motion track with
turns, yaw removed from the pose, two-bone IK (target reached, lengths
preserved, pole, target out of reach), humanoid roles from names, retarget of
a raised arm from A-pose to T-pose with chains of different length and pelvis
scaled onto the root bone, and a test with Bevy's app (skeleton like the one
from the glTF loader, compiled graph, real systems): idle pose, walking with
root motion removed from the bone and applied to the entity (0.8 m in 0.8 s
at 1 m/s), a step from the event, a layer masked on the head only. Also: the
format and validation of `.oxanim` files (`oxide_protocol`), glTF animations
in the database (`oxide_project`), the template with the mannequin
(`oxide_devloop`).

Live in the editor (own control port):

| test | result |
|---|---|
| AnimTest: four mannequins with the same `.oxanim` | graph ready (14 clips, 3 layers, retarget included), `animation.list` with the state of each; the Greeter waves (arm layer), the Reacher puts a hand on the sphere (IK), the Mocap runs the converted RGBMocap clip, the Player looks at the Greeter (`docs/animation/animtest-mocap-ik-lookat.png`) |
| Gameplay Demo in Play with `oxide.input.inject` | the mannequin runs: `speed` 6, `rate` 1.21, sprint clip, `footstep` events that play the steps (`docs/animation/demo-giocatore-corsa.png`) |
| Animation panel with the player selected | graph, state, editable parameters, layers with the current state highlighted and clips with weight and time (`docs/animation/editor-pannello-animation.png`) |
| Animation editor on `player.oxanim` | preview rendered by the game (640×400 JPEG at the time), clips, live parameters (speed 3 → walk/jog blend), layers, states and transitions (`docs/animation/editor-state-machine.png`) |
| Gameplay Demo in Play, player standing still on the 15° ramp (`FootIk` off and on with `world.mutate_components`) | off, the uphill foot sinks into the ramp; on, both feet are planted, the uphill knee is bent, the pelvis is lower (`docs/animation/piedi-rampa.png`) |
| Same, at the edge of the 25 cm step with one foot off it | off, the foot off the step hangs in the air; on, it reaches the floor, the pelvis drops and the knee on the step bends (`docs/animation/piedi-gradino.png`) |
| Running up the ramp with `oxide.input.inject` | feet follow the slope, no jitter and no twisted legs |

Found and fixed live: the preview texture lacked `COPY_SRC`, and wgpu
validation closed the game at the first image.

Not tested by hand: inspector edits with the mouse (● and Save go through
the document drafts, the same way as shaders and effects), scrubbing with the
mouse, orbiting by dragging on the preview, "Create State Machine" on a glTF.

## What is missing

- Synchronization between layers and explicit sync groups (today the phase
  is shared only inside a blend space).
- Animation curves (float values on clips) and morph targets.
- Clip compression: today the curves are those of the glTF (or resampled at
  30 Hz for retarget and additive).
- Editor: blend spaces are created and edited in the file (states,
  transitions, conditions and parameters are managed from the State Machine
  panel).
