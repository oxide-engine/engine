# Gameplay framework

The `crates/oxide_gameplay` crate contains the pieces that almost every game rewrites:

- remappable input actions;
- game states and match rules;
- saves;
- navmesh and paths;
- behavior trees and state machines.

`oxide_runtime` adds it by itself with the `gameplay` feature, on by default. The feature requires `physics`, because the navmesh is built from colliders. You reach the crate as `oxide_runtime::gameplay`:

```rust
use oxide_runtime::gameplay::prelude::*;
```

All the framework state lives in `Reflect` components and resources. So it:

- can be seen and edited in the editor's inspector;
- ends up in saves;
- survives the `oxide-dev` hot-restart;
- can be read and written via BRP.

The example game is `games/gameplay_demo`. It uses every part of the framework; see the last section.

## The choices: existing crates or our own

We evaluated the crates for Bevy 0.20 on crates.io (December 2026).

| need | candidates | status for Bevy 0.20 | choice |
|---|---|---|---|
| input | `bevy_enhanced_input` 0.27.2, `leafwing-input-manager` 0.22.0 | both support Bevy `^0.20` | our own |
| navmesh | `oxidized_navigation` 0.12, `vleue_navigator` 0.17 (+ `polyanya`), `bevy_landmass` 0.13 | `oxidized_navigation` is stuck on Bevy 0.15 and bevy_rapier 0.28; `vleue_navigator` generates the navmesh only from Avian colliders; `landmass` does not generate navmeshes | our own |
| behavior tree | `bevy_behave` 0.5, `big-brain` 0.22 (utility AI), `beet` 0.0.9-rc | `bevy_behave` is on Bevy 0.18, `big-brain` on 0.15, `beet` is a release candidate | our own |

### Input

Both input crates work. Why we do not use them:

- **Bindings must be data.** The inspector must show and edit them, a RON file must save them, BRP must read them.
  - `bevy_enhanced_input` models contexts and bindings as entities and components with observers. Serialization is an optional feature and remapping means recreating entities.
  - `leafwing-input-manager` serializes bindings with trait objects (`dyn-clone`, `dyn-eq`, `serde_flexitos`). It works, but it is not `Reflect` and every read goes through dynamic dispatch.
- **The APIs change often.** `bevy_enhanced_input` reached 0.27 in less than two years, with a breaking change in almost every version. The game would never see its types, as with Rapier in physics, but the cost of adapting would stay with us.
- **Performance.** The per-frame work is a flat loop over the bindings: the hardware is read once and the values are summed. With 200 actions of 3 bindings each it costs about 25 µs per frame (measurement below). An external crate cannot do much better than that; our measurements do not cover the two crates.

### Navmesh

No crate generates a navmesh from Rapier colliders with Bevy 0.20, and writing the geometry extraction was needed anyway. At that point the generation was written too: it is the first half of Recast (heightfield, walkable surfaces, agent-radius erosion) on a regular grid, a square of the world at a time. So:

- the navmesh understands slopes, steps, several overlapping floors and trimesh meshes;
- what changes costs the squares it touches, and the squares are made in parallel;
- a way across a world of kilometres is found from square to square, also where nothing is loaded ([large-worlds.md](large-worlds.md));
- the path comes out already shortened to straight lines.

Memory has a ceiling, `NavMeshSettings::memory_mb`. Within it a level is known step by step, one node per surface per cell: a square of 32 m takes 230 kB with 25 cm cells, so the usual 192 MB are enough for a level of 900 × 900 m. Of a larger one the steps are kept only around who walks; of the rest it is known how the squares join, a few hundred bytes each. A path is looked for there first, and is made of steps as the agent gets near.

### Behavior trees and state machines

The only live behavior tree crate (`bevy_behave`) is stuck at 0.18. Our model is small, about 450 lines with tests:

- trees compiled into a flat pre-order vector;
- per-node memory in a `Reflect` component;
- actions implemented as normal game systems.

This is exactly what the inspector and the RON files need.

## Input

The game does not read keys: it reads **actions**.

```rust
app.add_input_context("gameplay", 0, true)
    .add_input_context("menu", 10, false)
    .add_input_action(
        ActionDef::new("move", ActionKind::Axis2D, "gameplay")
            .bind(InputSource::WASD)
            .bind(InputSource::LeftStick)
            .bind(Binding::key(KeyCode::ArrowUp).with_scale(Vec2::Y)),
    )
    .add_input_action(ActionDef::new("jump", ActionKind::Button, "gameplay").bind(KeyCode::Space).bind(GamepadButton::South));

fn read(actions: Res<ActionState>) {
    let movement = actions.axis2d("move");
    if actions.just_pressed("jump") { /* ... */ }
}
```

- **Action types.** `Button` (pressed, just_pressed, just_released, held_secs), `Axis1D` and `Axis2D`. The value is always a `Vec2`.
- **Sources.** Key, mouse button, gamepad button or axis, key pair (1D axis), four keys (2D axis), sticks, d-pad, mouse motion and wheel.
  - `scale` orients a key onto an axis.
  - `dead_zone` applies to sticks, 0.15 by default.
- **Contexts.** They are read in priority order. An input used by a higher-priority context does not reach the ones below: the menu "eats" Enter before the gameplay.
  - An action that has just been activated, or released, with the key already pressed does not fire. The key that opens the menu does not also press the first button.
- **Simulated input.** `InjectedInput` (`hold`, `release`, `tap`) adds to the hardware and also applies to contexts that are off. It is meant for tests, BRP and agents.
- **Remapping.** `Rebinding::start(action, slot)` assigns the next key or button pressed; Esc cancels. `InputMap::rebind` does it from code.
- **Saving.** With the `BindingsFile` resource, saved bindings replace the defaults at startup. Every remap rewrites them in RON, in the IO pool, with an atomic write. `oxide_runtime` sets it to `%LOCALAPPDATA%\<title>\input.ron`. The file has a version and actions that no longer exist are ignored.

The update is in `PreUpdate`, set `InputActionSystems`, after Bevy's input. A system in `FixedUpdate` that reads `just_pressed` from `ActionState` can miss the press if there is no fixed step in that frame. What moves a character reads the `PlayerInput` of the player who controls it (`ControlledBy`): it has what that player did in each fixed step, no press is lost, and it is the same for a player on another machine (`docs/multiplayer.md`). Actions of one screen (menus, zoom) are declared with `.local()` and read from `ActionState`.

## Game states and rules

- **`GameState`** (a Bevy `States`): `MainMenu`, `Playing`, `Paused`, `MatchOver`.
  - The computed state `InMatch` holds for all states except the menu.
  - `Paused` stops virtual time, and with it `FixedUpdate` and physics. The framework restarts it only if it was the one that stopped it: the editor's pause stays the editor's.
- **`GameplaySystems`** is a set that runs only in `Playing`. In `FixedUpdate` it runs only on the machine that decides what happens: the game rules go there. In `Update` it runs on every machine, for what is only seen or heard.
- **`GameMode`** (resource): the rules as data.
  - `time_limit_secs` and `on_time_up` (outcome when time runs out);
  - `score_to_win`;
  - `lives` and `respawn_delay_secs`;
  - `pause`: whether a pause stops the time; by default only as long as nobody else plays;
  - `start_in_menu`: false for a game without a main menu, whose match begins with the game, as soon as its level is there.
  - In the editor a match belongs to one Play: it begins at Play and Stop ends it, so every Play is a new game.
- **`MatchState`** (resource): the match in progress.
  - time, and the score of everybody together;
  - result and reason;
  - the game state, copied here so that it is saved and passes through hot-restart.
- **`PlayerState`** (on an entity for each person): name, number, score, lives left, respawn countdown, delay. The entity also has the `PlayerInput`; the character has `ControlledBy`.
- **Commands.** The `GameFlow` message carries `StartMatch`, `Pause`, `Resume`, `TogglePause`, `ToMenu`, `End { result, reason }`, `PlayerDied(player)` and `AddScore { points, player }`, where the player is a `PlayerState` or its character.
- **Events** (observers): `MatchStarted { match_index }`, to reset the level, and `MatchEnded { result, reason }`.
- **Player.** It spawns on the `PlayerStart` with the lowest `order`; with several players each takes the next one. "Add Player Start" (`entity.create kind=player_start`), in a level without a player, chooses the Third Person Player and makes its camera.
  - If the `PlayerStart` names an Actor (`actor`, chosen in Details), the framework spawns that one, with `PlayerPawn` and `MatchScoped`, and destroys it on death.
  - Otherwise, with a `PlayerSpawner` resource the framework creates it, adds `PlayerPawn` and `MatchScoped` to it, and destroys it on death.
  - Without either, the `PlayerPawn` entities already in the level are moved back to the start point. This is the demo's case: it gives the character a stable name for saves and hot-restart.
- **`MatchScoped`.** Entities with this component are destroyed at every new match and when returning to the menu.

### Several players at one machine

`LocalPlayers(2)` seats a second player: the first has keyboard and mouse, the others a gamepad each
(`LocalPlayer::devices`). Every one has their `PlayerState`, `PlayerInput` and character.

**The window is divided by itself** (`split_screen.rs`). The first player keeps the camera of the game; every other one gets a
copy of it, with all its components, that follows their character. `SplitScreen { enabled, layout, gap }` says how: two
pictures side by side in a wide window, else one above the other; three and four in rows of two. Never more than four.

- Each camera draws into an image as large as its part, and the images are put together by a 2D camera (`Split Screen`), on
  which the menus go too. We do not use Bevy's viewports: with an image of its own each view is a whole one for the renderer, so TSR,
  Patina, water, clouds and the effects over the screen work as in a game for one, and the pixels are those of one window.
- `PlayerView { player, area }` is on the camera of each. The Cameraman, the first person camera, the HUD and `aim` ask it whose the
  camera is; `PartOfWindow` (`oxide_remote::editor`) tells whoever looks for the cameras of the window that this image is one.
- `LocalInput` is a system parameter with the actions of everybody at this machine: `of(view)`, `just_pressed(action)` by anybody.
- The gap between menus and match: in the main menu, and while the game looks through another camera (a Camera Rail), the picture
  is one for all.
- Sounds are heard by the nearest player, from the side they have for them (`ListenerState::heard_at`); without Doppler, since a
  sound that goes from one listener to the other has no speed.
- One terrain, one navmesh and one set of streamed textures serve all the views; the level of detail of the terrain follows the
  first one.

## Saves

```rust
saves.write(SaveRequest::save("quick"));
saves.write(SaveRequest::load("quick"));

// An object with a name of its own, whatever it has.
commands.spawn((Name::new("Chest 7"), Saveable::default(), Health(80.0)));
```

- **What is saved.** The world as play changed it (`save/world.rs`), without a word in most games:
  - what the other players of a match see (`app.share::<T>()`: doors, movers, pickups, scores, inventories), the components and resources of the game (type path outside the engine), the framework state (`MatchState`, `Blackboard`, `BehaviorTreeRunner`, `StateMachine`, `NavAgent`), the sky, and where bodies that move are. `SavePolicy` includes or excludes a type;
  - objects made during play: an actor comes back as a whole actor, with what was changed of it, and the pieces that were broken stay broken;
  - what the match took away from the level, and components that it removed;
  - where every script is, in the middle of a wait too (Tarsia).
- **What is not saved.** What is in the level and in the actors. Only values that changed since the level was opened are written, so a level that is corrected later is corrected in the worlds that players already have.
- **Names.** An object is found again by `Saveable::id`, else by its `Name` if it is `Saveable`, else by its `ObjectId`, which the engine gives. An entity inside a component is written by name too, and a step (`oxide_net::Step`) becomes a step of the match that goes on.
- **The people.** Each player has their own things (score, character, where it is, its inventory) under an identity that is the same every time they play. Who leaves, or is away when the world is opened again, is still in it and finds everything on coming back.
- **Who saves.** Whoever decides what happens: the game played alone, the host of a match, a dedicated server. On the machine of a player who joined, a save is refused with a message.
- **Loading** opens the level again and then puts the changes back. A loaded `MatchState` also restores the game state: you resume paused if you saved from the pause.
- **By itself.** `SaveSettings::autosave_minutes` saves in the slot `autosave` (or in `autosave_slot`). What changed is read one millisecond a frame; the save itself reads again only what changed meanwhile, so it is the world of one moment.
- **Format.** `<slot>.oxsave`: a small header (slot, date, label, level, who played) that a menu reads by itself, and the world, compressed.
  - A file with older data goes through the game's `SaveMigrations` (`add(from_version, |file| ...)`), applied in sequence. A newer one is rejected.
- **Threads.** Reading the world is on the main thread. Encoding, atomic write (temporary file and rename), reading, decoding and migrations run in the IO pool. Applying to the world returns to the main thread.
- **Result.** It comes in two forms:
  - `SaveFinished` and `LoadFinished` messages and observers;
  - the `SaveStatus` resource, with the operations in progress, the slots on disk and the last message.
- **Where.** `oxide_runtime` puts the slots in `%LOCALAPPDATA%\<title>\saves\`, on a Linux server in `~/.local/share/<title>/saves/`.
- **Not saved yet:** the ground changed by play (#100), the weather chosen by a script, and the state of Live water.

## Navmesh and paths

- **Source.** The `oxide_physics` colliders that are static or have no `RigidBody`. Dynamic and kinematic bodies, what hangs from them or from a character, sensors, characters and entities with `NavMeshIgnore` are left out.
  - A static collider that is being moved by the game (it keeps changing for more than a second) is left out too, until it stops.
  - Supported shapes: boxes (also rotated), spheres, capsules, cylinders and meshes (`ConvexFromMesh`, `TrimeshFromMesh`, taken as triangles).
- **`NavMeshSettings`:**
  - `cell_size` (0.25 m);
  - `agent_radius` (0.4);
  - `agent_height` (1.6);
  - `step_height` (0.3);
  - `max_slope_degrees` (40);
  - automatic or fixed bounds;
  - `auto_rebuild`;
  - `memory_mb` (192): the most memory for the ground known step by step;
  - `debug_draw`.
- **Generation.** The navmesh is made of squares of 128 × 128 cells, 32 m at the usual size (`nav/tile.rs`). The game does nothing:
  1. the main thread only writes down which static colliders came, changed or went away, and so which squares they touch (`nav/register.rs`);
  2. the squares are made aside, in parallel, the nearest to who walks first (`nav/build.rs`). A shape is on a cell when it is on the vertical through its middle; what stands between two of those, a wall thinner than a cell, takes away the link between them and is as far from the agents as any other wall (`shape::cross`);
  3. it follows the static colliders by itself, after 0.25 s of quiet, so dragging a wall in the editor does not regenerate every frame; when the changes never stop it waits 2 s at most (0.5 s for the first map of a level);
  4. the `RebuildNavMesh` message makes all of it again;
  5. until the new squares are ready, the old ones apply.
- **Near and far.** Of every square two things are known. The *ground* is every place where one can stand, a quarter of a megabyte: it is kept around who walks, as much as fits in `memory_mb`, and made again when somebody gets there. The *outline* says which parts of the square are joined and where they go on in the next one, a few hundred bytes: it is kept for the whole level. A level of a few hundred metres has the ground of all of it.
- **`CurrentNavMesh`** is the current navmesh (`Arc`, immutable). `NavMeshStatus` summarizes its state for the inspector and BRP: the squares that are known, and how many of them step by step.
- **Paths.** `mesh.find_path(from, to)` can be called from any thread. It goes from square to square by their outlines, which says at once whether there is a way and through where; then an 8-direction A\* runs on the ground near who walks, inside those squares, and the way is shortened to straight lines where the navmesh allows. What is farther is a line through the squares (`Route::sure` says how many of the points are certain): the agent looks at the way again before it gets there.
- **Agents.** `NavAgent { speed, destination, arrive_distance, repath_secs, face_movement, height_offset }`.
  - Paths are computed in parallel (`par_iter_mut`) when the destination or the navmesh changes.
  - An agent off the navmesh (pressed against a wall, in a narrow corner) starts from the nearest point with nothing that stands still in between, and goes back to it first. For your own paths there is `mesh.find_path_from(from, to, reaches)`.
  - If the entity has a character controller, the agent writes the velocity into its `CharacterInput`, and physics does the rest. Otherwise it moves the `Transform`.
  - `NavPath` shows points, state (`Following`, `Arrived`, `Unreachable`) and desired velocity.

## Behavior trees and state machines

What the agents see and hear, and how they choose where to go, is in [ai.md](ai.md).

```ron
// Content/ai/hunter.bt.ron
Selector([
    Sequence([ Check((key: "player_visible", test: IsTrue)), Action("chase") ]),
    Sequence([ Check((key: "last_seen", test: Exists)), Action("investigate"), Wait(1.5) ]),
    Sequence([ Action("next_waypoint"), Action("move_to_waypoint"), Wait(0.8) ]),
])
```

```rust
app.add_behavior_tree(BehaviorTree::from_ron("hunter", include_str!("../Content/ai/hunter.bt.ron"))?);
commands.spawn((BehaviorTreeRunner::new("hunter"), /* ... */));

fn chase(mut q: Query<(&mut BehaviorTreeRunner, &mut NavAgent)>, player: Single<&Transform, With<Player>>) {
    for (runner, mut agent) in &mut q {
        if runner.is_running("chase") {
            agent.destination = Some(player.translation);
        }
    }
}
```

### Nodes

| node | what it does |
|---|---|
| `Sequence` | Remembers the running child; the conditions (`Check`) before it are re-evaluated at every tick, and one that becomes false interrupts the branch. |
| `Selector` | Reactive: restarts from the first child and interrupts the less important running branches. |
| `Invert`, `Succeed`, `Repeat { count, child }`, `Cooldown { secs, child }` | Decorators. |
| `Check((key, test))` | Checks the blackboard. `test`: `IsTrue`, `IsFalse`, `Greater(x)`, `Less(x)`, `Equals(v)`, `Exists`, `Missing`. |
| `Action("name")` | Implemented by the game. It stays `Running` until a system calls `succeed()` or `fail()`; if the branch is interrupted, `is_running` returns false. |
| `Wait(s)`, `Set(key, value)` | Wait; write to the blackboard. |
| `Query(query: "ai/cover.oxquery", key: "cover")` | Asks an AI Query and puts the place in the blackboard; fails when none is good ([ai.md](ai.md)). |

### State machines

State machines (`StateMachineDef`, from code or RON) have states with ordered transitions. A transition fires when all its `when` conditions are true and the state has lasted at least `after_secs`.

- A state can name a behavior tree: on entering, the entity's `BehaviorTreeRunner` switches to that tree.
- The current state ends up in the blackboard under the key `"state"`.
- `StateChanged` is a message.
- Definitions are validated at load time: a typo in a state name is an error, not a silent stall.

### Update and inspector

Trees and machines update in `AiSystems` (in `Update`, before `GameplaySystems`), one agent per task (`par_iter_mut`). They do not advance while time is paused.

In the inspector:

- `BehaviorTreeRunner` shows the tree, the running action, the result of every node at the last tick and the memories;
- `StateMachine` shows the current state, the previous one and the time in the state;
- `Blackboard` shows the facts.

## Multithreading

| work | where it runs |
|---|---|
| navmesh generation | async pool, one task per square |
| agent paths | `par_iter_mut` on the compute pool |
| behavior trees and state machines | `par_iter_mut`, one agent per task |
| saves and bindings | encoding, I/O, decoding and migrations in the IO pool |
| input | main thread (a few µs) |

## Measurements

Repeat them with:

```powershell
cargo run --release -p oxide_gameplay --example bench_gameplay -- <threads>
```

The levels are random but repeatable: a floor and N obstacles (rotated boxes and cylinders) with 25 cm cells. Each level runs 1000 paths between random points. Machine: Ryzen 9 5950X, `development` profile, 29 December 2026.

| level | squares | walkable surfaces | generation, 1 thread | generation, 16 threads | one path (serial) | 1000 paths, 1 thread | 1000 paths, 16 threads |
|---|---|---|---|---|---|---|---|
| 20 × 20 m, 20 obstacles | 4 | 4,218 | 1.4 ms | 0.8 ms | 0.15 ms | 79 ms | 13 ms |
| 100 × 100 m, 400 obstacles | 16 | 121,973 | 26 ms | 7 ms | 1.2 ms | 594 ms | 127 ms |
| 200 × 200 m, 1500 obstacles | 64 | 499,707 | 90 ms | 17 ms | 1.8 ms | 1.08 s | 253 ms |
| 1 × 1 km, 37,500 obstacles | 1,024 | 12,546,098 | 2.69 s | 0.37 s | 3.2 ms | 1.93 s | 326 ms |

- **Generation.** Every square is made by itself, and an obstacle is looked at only by the squares it touches: the 200 m level took 0.8 s when the map was one. It runs in the async pool and never stops the game: until the new squares are ready, the old ones apply. After the first time only the squares that something changed are made again.
- **Paths.** Parallel searches scale 6 to 7 times. The way is looked for among the squares, then step by step in the first ten of them (320 m), so what is beyond costs next to nothing: over 1 km it is 3 ms. A\* counts what is left a fifth more than what is behind: the ways are 2 % longer than the shortest, and take a seventh of the time.
- **Input.** 200 actions with 3 bindings each cost about 25 µs per frame. A real game has about twenty: a few microseconds.

In the demo (20 × 20 m arena, 11 static colliders) the navmesh has 88 × 88 cells and 5354 walkable surfaces in 5 regions: the floor and the tops of the four pillars. In the development build it generates in 1.9 ms. A path from one corner to the other goes through the ramp and costs 0.5 ms in debug (`oxide.nav.path` live).

## BRP

The constants are in `oxide_protocol::gameplay::methods` and the parameters in the same module. In games without the `gameplay` feature the methods do not exist.

| method | parameters | response |
|---|---|---|
| `oxide.gameplay.state` | optional `{"command": "start" \| "pause" \| "resume" \| "toggle_pause" \| "menu"}` | `state`, `mode`, `match`, `time_left` |
| `oxide.gameplay.save` | `{"slot": "quick", "label": "..."}` | `{"queued": true}` (the result in `oxide.gameplay.saves`) |
| `oxide.gameplay.load` | `{"slot": "quick"}` | `{"queued": true}` |
| `oxide.gameplay.saves` | none | `directory`, `pending`, `last_message`, `slots` |
| `oxide.input.actions` | none | contexts, actions with bindings (also as text), current values, remap listening |
| `oxide.input.rebind` | `{"action", "slot", "source": {"Key": "KeyJ"}}` or `{"action", "slot", "listen": true}` | binding label |
| `oxide.input.inject` | `{"action", "value": [x, y] \| null, "tap": bool}` | held actions |
| `oxide.nav.debug_draw` | `{"enabled": bool}`, or no parameter to toggle | `{"enabled": bool}` |
| `oxide.nav.info` | optional `{"polygons": bool}` | state, settings and, if requested, the quads `[[x, y, z]; 4]` to draw it in the editor |
| `oxide.nav.path` | `{"from": [x, y, z], "to": [x, y, z]}` | `found`, `points`, `length`, `micros` |
| `oxide.nav.rebuild` | none | `{"queued": true}` |
| `oxide.ai.agents` | none | entities with a tree or machine: name, tree, action, state |
| `oxide.ai.inspect` | `{"entity": <bit of the Entity>}` | tree with the result of every node (index, depth, label), running action, state machine, blackboard |
| `oxide.ai.define` | `{"kind": "behavior_tree" \| "state_machine", "name", "ron"}` | registers or replaces the definition; the agents of that tree restart from scratch |
| `oxide.camera.state`, `.mode`, `.target`, `.click` | see [cameraman.md](cameraman.md#brp) | the Cameraman's view, target and point-and-click destination |
| `oxide.camera.view`, `oxide.camera_rail.state`, `.control` | see [camera-rail.md](camera-rail.md#brp-and-the-cli) | the camera the game is seen through, and the Camera Rails |

The editor panel that uses these methods will be built by the editor session. Meanwhile they are called with `game.brp`:

```powershell
oxide editor game.brp '{"method": "oxide.ai.inspect", "params": {"entity": 4294967339}}' --port 17803
```

## Player controllers

`oxide_gameplay::character` (in the prelude) has the controllers of another engine's
First Person and Third Person templates, as components set up in the level:

| Component | On | What it does |
|---|---|---|
| `FirstPersonController` | the player (adds a `CharacterController` capsule) | WASD walk (`walk_speed`), Shift run (`run_speed`), Space jump (`jump_speed`), relative to where the camera looks |
| `FirstPersonCamera` | a camera | sits at the player's eyes (`eye_height` of the controller), turns with the mouse (`sensitivity`, `max_pitch_degrees`) |
| `ThirdPersonController` | the player | the same keys relative to the camera; turns towards where it walks (`turn_rate`) |
| `Cameraman` | a camera | the camera rig ([cameraman.md](cameraman.md)): a spring arm that orbits the player without going through walls, a top-down strategy view, point and click, with smooth transitions between them |
| `CameraRail` | a camera | travels along a spline and takes the view of the game while it runs ([camera-rail.md](camera-rail.md)) |
| `CameraTour` | the camera of a rail | lets the player go into that shot with a key, pause it and come back |

They run in `GameplaySystems` (only in `GameState::Playing`: a game without a
main menu sets `GameMode { start_in_menu: false, .. }`) and, in the editor,
only during Play, so the level does not change while it is edited. While they
play they capture the mouse (with a Cameraman, only in third person); Shift+F1 frees it in the editor, Esc in a game
running on its own (a click captures it again). `PlayerControls` turns the
player's keys off and frees the mouse from code, for a dialog or a map
([camera-rail.md](camera-rail.md)). The First Person, Third Person
and Landscape templates use them ([gameplay.md](gameplay.md)).

A level with a player and none of these cameras is played through its own camera: the
controllers borrow it for the time of the game, and Stop puts it back. A player that is an Actor therefore needs no camera
placed for it.

`CharacterAnimation` (in `oxide_animation`) drives the `Animator` of any character with how it really moves: the
parameters `speed`, `rate`, `grounded` and `jump`, whoever steers it.

## Mechanisms

What moves and reacts in a level without any code (`oxide_gameplay::mechanisms`). The engine's Actors (`docs/actors.md`)
are made of these components, and a game's own can be too.

| Component | Where | What it does |
|---|---|---|
| `Door` | on the door | opens its leaves for the characters inside the sensors below it, or when the game sets `open`; `locked` stops everybody. Caught while it closes by someone on the other side, a leaf ends closing and opens away from them |
| `DoorLeaf` | on each part that moves | how far it turns or slides; its origin is the hinge |
| `Mover` | on a kinematic body | goes to `offset` and back, once, or round; may wait for someone to stand on it. Selected, a ghost of it stands at the end of the way, with a handle that drags it (`mover_ghost.rs`) |
| `JumpPad` | on a sensor, or above one | throws characters and bodies up to `height` |
| `Pickup` | on a sensor, or above one | taken by the player who touches it: a `PickedUp` message and one more item in its `Inventory` |

They run during Play, and the place an entity has when Play begins is its place at rest.

## The demo: `games/gameplay_demo`

| what | where |
|---|---|
| input | actions `move`, `jump`, `pause`, `restart`, `confirm`, `back`, `quick_save`, `quick_load` in three contexts (`gameplay`, `menu`, `system`); the jump is remapped from the pause menu (`input.rs`) |
| states | main menu, *Coin Rush* match (150 s, 3 lives, respawn invulnerable for 2.5 s), pause, match end; UI in English (`ui.rs`) |
| saves | F5 / F9 and the pause menu; *Continue* in the main menu |
| state machine | the red guards, `Content/ai/guard.fsm.ron`: Patrol → Chase → Return |
| navmesh + behavior tree | the purple hunter (`hunter.rs`, `Content/ai/hunter.bt.ron`): walks around the arena corners on the navmesh; if it sees you (physics ray, the pillars hide you) it chases you, if it loses you it goes to check where it saw you |

The demo tests use the full app (`App::finish`) with real physics and framework. They cover:

- movement and jump;
- victory and new match;
- lives and respawn;
- the guards' state machine;
- the hunter that goes around a wall on the navmesh, that sees and catches, that does not see behind a pillar.

## What is missing

- **Obstacles that move.** Crates that are pushed around are not in the navmesh: they should be a cost, or something to walk around, instead of part of the geometry.
- **Debug draw in the editor.** The navmesh drawing is in the game (gizmos). A drawing in the editor panel can use `oxide.nav.info` with `polygons: true`.
- **Behavior trees.** The `Parallel` node and subtrees by name are missing. RON definitions are loaded with `include_str!` or from files; an `AssetLoader` with hot reload is a later step.
