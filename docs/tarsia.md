# Tarsia: gameplay language (`.ox`)

Status: **VM/Compiler core, multi-file, Director/Batch `system`, `@cvar` on `TarsiaRegistry`, native bindings (`NavAgent`/`Physics`), `#[tarsia_fn]`, dynamic ECS columns, `gameplay_demo` AI in `.ox` (`hunter.bt.ron` and `guard.fsm.ron` removed), `.ox` → `tarsia.oxbc` packing in `oxide_import`/`oxide package` and CLI completed on `dev`**. Next steps: Details UI panel for `.ox` overrides (on the `oxide_editor` side), runtime of Live graphs (`patch`/`signal`/`bind` after the Live module starts), suspended-task debugger, a possible Cranelift backend and **(later) VS Code integration / external LSP**.

Tarsia is the programming language for OxideEngine gameplay, next to [Facet](facet.md) and [Patina](patina-plan.md). Source files use the `.ox` extension; the compiled bytecode in `.oxpak` archives uses `.oxbc`.

The asset import compiles every `.ox` of the project into `tarsia.oxbc`. A script that does not compile never stops the import: its errors become import warnings with file and line (`scripts/enemy.ox:12: [T0222] …`), the editor shows them in a notice and in the Output Log, and the manifest keeps the bytecode of the last import that compiled, so the game goes on with the scripts as they were. `oxide package` refuses a project whose scripts have errors.

What the running game would answer with `none` is an error too, in the import, in the editor and in `oxide tarsia check`:

- a field (`T0224`) or a function (`T0225`) that does not exist, with the closest name when it looks like a slip; also a function that only the signals of a patch compute (`lfo`, `noise`, `rgb`…) called in a state;
- a field that exists but that scripts cannot read (`T0226`): of another entity a script reads `Transform` and the fields of its script that are not `private`, `plate.Plate.down`. They have the value of the start of the tick, whatever order the scripts run in;
- a write that would go nowhere (`T0227`): a script writes its own fields, its own `Transform` and its locals, an axis of a vector included (`Transform.position.z = 2.0`). To change another entity, `send` it an event;
- arguments that a function does not take (`T0228` how many and where, `T0229` which type). What has a value of its own can be left out;
- a default that is not known before the game (`T0230`): it is made of numbers, text, vectors and lists.

What follows from a name already reported is not reported again. The functions a game exposes with `#[tarsia_fn]` are found by reading its Rust sources, so the check knows them without running the game.

`Physics.raycast_any` asks the physics engine (`EnginePhysics` in `oxide_runtime`, through the trait `ScriptPhysics`), so it sees turned boxes, imported models, meshes and terrain as they are, and leaves sensors out. In an app without physics the boxes of `TarsiaCollider` answer. `Physics.place(body, position, rotation)` puts a body, or a character, somewhere else at rest: its speed, the forces added to it and the interpolation of its picture go (see [physics.md](physics.md#moving-a-body)).

## Why

Today gameplay is written in Rust ([gameplay.md](gameplay.md)) plus separate `.bt.ron` and `.fsm.ron` files ([gameplay-framework.md](gameplay-framework.md)). From saving to the game being active again, **24–55 seconds** of compilation go by, and a single enemy like the demo's hunter ([hunter.rs](../games/gameplay_demo/src/hunter.rs)) is split between a Rust struct, strings in the `Blackboard` and a RON tree.

Tarsia solves five problems together:

1. **Less than a second from save to effect**, without restarting the process and without losing the game state.
2. **Time, states and reactivity in the language**: scripts, state machines and behavior trees become a single mental model. `.bt.ron`, `.fsm.ron` and the string-based `Blackboard` disappear, while the editor still draws the graph by reading the AST and the live state.
3. **Multithreading and determinism by construction**: the author sees no locks, mutexes or system ordering. The simulation runs on a fixed tick and is reproducible given the same input.
4. **Zero garbage collector and zero heap allocations for tasks**: the async state of each entity lives flat in its ECS column, ready for instant saves and **Time-Travel debug** in the editor.
5. **Isolation from day one**: the VM is capability-based and has an instruction budget per tick, ready for both AI agents via CLI/BRP and player mods.

Tarsia does not replace Rust: physics, rendering, audio, navmesh and heavy systems with tens of thousands of entities stay in Rust. The two worlds call each other.

---

## Language overview

### 1. Components, states and continuous conditions

A `component` defines both the data (shown in Details and saved in levels) and the behavior over time of an entity. Blocks use braces `{}` with no mandatory semicolon.

The demo's hunter (175 lines of Rust + `hunter.bt.ron` + `Blackboard`) becomes:

```rust
// Content/scripts/hunter.ox
component Hunter requires NavAgent {
    /// Maximum distance at which it sees the player.
    @range(0.0..50.0) @unit("m")
    sight: float = 7.0
    chase_speed: float = 3.3
    patrol_speed: float = 2.2
    waypoints: [vec3] = []

    private last_seen: vec3? = none

    initial state Patrol {
        when let player = visible_player() {
            become Chase(player)
        }

        loop {
            for point in waypoints {
                NavAgent.move_to(point, speed: patrol_speed)
                wait 0.8s
            } else {
                wait tick
            }
        }
    }

    state Chase(target: entity) {
        sustained can_see(target) {
            loop {
                last_seen = target.Transform.position
                NavAgent.follow(target, speed: chase_speed)
                wait tick
            }
        }

        if let pos = last_seen {
            become Investigate(pos)
        } else {
            become Patrol
        }
    }

    state Investigate(pos: vec3) {
        when let player = visible_player() {
            become Chase(player)
        }
        defer { last_seen = none }

        NavAgent.move_to(pos, speed: chase_speed)
        wait 1.5s
        become Patrol
    }

    fn visible_player() -> entity? {
        let player = find_nearest(Player)?
        if can_see(player) { player } else { none }
    }

    fn can_see(target: entity) -> bool {
        let eye = Transform.position + vec3(0.0, 0.3, 0.0)
        let goal = target.Transform.position + vec3(0.0, 0.3, 0.0)
        distance(eye, goal) <= sight
            && !Physics.raycast_any(eye, goal, ignore: [self, target])
    }
}
```

Time and state constructs:

| Construct | Semantics |
|---|---|
| `initial state Name` / `state Name(params)` | Mutually exclusive states of the component or system. The editor draws them as a graph and shows the active one |
| `become OtherState(...)` | Divergent jump (never returns to the next line): cancels the active tasks of the current state, runs its `defer` blocks in reverse order and enters the new state |
| `when condition { ... }` | Continuous guard re-evaluated at every fixed tick before the state body advances. As soon as it is true, the block fires (typically a `become`) |
| `sustained condition { ... }` | Runs the body as long as `condition` stays true at every tick. As soon as it becomes false, it interrupts the body, runs any inner `defer` and continues at the next line |
| `wait 1.5s`, `wait tick`, `wait until cond`, `wait forever` | Suspends the current task on virtual game time (stopped while paused) |
| `race { ... }` | Starts all branches together. Ends as soon as the first one finishes and cancels the others |
| `sync { ... }` | Starts all branches together. Ends when all have finished |
| `defer { ... }` | Guaranteed on leaving the block, both for normal completion and for cancellation/`become`/entity death |

### 2. Events (`send`), requests (`ask`) and interfaces

There is no OOP inheritance (`extends`). Polymorphism between different entities goes through `requires` and light `interface`s that group `event`s (fire-and-forget) and `request`s (with a reply):

```rust
// Content/scripts/collectable.ox
pub interface Collectable {
    request Claim(by: entity) -> int
}

pub event Damage(amount: float, by: entity?)

component Coin implements Collectable {
    points: int = 1
    private claimed: bool = false

    on Claim(by) -> int {
        if claimed { return 0 }
        claimed = true
        despawn(self)
        points
    }
}
```

Inside a `Player` task or handler:

```rust
on CollisionStarted(other) {
    // If two players touch the same coin in the same tick, 'ask' suspends
    // for 1 phase and lets 'Coin' decide a single winner in deterministic order.
    if let gained = ask Claim(self) from other, gained > 0 {
        score += gained
    }
}
```

### 3. Systems (`system`): level Directors and ECS Batches

A `system` is not attached to an entity: it lives at world/scene level (visible in the editor's *World Settings* and serialized in saves as a resource), which avoids fake empty entities like `_GameManager`. It covers two roles:

#### Director system (match rules and global flows over time)

```rust
// Content/scripts/waves.ox
system WaveDirector {
    @range(1s..60s)
    rest_time: Duration = 8s
    enemies_per_wave: int = 3
    private current_wave: int = 0

    initial state Idle {
        on MatchStarted {
            current_wave = 0
            become Preparing
        }
    }

    state Preparing {
        wait rest_time
        current_wave += 1
        let total = enemies_per_wave * current_wave

        for sp in entities(with: EnemySpawnPoint).shuffled().cycled().take(total) {
            spawn Hunter { position: sp.Transform.position }
            wait 0.25s
        }
        become Fighting
    }

    state Fighting {
        when count(Hunter) == 0 {
            send WaveCleared(current_wave)
            become Preparing
        }
    }
}
```

#### Batch system (parallel iteration over ECS columns)

```rust
// Content/scripts/hazards.ox
use combat.{Damage, Damageable}

component Spinner { speed: Angle = 180deg }
component LavaZone { dps: float = 25.0, radius: float = 4.0 }

system WorldHazards {
    on tick(dt: Duration) {
        // Mutates only the current entity -> compiled to par_iter_mut on all cores
        for e in entities with mut Transform, Spinner {
            e.Transform.rotate_z(e.Spinner.speed * dt.seconds())
        }

        // 'within' clause -> automatically lowered to a query on the spatial BVH
        for lava in entities with Transform, LavaZone {
            for target in entities with Damageable within lava.LavaZone.radius of lava.Transform.position {
                send Damage(lava.LavaZone.dps * dt.seconds(), by: lava) to target
            }
        }
    }
}
```

### 4. The four smart forms of `for`

There is no separate `foreach` keyword: `for` covers four cases optimized by the compiler:

1. **Collections and inline adapters with `else`:**
   `for x in list { ... } else { ... }` supports chains without allocations (`.enumerate()`, `.cycled()`, `.take(n)`, `.shuffled()`, `.filter(...)`). The `else` branch runs only if the sequence was empty.
2. **Typed and spatial ECS queries:**
   `for e in entities with mut A, B without C within r of pos { ... }` refines the type of `e` to `entity<A, B>` (direct access to contiguous columns without `?`), uses the BVH for `within` (avoiding $O(N \times M)$ scans) and parallelizes automatically in `system`s when writes are local to `e`. Taking the components apart in the loop, `for (mut tf: Transform, spin: Spinner) in entities { ... }`, is planned: today it is an error (T0232) that shows the form to use.
3. **Interpolation over time (`over`):**
   ```rust
   for t in over(1.2s, ease: cubic_in_out) {
       Transform.position = lerp(closed_pos, open_pos, t)
   }
   ```
   It suspends for one tick at each step and guarantees exactly `t == 1.0` on the last turn.
4. **Structured concurrency on collections (`sync for` / `race for`):**
   ```rust
   sync for door in arena_doors (max: 8) {
       open_heavy_door(door)
   }
   ```
   `sync for` starts all elements together and waits for the last one; `race for` waits for the first and cancels the others. The constant limit `max: N` keeps task memory flat and heap-free.

### 5. Modules, shared functions and `task ... requires`

Every `.ox` file under `Content/scripts/` is a module (e.g. `Content/scripts/ai/vision.ox` → `ai.vision`). Everything is private to the file unless `pub`; you import with `use`. There are three levels of reuse:

1. **Pure functions (`pub fn`):** math and logic on their arguments only. Synchronous `fn`s can be recursive.
2. **Functions with implicit world reads (`pub fn`):** they can read components in a snapshot and query resources (`Physics.raycast_any(...)`, `target.Transform?.position`) without passing world handles among the parameters. The compiler infers the set of components read and propagates it to the calling systems.
3. **Contextual functions and tasks (`pub fn` / `pub task ... requires ...`):** they act on `self`, requiring one or more components:
   ```rust
   // Content/scripts/ai/patrol.ox
   pub task follow_waypoints(points: [vec3], speed: float, pause: Duration)
       requires NavAgent
   {
       for point in points {
           NavAgent.move_to(point, speed: speed)
           wait pause
       } else {
           wait forever
       }
   }
   ```
   Any `component` that declares `requires NavAgent` can call `follow_waypoints(...)`. The compiler checks the constraint at compile time and embeds the task state directly in the flat struct of the calling component.

### 6. Entity creation (`spawn`)

`spawn` makes an instance of an Actor ([actors.md](actors.md)), with everything that is in it:

```rust
component Den {
    /// Chosen in Details among the Actors of the project.
    guard: actor = "enemies/orc.oxactor"

    initial state Ready {
        let orc = spawn Orc { position: Transform.position, speed: 3, target: self }
        spawn "enemies/orc.oxactor" { Health.current: 50.0 }
        spawn (guard) { position: vec3(2.0, 0.0, 0.0) }
        wait forever
    }
}
```

- **By name**: the name of the file without its extension, or the one an Actor made in code is declared with (`Turret` for `"Enemies/Turret"`). An exact name comes first; otherwise upper case, spaces and `_` do not count. If more than one Actor has it, it is an error that lists them (T0234): write the path.
- **By path**, from `Content/`.
- **By value**, in parentheses: a field of type `actor`, or a string that holds a name or a path.

Between the braces, for the root of the Actor: `position`, `rotation`, `scale`; the exported fields of its script (`speed`, or `Orc.speed`); the fields of its Rust components, by the short name of the component (`Health.current`). A component that the Actor does not have is added with its default. The variants of a Rust enum are written as strings (`Health.kind: "Boss"`). These values are the changes of the instance: for everything else it follows its Actor.

The entity can be used at once, sent an event, given to another `spawn`. Its objects are there at the end of the tick, and its script starts in the next one.

What is wrong is an error of the compiler when it can be known: an Actor that does not exist (T0235), a value in parentheses that cannot be one (T0236), a field that is not there (T0231) or has another type (T0229). Outside the running game (import, `oxide tarsia check`) a name that no file has is only a warning, because the engine and the game may declare it in code. While the game runs, a field that cannot be written is reported in the log and the Actor is spawned without it; an Actor that cannot be found is reported and the entity is removed.

Without an Actor, you can name a component written in Tarsia, or the components of the entity one by one:

```rust
let rocket = spawn Rocket {
    position: muzzle_pos,
    owner: self,
}

let spark = spawn {
    Transform(position: hit_pos),
    Spark(life: 0.4s),
    PointLight(intensity: 800.0),
}
```

An entity has one component written in Tarsia, the script that it runs; the Rust ones start from their default (`#[reflect(Component, Default)]`), and every value names its field. If an Actor and a component have the same name, `spawn Orc` means the Actor; `spawn { Orc(speed: 3.0) }` is the component alone.

### 7. The camera (`camera.*`)

The `camera` namespace drives the Cameraman, the camera rig of the gameplay framework ([cameraman.md](cameraman.md)). Every call goes to every Cameraman of the level, in the next frame:

| Call | What it does |
|---|---|
| `camera.mode(mode, seconds)` | moves to `ThirdPerson`, `TopDown` or `PointAndClick`, blending position, rotation and field of view over `seconds` (left out: the camera's `transition_seconds`) |
| `camera.follow(target)` | follows an entity: `self`, one found by name with `Entity("Boss")`, one received in an event |
| `camera.follow_named(name)` | follows the entity with that name |
| `camera.follow_player()` | back to the camera's own target (the player, unless the Cameraman names another) |
| `camera.move_to(point)` | Point and Click: walks the followed character to `point`, as a click on the ground |
| `camera.view(name, seconds, curve)` | looks through another camera of the level, gliding there over `seconds` (0: a cut) along a curve: `"Ease Out"`, `"Back Out"`, `"0.4, 0, 0.2, 1"` ([curves.md](curves.md)) |
| `camera.view_player(seconds, curve)` | back to the player's camera |
| `camera.fade_to(name, seconds)` | goes there through black; `""`: back to the player's camera |
| `controls.player(on)`, `controls.show_mouse(on)` | the player's keys and mouse on or off (a dialog, an inventory); the mouse free and visible |
| `camera.play_rail(name)`, `camera.pause_rail(name)`, `camera.stop_rail(name)` | runs, holds or stops the [Camera Rail](camera-rail.md) of that camera |
| `camera.seek_rail(name, seconds)` | takes it to a moment of its run |

The `ai` namespace says what an agent knows and asks where to go ([ai.md](ai.md)):

| Call | What it does |
|---|---|
| `ai.sees(agent, other)`, `ai.knows(agent, other)` | it sees them now; it knows of them (seen, heard, told, remembered) |
| `ai.enemy(agent)`, `ai.enemy_place(agent)` | the enemy that matters most, and where the agent thinks it is |
| `ai.heard(agent)` | where the last noise came from |
| `ai.noise(at, radius, by)` | makes a noise; `by` can be left out |
| `ai.ask(agent, query, key, target)` | asks an AI Query; `target` can be left out |
| `ai.waiting(agent, key)`, `ai.answer(agent, key)` | the answer has not come yet; the best place, or `none` |

```rust
// A look from above at the start of the level, then back behind the player.
component Overlook {
    @unit("s")
    blend: float = 1.5

    initial state Show {
        camera.mode(TopDown, blend)
        wait 4s
        camera.mode(ThirdPerson, blend)
        wait forever
    }
}
```

---

## Types and memory

- **Scalars and math:** `bool`, `int` (64 bit), `float` (32 bit, aligned with Bevy/`glam`), `string`, `vec2`, `vec3`, `vec4`, `quat`, `color`.
- **Dedicated units:** `Duration` (`1.5s`, `200ms`, `tick`) and `Angle` (`90deg`, `0.5rad`). Distances and speeds stay `float` / `vec3`, 1:1 compatible with `glam`, with `@unit("m")` / `@range(...)` as metadata for the Inspector.
- **ECS and asset references:** `entity`, `entity<A, B>` (refined), `asset<T>`, `actor` (an Actor to spawn: Details offers the ones of the project, those made in code included).
- **No `null`:** `T?` represents an optional value (`none` when absent). You extract it with `if let x = expr`, `let x = expr else { return }`, `expr?` or `expr ?? default`.
- **Value composites (zero GC):** `struct`, `enum` with data, lists `[T]` and maps `{K: V}` have **value semantics**: assigning them never creates shared mutable aliases. Internally, lists, maps and strings use *small-buffer optimization* + *Copy-on-Write* (`Arc`), so copying them costs $O(1)$ and they can never form cycles (`entity` values are numeric IDs with a generation, not pointers).
- **Non-recursive tasks:** async `task`s cannot call themselves or form async call cycles (checked by the compiler on the call graph). As a result, the maximum async stack size of each `component` and `system` is a **constant known at compile time**: zero heap allocations during gameplay.

---

## Execution model and Bevy hookup

### Fixed clock and per-phase isolation

All Tarsia code runs by default in `FixedUpdate` (e.g. 60 Hz) inside `GameplaySystems`, with **input buffered** by the engine (`just_pressed` is never lost between a rendering frame and a fixed step). For visual or camera smoothing only, `on frame(alpha: float)` exists in `Update`, and it can mutate only components marked visual/local.

Each fixed step is divided into deterministic phases:

1. **State and task advance (parallel):**
   - a component writes **immediately** only its own fields and the `requires` components of its own entity (if not read by others in the same group; otherwise the columns read from outside expose the snapshot from the start of the phase);
   - all reads on other entities see the **consistent snapshot from the start of the phase**;
   - `send`, `ask`, `spawn` and `despawn` write to thread-local queues without contention, stamped with `(sender, sequence_number)`.
2. **Deterministic delivery:**
   - the thread-local queues are merged and sorted by `(sender, sequence_number)`: the outcome is identical with 1 or 32 threads;
   - `spawn`/`despawn` are applied, `on Event` and `on Request -> R` handlers run, and replies are deposited in the frames suspended on `ask`, ready for the next tick.

### Integration with Bevy 0.20.1

| Need | Mechanism in Bevy 0.20.1 |
|---|---|
| Components defined by `.ox` at runtime | `ComponentDescriptor::new_with_layout` (data fields + flat task-state struct) |
| Systems with accesses computed by the `.ox` compiler | `QueryParamBuilder`, `DynParamBuilder`, `build_any_system` |
| Reading/writing columns by `ComponentId` | `FilteredEntityMut` / column pointers typed by the `.ox` descriptor |
| Replacing systems on hot reload | `Schedule::remove_systems_in_set` |
| Rust components visible to `.ox` | Automatic for every component registered with `Reflect` |
| Rust functions exposed to `.ox` | `#[tarsia_fn]` macro: ECS parameters (`&PhysicsQuery`, `&CurrentNavMesh`) are injected by the engine and counted in the system's accesses |

Because components created with `ComponentDescriptor::new_with_layout` have no Rust `TypeId`, `oxide_tarsia` keeps a **`TarsiaRegistry`** parallel to the `TypeRegistry` of `bevy_reflect`: JSON saves, hot-restart snapshots, `.scn.ron` level serialization and BRP methods for the editor query both registries transparently.

### Bytecode first, Cranelift later

| Backend | Save → effect | Estimated speed | When |
|---|---|---|---|
| Register VM on typed bytecode (`.oxbc`) | a few ms | 15–40× slower than native Rust | Phase 1 |
| Cranelift JIT (in dev) / AOT (in `oxide-package`) | tens of ms | 1.5–3× slower than native Rust | Phase 4 (if measurements require it) |

The `.oxbc` bytecode is already typed and designed to be lowered 1:1 to Cranelift's IR without rewriting the front end.

---

## Hot reload, Time-Travel and Sandbox

### Hot reload (< 1 s)

When an `.ox` is saved, the editor (or `oxide-dev`) recompiles the touched modules and sends the delta via BRP:

- **Compilation error:** a clickable diagnostic in the Output Log; the game keeps running with the previous code.
- **Component fields:** fields with the same name and type keep their value; `int` ↔ `float` convert; new fields take the default; removed ones are discarded by migrating the column in bulk.
- **Running states and tasks:** a component or system whose code did not change goes on from where it is, in the middle of a `wait` too. If its code changed, the VM **starts again only the `state` it is in** (without resetting the component's fields); it starts from the initial state when that one is gone or takes parameters. The `defer` blocks of the interrupted state do not run, and the rewind buffer starts again.

### Time-Travel debug in the editor

Because the state of `.ox` components (including suspended async frames) is a flat sequence of bytes with no external heap pointers, in development mode the runtime can keep a **ring buffer** of the last $N$ fixed ticks (e.g. 600 ticks = 10 seconds at 60 Hz, a few megabytes for hundreds of entities). When you pause in the editor, a slider lets you scroll back tick by tick, seeing in the viewport and in the Tarsia graph which `state`, which line and which variable values led to a transition.

### Isolation and Mods

- Each per-entity tick invocation has a maximum **instruction counter**, configurable: a `loop {}` without `wait` interrupts only the guilty component, reporting file and line, without blocking the game or the editor.
- The VM exposes no syscalls, filesystem, network or raw pointers: a script can only do what the functions registered in its capability profile grant it (base game vs third-party mod).

---

## Crate architecture and tools

In line with the workspace rules (`oxide_editor` never links Bevy; see `Cargo.toml`), the crate `crates/oxide_tarsia` follows the same split as `oxide_render`:

| Module / Feature | Depends on Bevy | Contents | Who uses it |
|---|---|---|---|
| `oxide_tarsia` (`default-features = false`) | **no** | Lexer, parser, AST, type checker, access inference, `.oxbc` compiler, state graph extractor, pure VM, Language Server (LSP) | `oxide_editor`, `oxide_cli`, `oxide_import`, `oxide_build` |
| `oxide_tarsia` (`features = ["bevy"]`) | **yes** | `TarsiaPlugin`, `TarsiaRegistry`, dynamic builder of systems and ECS columns, `send`/`ask` queues, hot reload, Time-Travel ring buffer, BRP handlers | `oxide_runtime` |

### Editor, CLI and BRP

- **Content Browser & Inspector:** creation of `.ox` assets. Components and `system`s appear in *Add Component* and *World Settings* with sliders, units (`@unit`) and tooltips from `///` doc comments.
- **Tarsia Graph panel:** automatically draws the `state`s, `when` guards and `sustained` blocks of the selected `.ox` file, highlighting live the active state and the time remaining in the `wait`s of the inspected entity (replacing the old BT/FSM panels when the migration is complete).
- **Integrated LSP:** diagnostics while you type, completion of components/fields/events (including Rust `Reflect` ones), go-to-definition, rename.
- **CLI and BRP for agents:**
  - `oxide tarsia check [--json]` — compiles and validates all the project's `.ox` files in a few milliseconds;
  - `oxide.tarsia.reload`, `oxide.tarsia.inspect`, `oxide.tarsia.rewind` via BRP.
- **Profiler:** CPU time per component and per `.ox` `system`.

---

## Phases

Each phase has a measurable criterion to move on to the next:

| Phase | Contents | Status / Criterion |
|---|---|---|
| **1. Core and speed test** | `oxide_tarsia` core (parser, types, `.oxbc` compiler with binary `to_oxbc_bytes`/`from_oxbc_bytes`, register VM with instruction budget) + Bevy hookup (`TarsiaScript`, `Transform`, isolated snapshots, hot reload) | **Passed on a local benchmark**: `bench_tarsia --release` records `compile+check` in **317 us** (target budget < 200 ms) and **1,000 active entities in 0.798 ms/tick** (average over 100 ticks, target < 1 ms/tick) |
| **2. Time, states and framework** | **Implemented**: `state`/`become`/`when`/`sustained`, `task`/`wait`/`race`/`sync`/`defer`, `over`, `fn`/`task` calls, `if let`/`let ... else`/`?`/`??`, spatial `for` (`within`), deterministic `send`/`ask`/`spawn`/`despawn`, multi-file `TarsiaProject` with `use`, `system` execution (Director/Batch + Time-Travel), `TarsiaRegistry`, dynamic ECS columns (`ComponentDescriptor::new_with_layout`) + `TarsiaScript.overrides` saveable in scenes, runtime bindings `NavAgent` (`move_to`/`follow`) and `Physics.raycast_any`, `#[tarsia_fn]` macro (`oxide_tarsia_macros`), full `oxide_cvar` integration (`tarsia.*`, `cvar.get*` with `DEV` exclusion and bidirectional `@cvar(...)` on `TarsiaRegistry`), Live syntax preview (`patch`/`signal`/`bind`/`@node`) and the **`gameplay_demo` AI rewritten in [`hunter.ox`](../games/gameplay_demo/Content/ai/hunter.ox) and [`guard.ox`](../games/gameplay_demo/Content/ai/guard.ox)** (both `hunter.bt.ron` and `guard.fsm.ron` removed). **To complete**: dedicated Details UI for `.ox` overrides (editor side), runtime execution of Live graphs (`docs/live.md`), a possible move of coins/rules of `gameplay_demo` | 8/8 core tests (`tarsia_core.rs`) + 7/7 Bevy tests (`tarsia_bevy.rs`) + 15/15 `gameplay_demo` tests green |
| **3. Tools and Time-Travel** | **Implemented**: IDE/LSP analysis in the internal editor (with cross-file go-to-definition `tarsia://asset/...`), live state graph panel, Time-Travel ring buffer (`rewind` via `oxide.tarsia.rewind` and the `Rewind -1s` button), `oxide.tarsia.inspect`, `oxide.tarsia.set_field`, CLI `oxide tarsia check\|graph\|pack`. **To do later**: VS Code integration / external LSP binary, suspended-task debugger panel | Tested end-to-end on the CLI (`check`, `graph`, `pack`) and the `oxide_tarsia` suite |
| **4. Package and native code** | **Implemented**: `.ox` → `.oxbc` packing via `oxide tarsia pack` **and** automatic `.ox` → `tarsia.oxbc` compilation inside `oxide_import` / `OxpakPackager` (`oxide package`), without including `.ox` sources in `dist`, with runtime loading from `.oxpak`. **To complete**: a possible Cranelift JIT/AOT backend if dense scenes require it | 9/9 `oxide_import` tests green (including `packager_compila_ox_in_oxbc_senza_sorgenti`) |
