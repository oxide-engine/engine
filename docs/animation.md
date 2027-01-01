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
    p.spawn((AssetInstance { path: "characters/mannequin/Mannequin.glb".into() }, Transform::from_xyz(0.0, 0.0, -0.9)));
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
| The user's RGBMocap (`C:\Mocap`, projects in `C:\Mocap\projects`) | 20 FBX files of getting into and out of a pick-up (Hilux), another engine skeleton (Manny: `pelvis`, `spine_01…05`, `neck_01…02`, 88 bones), 30 fps, no mesh | one clip, converted to glTF (read-only on the source) and used with retarget as the `car_exit` action |
| non-`.uasset` export of another project | only the same FBX files; another engine animations are `.uasset` | no more |
| **Quaternius, Universal Animation Library [Standard]** (itch.io, v3.0 of 2026-06-16) | humanoid mannequin (8.5 k vertices, 65 bones with names: `root`, `pelvis`, `spine_01…03`, `Head`, `clavicle_l`…) and 43 clips at 30 fps, in two versions: with root motion (`_RM`) and without | mannequin and locomotion |

The Mannequin that is seen is ours since 2027-01-01 (issue 224): a technical one, with shells, dark joints and a
face with no features. `python tools/mannequin/make.py` makes it again in about three minutes with Blender 5.1: a neutral
body from the public domain shapes of MakeHuman is brought onto the joints of the UAL skeleton, and the shells are
carved around it as distance fields. 74 k triangles, 38 k vertices, three materials with no textures (`M_Main`
for the shells, `M_Joints` for the undersuit, `M_Accent`). Every shell follows one bone, only the undersuit bends. `graft.py` puts the mesh in the model that was there, so skeleton, rest pose and clips
are the ones of UAL byte by byte, and what was made for the Mannequin of before plays on this one.

Licenses:

- **Mesh of the Mannequin: CC0 1.0** (`LICENSE-Mannequin.txt`), from the base mesh, the targets and the weights of
  [MakeHuman](https://github.com/makehumancommunity/makehuman), which are CC0 since September 2020.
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
- **RGBMocap clip**: a recording by the user,
  used only in the `AnimTest` test project, not in the repository.

The free UAL lacked the turn in place and the wave: they are our clips above.
The other requests are there: `Idle_Loop`, `Walk_Loop`, `Jog_Fwd_Loop`,
`Sprint_Loop`, `Jump_Start`, `Jump_Loop`, `Jump_Land`, `Punch_Jab`,
`Sword_Attack`, `Roll`, `Hit_Chest` and 30 more.

Conversions:

- RGBMocap FBX → glTF with Blender 5.1 in the background
  (`import_scene.fbx` with `automatic_bone_orientation=False`, GLB export with
  sampling forced to 30 fps, skeleton only). The armature has scale 0.01
  (another engine centimeters): the retarget works in global coordinates, so the
  scale does not matter.
- UAL: no conversion, the glb files are ready. In the source the mannequin faces
  +Z (glTF convention); the import turns it to +X, the front of every body in
  the engine ([axes.md](axes.md)). It is in T-pose, about 1.8 m tall. The root motion is on the
  `root` bone, a child of the `Armature` node.

Where they are:

| project | content |
|---|---|
| `C:\OxideProjects\AnimTest` (the game depends on `C:\OxideEngine\crates\oxide_runtime`: it builds when the main checkout has the animation) | original UAL glb (`UAL1_Standard_RM.glb`, 7.6 MB, 43 clips), `UAL1_Oxide_Extra.glb` (skeleton only, our three clips), `mocap/rgbmocap_car_exit.glb` (286 KB), `mannequin.oxanim` |
| `games/gameplay_demo` | `characters/mannequin/Mannequin.glb` (5.1 MB): mannequin with idle, walk, jog, sprint, jump, hit, death and `Wave` (`ual_clips.py subset`) |
| `templates/third_person` | `characters/mannequin/Mannequin.glb` (5.1 MB, the same as `games/gameplay_demo`): the player and the strolling Mannequin, with `mannequin.oxanim` at full size |

Step timings (contact of the toe with the ground, computed from the glb):
walk 0.033 and 0.70 s out of 1.333; jog 0.1 and 0.533 out of 0.933; sprint 0.1
and 0.433 out of 0.667. Root motion speed: walk 0.975 m/s, jog 5.26 m/s,
sprint 8.25 m/s. Used as blend space positions, the feet do not slide.

## The choice: poses of our own

Bevy 0.20 has clips from glTFs, an `AnimationGraph` with weights and masks, and
an evaluation parallel per bone. Until 2026-12-31 Oxide used it, and kept for
itself the control: state machines, blend spaces, layers, root motion, with the
weights and times written in Bevy's `AnimationPlayer`s every frame.

That left no place for a step *between* two poses: an IK before a layer, a pose
kept and blended later, inertialization, a pose found by a search. So the poses
became ours, once the numbers said it costs less, not more. The same scene, the
Mannequin of the Gameplay Demo (67 bones, 10 clips) with its state machine, two
layers and an additive one, in a program without a window
(`crates/oxide_animation/examples/anim_bench.rs`, optimized, 32 threads, transform
propagation included):

| characters | Bevy's evaluation | poses of our own | with feet and look-at nodes |
|---|---|---|---|
| 1 | 0.26 ms | 0.13 ms | 0.19 ms |
| 100 | 2.7 ms | 1.4 ms | 1.5 ms |
| 1000 | 17.0 ms | 3.7 ms | 4.6 ms |
| each one, on one thread | 161 µs | 13 µs | 16 µs |

Most of the gain is that a character is one task that goes through its bones in
order, where Bevy looks up player, graph and curves again for every bone. The
poses are the same as before: over a scene with walk, run, jump, wave and hit
the bones are on average 0.4 mm from where Bevy put them. The largest distance,
25 mm on the fingers, is in the middle of fades between poses that are far
apart, where a normalized linear blend and Bevy's `slerp` take a slightly
different way: with `slerp` that one goes down to 5 mm, and the largest of the scene to
10 mm, in the cross-fade of the jump.

What still comes from Bevy: the glTF loader, its `AnimationClip`s (read once, when
the graph is compiled) and the `AnimationPlayer` it puts on the models, which
tells where a skeleton is. It has no graph, so Bevy's `animate_targets` has
nothing to do on them.

### Clips in memory

`clip.rs`. A clip is sampled 60 times per second and then compressed:

- a channel that does not move is one value, and nothing if it is the rest pose;
- of the others one sample every 2, 4, 8, 16 or 32 is kept, as long as the ones left
  out come back from their neighbours within 0.1 mm. The error of a rotation is
  measured at the farthest bone it carries, so a shoulder keeps more samples than
  a finger;
- a rotation takes 6 bytes (its three smallest components, 15 bits each), a
  translation or a scale 6 bytes inside the range of its channel.

The samples are evenly spaced: any time of a clip costs the same, which is what
motion matching needs. The idle of the Mannequin (2.5 s) goes from 383 KB of samples
to 8 KB, its death (2.4 s) from 368 to 22 KB. `animation.graph` says how much each clip takes. In a packaged game the
glTFs with only animations are let go once their clips are compiled.

### The graph while it runs

`program.rs` turns the definition into nodes with indices, leaving out those that
give nothing to the output; characters that use the same file share it. What
changes per character is a `ProgramState`. A frame has three steps (`graph.rs`):

1. **prepare**, from the output towards the clips: transitions fire, fades advance,
   and every node learns how much it counts in the final pose, and in the root
   motion;
2. **advance**: the clips move in time. The ones of a group of synchronization
   share one phase, which goes at the average of their speeds;
3. **evaluate**, from the clips towards the output, after root motion has moved the
   character: only the nodes that count are sampled, blended and corrected. A pose
   that more than one node takes is made once.

A layer is `pose` over `base` on the bones of its mask, exact also when masks cross.
An additive node adds what its pose changes from a reference (`q · q_ref⁻¹`,
`p − p_ref`): the clips under it are sampled as differences.

### Inertialization

`inertia.rs`. A transition can be a **cross-fade** (both states play, one into the
other) or **inertial**: the old state stops at once, the difference between the pose
on screen and the new one is measured together with its speed, and dies out along
a quintic (D. Bollo, GDC 2018). It costs one animation instead of two, and the feet
of the old one do not slide under the new one. The speed of the root motion goes from
one to the other in the same time. The **Inertialization** node does the same for the
jumps of what comes before it: transitions of 0 seconds, blends without a fade.

## The `.oxanim` file

RON, types in `oxide_protocol::animation` (`animation/format.rs`; the editor and the
asset database read them too). Full example:
`games/gameplay_demo/Content/characters/mannequin/player.oxanim`. It is read with
`unwrap_variant_newtypes`: what is inside `Blend(…)` or `Some(…)` has no second pair
of brackets. From code: `AnimGraphDef::from_ron` and `to_ron`.

| field | what |
|---|---|
| `model` | glTF in Content: reference skeleton (masks, retarget) and preview model |
| `root_bone` | root motion bone (empty: none) |
| `parameters` | `(name, default: Float(x) \| Bool(b) \| Trigger \| Target)` |
| `clips` | `(name, source: "file.glb#Animation", looping, speed, root_motion, retarget, events: [(time, name, sound)], curves: [(name, keys: [(second, value)])])` |
| `motion_sets` | recorded movement for the `MotionMatching` nodes: see [motion-matching.md](motion-matching.md) |
| `graph` | `(nodes: [(name, at, node)], output: "name", comments)` |

```ron
graph: (
    nodes: [
        (name: "Body", node: StateMachine(default_state: "Locomotion", states: [...], transitions: [...])),
        (name: "Waving", node: Play(motion: Clip("wave"))),
        (name: "Right Arm", node: Blend(base: "Body", pose: "Waving", weight_by: "wave", fade: 0.4, mask: ["clavicle_r"])),
        (name: "Feet", node: FootIk(pose: "Right Arm")),
        (name: "Head", node: LookAt(pose: "Feet", target: "threat", bones: [("neck_01", 0.4), ("Head", 0.6)])),
    ],
    output: "Head",
),
```

A node takes poses from others **by name**, and several can take the same one. The
order is the one of the wires. `at` is where the editor draws it: without it the
editor finds a place.

| node | fields |
|---|---|
| `RestPose` | the model as it is in its file |
| `Play` | `motion: Clip("c") \| BlendSpace1D(param, points: [(x, "c")]) \| BlendSpace2D(x, y, points: [((x, y), "c")])`, `speed`, `speed_param`, `sync` |
| `StateMachine` | `default_state`, `states`, `transitions` |
| `Blend` | `base`, `pose`, `weight`, `weight_by`, `fade`, `mask`, `mask_exclude`, `mask_steps` |
| `Additive` | as `Blend`, and `reference: Some("clip", second)` (without: the first frame of each clip) |
| `MotionMatching` | `set`, `every`, `blend`, `keep`, `stretch`, `rules: [(tag, param)]`: [motion-matching.md](motion-matching.md) |
| `Inertialization` | `pose`, `duration` |
| `SavedPose` | `node`: inside a state, the pose of a node of the main graph |
| `TwoBoneIk` | `pose`, `root`, `mid`, `tip`, `target: Param("p") \| Bone(bone, offset)`, `pole`, `tip_rotation: Follow \| Keep \| Target`, `weight`, `weight_by`, `fade` |
| `LookAt` | `pose`, `target`, `offset`, `bones: [("bone", part)]`, `max_angle`, `forward`, `smoothing`, `weight`, `weight_by` |
| `FootIk` | `pose`, `pelvis`, `legs: [(thigh, calf, foot)]`, `ray_above`, `ray_below`, `max_pelvis_drop`, `max_foot_raise`, `max_foot_angle`, `smoothing`, `ground_layers`, `hold`, `weight`, `weight_by` |

| in a state machine | |
|---|---|
| state | `(name, motion: as in Play \| Graph(nodes, output), speed, speed_param, sync, at)` |
| transition | `(from: "State" \| "*", to, when: [(param, test: IsTrue \| IsFalse \| Greater(x) \| Less(x) \| Triggered)], exit_time: Some(0.9), duration, blend: CrossFade \| Inertial)` |

Rules:

- `weight_by` is a `Float` or `Bool` parameter, or a **curve** of the clips (its value
  at the frame before): what multiplies the weight;
- `mask`: those bones and all below them. With `mask_steps: 3` it grows to full over
  three bones, for a softer back;
- transitions are evaluated at the start of each update, in order: the first
  one fires that has all conditions true and, if set, its exit time (a
  fraction of the state's cycle) reached. `"*"` applies from every other
  state, not during a fade;
- a `Trigger` lasts one update: the transition that uses it consumes it,
  otherwise it turns off by itself;
- a `Target` is a point in the world or an object to follow, given by the game. Until
  then, and when it is taken away, the nodes that use it let go of the pose, gently;
- interruptible fades: when a transition starts, the current weights of the
  active states go down together (`base × (1 − α)`) and the new one goes up
  (`α`): an interruption starts from the pose you see;
- 1D blend space: the two nearest points, linear. 2D: Delaunay triangulation
  and barycentric weights, outside the hull the nearest point on the edge.
  Clips of the same blend space share the phase (steps land together even
  with different durations);
- `sync`: everything with the same group shares the phase, also in other layers and
  states. A state enters where its group is: from a walk to a crouched walk the foot
  that was in front stays in front;
- validation (names, test types, circles, what is not connected) happens at load
  time: with errors the previous version stays, and the errors reach the
  editor (Output Log, Animation panel, graph editor). A node that gives nothing to the
  output can be half done.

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
animator.set_entity("threat", Some(guard)); // or set_point("threat", place), or None
runtime.curve("left_foot");                 // AnimatorRuntime: a curve of the clips that play
```

- `Animator` goes on the character entity. The glTF model (with the
  `AnimationPlayer` that Bevy puts on the armature root) can be that entity
  itself or a descendant. The graph is compiled once and shared.
- **Root motion.** The `root_bone` loses the horizontal displacement and the
  rotation around Z in the pose (always: clips stay in place). Clips with
  `root_motion: true` give a displacement, as much as they count on that bone (from
  the bone track sampled at 60 Hz, with the full turns of loops) that, with
  `RootMotionMode::Apply`, goes:
  - to the `CharacterInput` of the first character controller from the
    entity upwards, as a velocity mixed with the one the game wants,
    according to the weight of the clips with root motion (during a roll the
    clip drives, on exit the game takes over again). The rotation goes there too, as
    a speed (`RootMotion::turning`): the controller turns at its steps, and is drawn between them;
  - otherwise to the entity's `Transform`.

  `AnimatorRuntime::root_velocity` gives the applied velocity.
- **Events.** The `events` of clips fire when the time crosses them, from the
  heaviest clip of each state or node (in blend spaces just one: no double steps) if
  the state is the current one or weighs at least half. They arrive as an
  `AnimNotify { entity, name, clip, sound, position }` message and as an
  event on the entity (observer). With `sound`, the runtime plays the audio
  clip from Content at the character's position (SFX bus).
- **Look-at, two-bone IK, feet on the ground** are nodes of the graph (`correct.rs`):
  they work on the pose, in the order of the wires, before it is written on the bones. A
  layer that comes after an IK covers it, one that comes before is corrected. The chain of
  the IK is solved with the law of cosines: lengths preserved, a target out of reach is
  reached in a straight line. For the feet see below.
- **Retarget** (`retarget: true` on the clip): bones recognized by name
  (another engine, Mixamo, Rigify, Unity), chains of different length matched in
  proportion, body axes aligned, rest directions of limbs corrected (A-pose
  versus T-pose), pelvis scaled with the heights and horizontal displacement
  passed to the root bone (root motion also for clips that do not have it), and with
  root motion the turning too, without the sway of the steps.
  It is computed at load time, at 60 samples per second.
- **Hot reload.** The `.oxanim` is an `AssetServer` asset: saved by the
  editor (or by another program, through the editor's watcher), the game
  rereads it, recompiles and reconnects the entities, restarting from the
  states with the same name. Parameters stay. A reimported glTF also
  recompiles the graphs that use it.
- **Scenes and hot-restart.** `Animator` is `Reflect`: it is in scenes, in the
  inspector and in hot-restart snapshots, with its parameters. The internal state (`AnimatorRuntime`) is rebuilt.

### Characters that animate themselves

`CharacterAnimation` (`locomotion.rs`) drives the `Animator` of a character with how it really moves, whoever steers it: a player, the game, a path. The state machine gets `speed` (over the ground, m/s), `rate` (1, and more when the character is faster than `fastest_clip`, so that the feet do not slide), `grounded`, and the trigger `jump` when it leaves the ground upwards. The engine Actor **Character** and the players have it (see [actors.md](actors.md)); while the level is edited it does nothing, so the values of the `Animator` stay those of the level.

### Feet on the ground

Clips are made on a flat floor: the plane of the model origin (the parent of
the root bone). The `FootIk` node measures, under each animated foot, how far the real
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
  where the pose already bends it (towards `forward` as the leg gets straight): on a
  plane the leg stays as it is animated;
- the foot turns towards the ground normal, within `max_foot_angle`;
- height differences, normals and weight are smoothed over `smoothing`
  seconds;
- a foot that stands still in the clips that play (found when they are loaded: slow and low)
  stays where it is in the world until the pose is farther than `hold`, 15 cm, then goes
  back to it. What slides is the pose, when clips are mixed or the character does not go at
  their speed; `hold: 0` leaves it so. A layer that does not move the legs does not count,
  and a floor that moves takes the held foot along (not where it turns: the body does not
  turn with it either). Who goes at a very different speed from its clips has no foot to
  hold: on the spot in the preview, taken away by something. In the air (the first `CharacterState` from the entity upwards is
  not `grounded`) the weight goes to zero.

Rays ignore the animated entity, its ancestors (the capsule) and sensors;
`ground_layers` limits the ground to certain layers. The default bones are
those of the mannequin (`pelvis`, `thigh_l`/`calf_l`/`foot_l`, `_r`); the editor finds
those of Mixamo by itself when it adds the node. Without the `physics` feature of the
crate there is no ground, and the feet stay as they are animated.

### Frame order and threads

In `PostUpdate`:

| set | systems | thread |
|---|---|---|
| `AnimationControlSystems::Drive` | graph requests, loading and compilation, connection to models | main (clips in parallel) |
| | transitions, weights, times, events, root motion | `par_iter_mut`, one entity per task |
| `AnimationControlSystems::Post` (before propagation) | root motion applied | main (writes controller and transform) |
| | poses: sampling, blending, IK, look-at, feet (raycasts included), written on the bones | `par_iter_mut`, one entity per task (each skeleton belongs to one entity only) |
| | events | main |

## BRP

Constants and types in `oxide_protocol::animation`.

| method | parameters | response |
|---|---|---|
| `oxide.animation.list` | — | animated entities: name, graph, current state per state machine, error |
| `oxide.animation.inspect` | `{entity}` | `AnimatorState`: parameters, state machines (state, time, weight, outgoing states, last transition, clips), how much each node counts, curves, latest events, root motion velocity |
| `oxide.animation.set_param` | `{entity, name, value}` | |
| `oxide.animation.graph` | `{path}` (`.oxanim` or glTF) | definition, errors, clips (duration, loop, root motion and distance, retarget, events, memory), model bones |
| `oxide.animation.save_graph` | `{path, graph}` | writes the RON in Content and reloads it right away |
| `oxide.animation.try_graph` | `{path, graph}` | plays a definition without writing it (the draft of the editor); `graph: null` goes back to the file |
| `oxide.animation.preview.open` | `{graph}` or `{model}`, `size?` | opens the preview studio (`size` in pixels) |
| `oxide.animation.preview.set` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, restart?, size?, show?, bone?` | `show`: `mesh`, `skeleton`, `bone_names`, `root_motion`; `bone`: the highlighted bone |
| `oxide.animation.preview.frame` | — | where to read the latest image, time and duration, state |
| `oxide.animation.preview.close` | — | |

**Preview.** The studio sits 5 km below the level, on render layer 29,
which only its camera sees: model, floor, a directional light and a point
light. The camera renders to an image (`RenderTarget::Image`) as big as the
panel in physical pixels, and the GPU readback brings every frame of the game to the CPU
(up to 144 per second, several on their way at once) and to the editor in shared memory, without
compression (`oxide_protocol::shared_image`), together with the camera that took it. The panel
looks for a new one at every frame of its window (`live_picture.rs` in the editor), with no request
to the game. The orbit goes the other way through the same memory (`SharedHand`) and the game
reads it at its next frame: a request for each move of the mouse would be late, and two of
them could arrive in the wrong order. BRP says what plays, 15 times per second; when nobody asks any more,
the camera turns off. `animation.preview` answers with the `pace` of the images on the screen. The game draws the bones with gizmos
(`bone_view.rs`), so they are in the same frame as the mesh. The studio is
`EditorOnly` and the model parts are `AssetPart`: no Outliner, no saved
scenes. It animates with real time: it also works with the simulation
paused. The runtime keeps the camera out of the scene's rendering settings,
sky and GI.

## Editor

**Animation editor.** Double-click on an `.oxanim`, or on a glTF that
contains clips, in the Content Browser: a document opens (a tab at the top,
like the other asset editors).

- **Graph** (`anim_canvas.rs`), on the node canvas shared with the Materia Editor and
  the procedural graphs. Right-click adds a node, a wire dropped on nothing offers the
  nodes that fit, a double click goes into a state machine, a state or a blend space;
  the trail above (and Backspace) goes back. In a **state machine** the states are
  boxes and the transitions arrows, green when they have just fired, violet if they are
  inertial; a transition is drawn from the dot of a state to another. In a
  **blend space** the clips are points to drag, and dragging elsewhere moves the
  parameters to try the blend.
  While the animation plays the graph shows how much each node counts, the current
  state, the ones that go away and the clips of the blend. The menu above chooses whose
  values they are: the preview's, or those of a character of the level during Play.
- **Inspector** (`anim_inspector.rs`): the properties of what is chosen, in the graph or
  in the tables; events and curves of a clip chosen in Clips. Nothing chosen: the
  parameters.
- **State Machine** (tab next to Graph): the same file as tables. The
  parameters with their live controls (a slider for `Float`s, with the scale
  taken from the blend spaces; a switch for `Bool`s; "Fire" for `Trigger`s; a few
  places around the character for `Target`s), the state machines with their weight, the
  states, the transitions in the order they are tried.
- **Preview**: the animated model, rendered by the game in the preview studio
  and shown as an image. Dragging with the left button orbits around the
  character, the wheel moves closer. Below, the timeline: Play/Pause,
  Restart, Loop, the time bar (dragging it goes to a moment and the preview
  stops), the time and the current clip. The **Show** menu turns on mesh, skeleton
  (always above the mesh), bone names and the root motion path.
- **Skeleton** (tab next to Clips): the bone tree. The chosen bone is
  highlighted in the preview. For entities in the scene there is
  **Show › Skeletons** in the viewport, and **Show › Motion Paths** for motion matching.
- **Clips**: the clips with duration and notes (loop, root motion with the
  meters covered in one cycle, retarget, number of events). One click plays
  a clip alone. "Whole Graph" goes back to the graph. **+ Clips** chooses a file of the
  Content (or drop it on the list) and adds all its animations that the graph does not have
  yet, in one step to undo. If the file has another skeleton the new clips have Retarget on,
  and Root motion too when the graph has a root bone; Loop is on for those that end in the pose
  they start from. All can be changed in the Inspector. Clips with a name that says nothing
  ("mixamo.com", "Take 001") take the one of the file.
  **Delete**, there or on the keyboard, takes a clip out of the graph, unless a node, a state
  or a motion set uses it, or a node reads a curve that only it has: then it says which. For a glTF,
  "+ Create Animation Graph" writes next to it an `.oxanim` with one clip per
  state.

Changes are the document's draft, as for shaders and effects: ● on the tab, Save /
Revert, a question on close. The game plays the draft at once, in the preview and in the
level, as long as it has no errors (`oxide.animation.try_graph`); Revert goes back to the
file. Save writes the RON in Content (the file's comments are not kept).

The layout of these documents stays the default one (it is not remembered per
type, so as not to carry the animation panels over to glTFs without clips).

**Animation panel** (tab next to Details, Window › Animation): the selected
entity if it has an `Animator`, otherwise the list of animated entities (one
click selects it). It shows the graph (Open opens the editor), state, root
motion, parameters editable live, state machines with the current state, outgoing
states and clips with weight and time, curves, and the latest events. The Outliner
has an icon for animated entities.

**Control API**, for the CLI and agents:

| method | parameters |
|---|---|
| `animation.list` | — |
| `animation.inspect` | `{entity}` |
| `animation.set_param` | `{entity, name, value}`; a `Target` takes `[x, y, z]`, `{"entity": id}` or `null` |
| `animation.graph` | `{path}` |
| `animation.save_graph` | `{path, graph}`: the whole definition |
| `animation.edit` | `{path, edits: [{op, place, …}], then?}`: single edits, as the editor makes them. `{"op": "add_clips", "file": "movement/walks.glb"}` adds the animations of a file that the graph does not have, as **+ Clips** (`retarget` and `root_motion`, `true` or `false`, if the choice of the editor is not the right one) |
| `animation.open` | `{path, place?, select?, watch?}`: opens the animation editor, on a state machine, the graph of a state or a blend space |
| `animation.preview` | `clip?, playing?, looping?, time?, speed?, params?, orbit?, in_place?, steer?, restart?`: drives the preview and answers with its state (no image) |
| `panel.show` | `"animation"` |

```powershell
oxide editor animation.open path=characters/mannequin/player.oxanim place=Body --port 17831
```

```powershell
oxide editor animation.edit '{"path": "characters/mannequin/player.oxanim", "edits": [{"op": "set", "place": "Body", "transition": 2, "value": {"blend": "Inertial"}}], "then": "save"}' --port 17831
```

```powershell
oxide editor animation.preview '{"clip": "jog", "time": 0.3}' --port 17831
```

## Checks

Tests: `cargo test -p oxide_animation` (poses, clips compressed and read back, groups,
curves, inertialization, nodes in their order, graphs inside states, saved poses,
retarget, blend spaces, corrections, and the real systems with Bevy's app: root motion,
events, masks, feet on a step, targets that come from the game), `cargo test -p oxide_protocol`
(the format, its mistakes, and the `.oxanim` files of the repository), `cargo test -p
oxide_editor` (the edits, the drawing of graphs and state machines, the control API).

Cost and poses: `cargo run -p oxide_animation --example anim_bench`; `--dump` and
`--compare` say how far the bones of a version are from those of another over the same
scene.

Live in the editor, on 2026-12-31 (own control port):

| test | result |
|---|---|
| Animation editor on `player.oxanim` | nodes, states and blend space drawn, with the weights, the current state and the clips that count (`docs/animation/graph-editor.webp`, `state-machine.webp`, `blend-space.webp`) |
| `animation.edit`: an IK added and connected, a state turned into a graph with a layer, a circle | the preview plays the draft at once, the circle is refused with its reason, Revert goes back to the file |
| Gameplay Demo in Play, the graph watching the player | states, transitions and parameters of the player; after it dies the one with the same name is followed |
| Third Person template, player standing on the 20° ramp and across a step of 50 cm | both feet are planted, the knee uphill is bent, the pelvis is lower (`docs/animation/feet-ramp-step.webp`) |
| Third Person template, player near the Stroller | its head turns to the player: 113° for 110° asked, with the body at 52° |

Before (2026-12): retarget of an RGBMocap clip onto the Mannequin, IK of a hand on a
sphere, look-at between two characters (`docs/animation/animtest-mocap-ik-lookat.png`).

## What is missing

- Morph targets are played from the clips of a glTF; there is no curve that drives one.
- Characters far away are updated as often as near ones.
- Blend profiles: a transition takes the same time on every bone.
