# Physics

Oxide's physics lives in the `crates/oxide_physics` crate. The engine underneath is
**Rapier** (`bevy_rapier3d` 0.37, `rapier3d` 0.36), chosen with the benchmark
below. The game does not use Rapier types. It uses the components, the `SystemParam`
and the character controller of `oxide_physics`. This way the engine can be swapped
without touching the games or the saved scenes.

`OxidePlugins` adds `OxidePhysicsPlugin` on its own through the `physics` feature
of `oxide_runtime`, which is on by default. A game without physics turns it
off with `default-features = false`.

## The choice: Rapier or Avian

On crates.io, in December 2026, both support Bevy 0.20:

| crate | version | Bevy |
|---|---|---|
| `avian3d` | 0.8.0 (20/10/2026) | `^0.20` |
| `bevy_rapier3d` | 0.37.0 (10/10/2026) | `^0.20` (with `rapier3d` 0.36.1) |

The measurements were taken with the parallel features on:

- Rapier: `parallel` and `simd8`. `simd-stable` no longer exists since Rapier
  0.2x: `simd8` replaces it.
- Avian: `parallel`, which turns on `bevy/multi_threaded` and `parry3d/parallel`.

### The benchmark

The code is in `crates/oxide_physics/examples/` (`bench_rapier.rs`,
`bench_avian.rs` and the shared part in `bench_common/`). The two binaries
build the same scenes with the same positions. To repeat everything:

```powershell
pwsh crates/oxide_physics/bench.ps1 -Threads "1,4,16,32"
```

Or a single measurement:

```powershell
cargo run --release -p oxide_physics --example bench_rapier -- --scene pile --threads 4
```

How it works:

- **App**: `MinimalPlugins` with no window. Time advances by 1/60 s on every
  `update` and physics runs in the fixed schedule, so one `update` is one
  step. Before the measurement there are 30 warm-up steps.
- **`pile` scene**: 4000 dynamic bodies (half boxes, half spheres) fall into a
  tub and pile up, for 600 steps (10 s simulated). The whole history is
  measured: fall, impacts, the pile settling.
- **`queries` scene**: 20,000 static colliders (boxes and spheres) in a 3D grid.
  On every step there are 10,000 raycasts, 2000 shape casts (sphere) and 2000
  overlap queries (box). The queries are split into chunks on the `ComputeTaskPool` with
  `par_chunk_map`, as a game can do with `PhysicsQuery`. Both
  engines find the same 14,819 contacts: the scenes are identical.
- **Threads**: Bevy's compute pool gets exactly N threads, and so does
  the global rayon pool (used by Rapier and parry). Note:
  `TaskPoolOptions::with_num_threads(n)` splits n between the IO, async and
  compute pools, so it does not suit this measurement.
- **Cores used**: the process CPU time divided by the wall time. It tells
  how many cores really worked. The rayon threads spin for
  a moment before sleeping, so the value is a bit optimistic.
- **Repetitions**: each combination runs 2 times and the fastest is kept,
  because machine noise can only slow things down. The script waits until
  no compilations are running.

Machine: AMD Ryzen 9 5950X (16 cores, 32 threads), Windows 11, Rust 1.100.1,
`release` profile.

### Results

`ms/step` is the average over all steps. `steps/s` is 1000 / average, that is the
"FPS" of an app that did only physics.

| engine | scene | bodies | threads | ms/step (mean) | median | p95 | steps/s | query ms | cores used | notes |
|---|---|---|---|---|---|---|---|---|---|---|
| avian | pile | 4000 | 1 | 44.656 | 45.154 | 56.983 | 22 | - | 0.97 | substeps 6 |
| avian | pile | 4000 | 4 | 26.655 | 27.040 | 34.944 | 38 | - | 2.19 | substeps 6 |
| avian | pile | 4000 | 16 | 21.478 | 21.349 | 28.139 | 47 | - | 3.29 | substeps 6 |
| avian | pile | 4000 | 32 | 21.842 | 21.586 | 28.756 | 46 | - | 3.79 | substeps 6 |
| **rapier** | pile | 4000 | 1 | **23.500** | 23.923 | 28.189 | 43 | - | 1.00 | solver iterations 4 |
| **rapier** | pile | 4000 | 4 | **8.042** | 8.170 | 9.856 | 124 | - | 3.01 | solver iterations 4 |
| **rapier** | pile | 4000 | 16 | **6.520** | 6.009 | 10.207 | 153 | - | 8.95 | solver iterations 4 |
| rapier | pile | 4000 | 32 | 7.399 | 7.207 | 9.398 | 135 | - | 16.64 | solver iterations 4 |
| avian | queries | 20000 | 1 | 23.690 | 23.607 | 28.562 | 42 | 22.109 | 0.95 | substeps 6 |
| avian | queries | 20000 | 4 | 6.022 | 5.973 | 6.619 | 166 | 4.848 | 3.26 | substeps 6 |
| avian | queries | 20000 | 16 | 2.816 | 2.794 | 3.154 | 355 | 1.762 | 7.49 | substeps 6 |
| avian | queries | 20000 | 32 | 2.575 | 2.558 | 2.899 | 388 | 1.520 | 7.75 | substeps 6 |
| rapier | queries | 20000 | 1 | 28.366 | 28.111 | 33.466 | 35 | 23.538 | 0.96 | solver iterations 4 |
| rapier | queries | 20000 | 4 | 10.139 | 9.954 | 11.560 | 99 | 5.549 | 2.61 | solver iterations 4 |
| rapier | queries | 20000 | 16 | 6.216 | 6.227 | 7.031 | 161 | 1.979 | 4.77 | solver iterations 4 |
| rapier | queries | 20000 | 32 | 5.968 | 5.930 | 6.653 | 168 | 1.695 | 4.65 | solver iterations 4 |

Parity check (`bench.ps1 -Engines avian -Scenes pile -Extra "--substeps 4"`): the defaults of the two engines are different (Avian 6 substeps,
Rapier 4 solver iterations). With Avian at 4 substeps (`--substeps 4`) the
`pile` scene takes 46.8 ms at 1 thread and 22.8 ms at 16 threads. Nothing changes: Avian's
time is not in the solver.

### Reading the numbers

- **Simulation (pile)**: Rapier wins by a wide margin. It is 1.9 times faster at one
  thread and 3.3 times at 16. Above all it scales: it reaches ~9 useful cores, while
  Avian stops at ~3.5 and gains nothing from 16 to 32 threads. Rapier's p95
  at 16 threads (10 ms) is below Avian's average at any number of
  threads.
- **Queries (queries)**: the queries themselves cost the same (22.1 against 23.5 ms at one
  thread, 1.5 against 1.7 ms at 32) and scale the same. Avian wins on the step time
  of the scene: with 20,000 resting static colliders, bevy_rapier spends 3-4 ms per
  step synchronizing the entities (transform propagation and change checks
  on all of them), Avian about 1 ms.
- **SMT**: with Rapier 32 threads do worse than 16 (7.4 against 6.5 ms) and
  burn twice the CPU. That is why `oxide_physics` gives the rayon pool
  one thread per physical core (see below).

### The choice: Rapier

In a game the cost that breaks the frame is the simulation: bodies
falling, colliding, piling up. There Rapier is 2-3 times faster and is the only
one of the two that really uses a 16-core CPU. On queries the two are equal.
Rapier's drawback is a fixed cost per static collider in the ECS
synchronization: about 0.2 µs each per step, that is 3-4 ms with 20,000
separate colliders. It matters only in levels made of tens of thousands of
separate static colliders. For level geometry a single trimesh collider
(`Collider::TrimeshFromMesh`) is the better choice anyway, and then the cost
disappears. Against Avian two things remain: the integration with the ECS is less
natural and the types come from an external crate. `oxide_physics` covers both.

## Multithreading

- **Rapier**: with the `parallel` feature the solver and the collision phase
  run on the global rayon pool. `OxidePhysicsPlugin` configures it with one
  thread per physical core, estimated as half the logical processors from 8
  units up: 16 threads on the 5950X, the best measurement. `RAYON_NUM_THREADS`
  sets it by hand. `simd8` uses the wide SIMD vectors in the solver.
- **Bevy**: `oxide_runtime` sets `TaskPoolPlugin` with
  `oxide_physics::task_pool_options()`. IO and async compute take at most 2
  threads each, instead of the default 4, and the compute pool from 4 to 6: a
  quarter of the logical processors. That is the pool that runs systems in
  parallel, `par_iter`s and the queries split with `par_chunk_map`. Bevy splits
  a `par_iter` in as many pieces as there are threads, and the work of a frame is
  thousands of pieces of a few microseconds: with 28 threads they spent more time
  waking each other than working (110 fps against 117 in a game of 3 200 meshes on
  the 5950X). With fewer than 8 logical processors Bevy's own split stays.
- **Check**: the "cores used" column above. With Rapier at 16 threads ~9 cores
  work; the parallel queries on `PhysicsQuery` use ~5-8.

## API in brief

```rust
use bevy::prelude::*;
use oxide_runtime::physics::*; // or oxide_physics::*

fn setup(mut commands: Commands) {
    // Static: floors, walls.
    commands.spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::new(20.0, 20.0, 0.2) },
        Transform::from_xyz(0.0, 0.0, -0.1),
    ));
    // Dynamic, with mass, material and readable/writable velocity.
    commands.spawn((
        RigidBody::Dynamic,
        Collider::Sphere { radius: 0.4 },
        Mass(4.0),
        PhysicsMaterial { friction: 0.4, restitution: 0.4 },
        Damping { linear: 0.1, angular: 0.1, gravity_scale: 1.0 },
        Velocity::default(),
        Transform::from_xyz(0.0, 0.0, 3.0),
    ));
    // Sensor: does not block, sends TriggerEntered/TriggerExited.
    commands.spawn((
        RigidBody::Static,
        Collider::Cuboid { size: Vec3::splat(2.0) },
        Sensor,
        CollisionLayers::new(0b10, u32::MAX),
        Transform::default(),
    ));
}
```

### Components

The components are `Reflect`: they show up in the inspector and are saved in scenes.

| component | what it does |
|---|---|
| `RigidBody` | `Dynamic`, `Static` or `Kinematic`. A kinematic body moves with the `Transform`, written in `FixedUpdate` (interpolated on screen) or in `Update` (shown where it is put). |
| `Collider` | `Cuboid { size }`, `Sphere { radius }`, `Capsule { radius, height }`, `Cylinder { radius, height }` (Z axis, full measures), `ConvexFromMesh` and `TrimeshFromMesh` (from the entity's `Mesh3d`). The `Transform` scale applies. |
| `PhysicsMaterial` | `friction`, `restitution`. |
| `Mass(kg)` | Mass of the collider. Without it, the mass comes from the volume. |
| `Damping` | `linear`, `angular`, `gravity_scale`. |
| `Sensor` | Trigger: does not block. Events arrive as `TriggerEntered { sensor, other }` and `TriggerExited` messages. |
| `CollisionLayers` | 32-bit `memberships` and `filters`. Two colliders touch if each belongs to a layer that the other filters in. Characters follow it too. |
| `Velocity` | `linear`, `angular`. Reports the velocity after every step; when the game writes it, it takes effect from the next step. |
| `Forces` | Forces and impulses of the game, for one step: `add_force_at(force, point)`, `add_impulse`, `add_torque`… After every step it reports the mass, the centre of mass and the velocity of any point of the body (`velocity_at`). |
| `NoCollision` | The model of this entity brings no collision of its own (see below). |

The physics step is the `PhysicsSystems` set in `FixedUpdate`. Fixed-step
gameplay that moves bodies goes `.before(PhysicsSystems)`, and whatever reads the results goes
`.after(PhysicsSystems)`: a `Velocity` written before the set moves the body in that very step. The
global settings are in the `PhysicsSettings` resource: `gravity`, `solver_iterations`, `debug_draw`.

`CollisionLayers` holds for characters too: a `CharacterController` walks through what its layers
leave out (its own shots, the pieces of what it broke), and follows the component when it changes
or goes away during the game.

A body can hang from a parent that is turned and scaled. The published `bevy_rapier3d` wrote it in
the wrong place, so the engine uses a corrected copy (`third_party/bevy_rapier3d/OXIDE.md`), through
the `[patch.crates-io]` of the project's `Cargo.toml`.

### Collision of imported models

A model (glTF, GLB, FBX) can carry its own collision. The import writes it in
`<model>.collision` (`oxide_project::collision`, made by
`oxide_import::collision`), and every instance of the model in a level gets it:
nothing to add by hand.

**Where the shapes come from** (`gltf.collision.mode` in the asset registry):

| mode | shapes |
|---|---|
| `auto` | those drawn in the file; without any, what suits the model (below) |
| `file` | only those drawn in the file |
| `box`, `sphere`, `capsule` | one around the model |
| `hull` | one convex hull |
| `hulls` | convex decomposition (V-HACD of parry, the library under Rapier), at most `max_hulls` pieces (16; up to 128) |
| `mesh` | the triangles of the model ("complex as simple"), for what stays still |
| `none` | nothing |

**Shapes drawn in the file**: nodes with the usual prefixes, any case. `UCX_`
is a convex hull, `UBX_` a box, `USP_` a sphere, `UCP_` a capsule; what follows
the prefix is free (`UCX_Crate_01`). They work the same in glTF, FBX and in what
the Blender add-on sends, they are taken out of the converted model and never
drawn.

**The default.** A model that is new to the project gets `auto`; one that was
already in the registry without a mode counts as `file`, so the models of
existing projects and templates did not gain any collider. Without shapes in
the file, `auto` gives:

- nothing to a skinned model: a character has its controller;
- the exact triangles to a model longer than 4 m: a building or a piece of the
  level, where a hull would close doors and rooms;
- to the others a box or a sphere if the model is nearly one, else convex
  pieces, merged as long as they follow the shape;
- nothing to parts with a cut-out or transparent material: leaves and glass do
  not stop anyone.

**Which entity collides.** The level wins: an entity with its own `Collider`,
with a `CharacterController` or with `NoCollision` gets nothing from the model,
and neither does a model that hangs from a moving body that already has a
collider (the look of a player or of a car). Without a `RigidBody` the model is
still; with `RigidBody::Dynamic` its pieces weigh by their volume and triangles
are replaced by their convex hull, since a moving body cannot be made of
triangles. The scale of the entity applies. `Sensor`, `CollisionLayers`,
`PhysicsMaterial` and `Mass` on the entity hold for all its pieces; queries and
triggers answer with the entity of the model, once.

The navigation mesh sees the collision of still models. The first physics steps
wait for the collision of the still models of the level, so nothing falls
through a floor that is loading.

**Editing it.** *Collision* in Import Settings (and in Details of the model's
document): the mode, the most pieces, the list of the shapes with *Remove*, *Add
Box / Sphere / Capsule*, *Regenerate* (makes the shapes again: the removed ones
come back, the added ones stay). The choices are import settings: a reimport of
the file keeps them. The **Collision** button of the model view draws the shapes
over the model; in the level it is Show > Colliders (a model with animations
opens in the animation editor, which does not draw them: use the level). From the control API:

```powershell
oxide editor mesh.collision.get path=props/crate.glb
oxide editor mesh.collision.set path=props/crate.glb collision=hulls max_hulls=8
oxide editor mesh.collision.add path=props/crate.glb shape=box position=[0,0,1] size=[1,1,2]
oxide editor mesh.collision.remove path=props/crate.glb name=Hull
oxide editor mesh.collision.regenerate path=props/crate.glb
oxide editor mesh.collision.view path=props/crate.glb show=true
```

### Queries

`PhysicsQuery` is a read-only `SystemParam` and can be used from several
threads:

```rust
fn aim(query: PhysicsQuery, player: Single<(Entity, &Transform), With<Player>>) {
    let (me, at) = *player;
    let filter = QueryFilter::excluding([me]);
    if let Some(hit) = query.raycast(at.translation, at.forward(), 50.0, &filter) {
        info!("hit {:?} at {} m", hit.entity, hit.distance);
    }
    let _ = query.shape_cast(&Collider::Sphere { radius: 0.3 }, at.translation, Quat::IDENTITY, Dir3::NEG_Y, 2.0, &filter);
    let _ = query.overlap(&Collider::Sphere { radius: 3.0 }, at.translation, Quat::IDENTITY, &filter);
}
```

Methods: `raycast`, `raycast_all`, `shape_cast`, `overlap` and `point`.
`QueryFilter` has `layers`, `exclude`, `exclude_sensors`, `exclude_dynamic` and
`exclude_kinematic`; `only_still()` is the last three together.

Who measures the world once and keeps the result (the bed under the water) reads the
message `StillChanged`: the part of the ground, in world X and Y, over which a collider that
stands still came, went or changed. It arrives when rays already see the change, also while
the game is stopped. What moves (dynamic and kinematic bodies, characters, what hangs from
them) and sensors do not count: `StillBodies::stands_still` tells which.

A `RigidBody` can be added after the colliders: it takes those of its entity and of the
entities below it that have no body of their own.

### Character controller

```rust
commands.spawn((
    CharacterController { max_slope_degrees: 45.0, step_height: 0.3, ..default() },
    Collider::Capsule { radius: 0.4, height: 1.8 }, // optional: it is the default
    Transform::from_xyz(0.0, 0.0, 0.9),
));

fn drive(mut q: Query<(&mut CharacterInput, &CharacterState)>) {
    for (mut input, state) in &mut q {
        input.velocity = Vec3::new(3.0, 0.0, 0.0); // horizontal, m/s
        if state.grounded { input.jump_speed = 6.0; }
    }
}
```

It is a kinematic controller (move-and-slide). It climbs slopes up to
`max_slope_degrees` and slides down steeper ones. It climbs steps up to `step_height`.
It stays snapped to the ground going downhill within `snap_distance`. It applies gravity
and jumping. It pushes dynamic bodies with a "mass" `push_mass` (80 kg by
default). `CharacterState` reports whether it is grounded, the ground normal and the
effective velocity. Underneath is Rapier's `KinematicCharacterController`.
Characters are not interpolated: with interpolation on in the
full app (after `App::finish`) the controller lost about 40% of the
movement (6 m/s became ~3.7). Found and measured by the gameplay
framework; the exact cause between bevy_rapier and interpolation is still to be understood.

Moving floors carry the characters: `StandingOn` (on every character) names what is under the feet, and the
character moves and turns with it before its own step. Kinematic floors are held still for the time of Rapier's
controller, which would otherwise add their speed a second time. The velocity in `CharacterState` is the character's own,
without the floor's. A `Sensor` notices characters and other kinematic bodies too, so a walking character sets
off a volume.

### Moving a body

A `Transform` written by the game moves the body there, and the body keeps the speed it had. Before every step `Forces`
follows: the centre of mass goes along with the body, and so does a `Velocity` the game wrote. The `GlobalTransform` of the
body and of what hangs from it is brought up to date then too, so a point on a wheel comes out the same from either.

A game may also write the `Transform` inside `FixedUpdate`, before `PhysicsSystems`. The forces of that step act about the
new centre of mass, so reckon their points from the `Transform`. But `center_of_mass()`, `velocity_at()` and the
`GlobalTransform` are of the old place until the next step, and a suspension that damps with them would throw the body away.
When systems ask for them later in the same step, put `follow_moved_bodies` in between:

```rust
app.add_systems(FixedUpdate, (teleport, follow_moved_bodies, suspension).chain().before(PhysicsSystems));
```

To put a body back (a new game, a respawn, a car on its wheels again) there is `place_body`, which takes a place of the
world whatever the body hangs from:

```rust
commands.entity(car).place_body(start.translation, start.rotation);
```

The body is there as if it had always been: at rest, without the forces added in this step, and not drawn on its way from
where it was. It goes for every kind of `RigidBody` and for characters, and the scale stays as it is. With the `World` at
hand it is `physics::place_body(world, car, position, rotation)`. In Tarsia:

```
Physics.place(car, position, rotation)   // the rotation can be left out: it stays as it is
```

A script asks for it: the body is there from the next step.

### Fixed step and interpolation

Physics runs in Bevy's `FixedUpdate`, 64 Hz by default. Rapier's step
follows `Time<Fixed>` even if the game changes it. Dynamic and kinematic bodies
have the `bevy_transform_interpolation` interpolation between the last two
steps, so rendering at a free frame rate is smooth. A `Transform`
changed in `Update` is a teleport: it is not interpolated. This holds for
characters too: the controller restarts from the new position instead of bringing them back to
where they were (new game, respawn, loading a save).

Watch out in tests: `App::update` alone does not call `App::finish`, and
interpolation completes there. To reproduce the real game, call
`app.finish(); app.cleanup();` before the first `update`.

### Scenes and hot-restart

Only our components are saved. The engine's internal components (type paths
in `oxide_physics::ENGINE_TYPE_PREFIXES`: `bevy_rapier3d::`, `rapier3d::`,
`parry3d::`, `bevy_transform_interpolation::`) stay out of scenes and
out of the hot-restart snapshot, because they are rebuilt from ours.

## Editor

- **Pause**: the editor stops virtual time (`oxide.simulation.set`), so
  `FixedUpdate` and physics do not run. Physics is also stopped at startup in the editor,
  until you press Play.
  While time is stopped no physics step runs, not even one without movement: the
  colliders are only shown where the level puts them, so picking and ray casts
  follow what you edit.
- **Stop**: velocities go to zero, every body wakes up and the interpolation
  forgets where it was, so each Play starts from rest.
- **Debug draw**: draws the collider outlines in the viewport (with Bevy's
  gizmos). BRP method:

  | method | parameters | response |
  |---|---|---|
  | `oxide.physics.debug_draw` | `{"enabled": bool}`, or no parameter to toggle it | `{"enabled": bool}`, the current state |

  The constant is `oxide_protocol::methods::PHYSICS_DEBUG_DRAW` and the parameters
  are in `oxide_protocol::PhysicsDebugDraw`. In a game without physics the
  method does not exist: BRP answers "method not found". The button and the control
  command in the editor are added by the editor session. Meanwhile it is
  called like this:

  ```powershell
  oxide editor game.brp '{"method": "oxide.physics.debug_draw", "params": {"enabled": true}}'
  ```

  It goes through the `game.brp` control method, the raw BRP call to the
  game.

  Known limit: Rapier creates its colliders in the first fixed step. A game
  started from the editor starts paused, so until the first Play the debug draw
  has nothing to draw. After that, even when paused, it shows the state of the
  last step.
- **Inspector**: all the components above, plus `PhysicsSettings` (resource) and the
  character controller state. Rapier's components are also visible: they are
  internal details, not to be edited.

## Test: `games/gameplay_demo`

In the demo game the character uses `CharacterController`. Floor, walls,
pillars, a 25 cm step and a 15° ramp are static colliders. Three
crates and a ball are dynamic: they are pushed by walking into them and return to
their place on every new game (`Pushable`). Enemies still follow their simple
rules. The game's tests run with the real physics (`MinimalPlugins`
plus `OxidePhysicsPlugin`) and also cover the step and pushing a crate.

Check in the editor (own control port, `oxide editor launch --game
target/debug/gameplay_demo.exe`):

- `entity.components` on "Crate 1" shows our `RigidBody`, `Collider`,
  `Mass` and `PhysicsMaterial` next to the translated Rapier components. When
  paused `ReadMassProperties` stays at zero: no physics step.
- `oxide.physics.debug_draw` answers `{"enabled": true}`. After Play the collider
  outlines appear in the viewport (`editor.screenshot
  window=viewport`).
- With `ScriptedInput` the character walks toward the crate and pushes it from
  (2, 2) to (2.9, 3.0), staying on the ground (y = 0.51, that is the 1 cm offset).
