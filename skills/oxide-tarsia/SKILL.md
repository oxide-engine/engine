---
name: oxide-tarsia
description: Write, check and debug Tarsia, the gameplay language of OxideEngine (`.ox` files). Use it to add behaviour to entities (enemies, doors, pickups, rules of a level) with components, states, tasks and events, to fix Tarsia compile errors, to attach a script to an entity, or to edit the graph of a Live patch. Use it whenever you read or write a `.ox` file.
---

# Tarsia (`.ox`)

Tarsia is the gameplay language of OxideEngine. A script is a `.ox` file anywhere
under the project's `Content/` folder; it is compiled in milliseconds and reloaded in
the running game when you save it, also during Play, without restarting the game and
without losing the state of the level. Heavy systems (physics, rendering, navmesh) stay in Rust; Tarsia
calls them.

## The loop

1. Write or change the `.ox` file under `Content/` (or create one with
   `oxide editor content.create kind=script name=Door folder=scripts`).
2. Check it: `oxide tarsia check --json` (the whole project) or
   `oxide tarsia check scripts/door.ox --json`. Every diagnostic has a file, a line and a
   message. Fix every error before going on.
3. With the editor open the saved file is reloaded in the game by itself. Read
   `oxide editor log.read min_level=warn` to confirm, or to see runtime errors.
4. Look at the result: `oxide editor play.start`, then make happen what the script waits for
   (`oxide editor play.key key=KeyW seconds=1` walks up to the door);
   `oxide editor entity.components entity=<id>` shows the script's fields and its current
   state; `oxide editor editor.screenshot path=<file.png>`.

`oxide tarsia graph <file.ox> --json` prints the states and transitions of a file,
which is a quick way to check that a state machine has the shape you meant.

## Attaching a script to an entity

A script runs on an entity through the `TarsiaScript` component: `script` is the path
of the file in `Content/`, `component` the name of the `component` in it (empty: the
first one). Its fields appear in Details and their values are saved in the level.
Find the exact type name with `oxide editor component.types`, then:

```powershell
oxide editor component.add entity=<id> component=<TarsiaScript type path>
oxide editor entity.set_field entity=<id> component=<TarsiaScript type path> path=.script value=scripts/door.ox
oxide editor entity.set_field entity=<id> component=<TarsiaScript type path> path=.component value=Door
```

Then save the level with `oxide editor scene.save path=<level>`.

## The language in one page

Blocks use braces; semicolons are not needed. Comments are `//`; `///` documents a
field and becomes its tooltip in Details.

```rust
/// A door that opens when the player comes near, then closes again.
component Door {
    /// How far the player must be for the door to open.
    @range(0.0..20.0) @unit("m")
    reach: float = 3.0
    @unit("m")
    lift: float = 2.5
    open_time: Duration = 1.2s

    private closed_at: vec3? = none

    fn player_near() -> bool {
        if let player = find_single(Player) {
            return distance(Transform.position, player.Transform.position) <= reach
        }
        false
    }

    initial state Closed {
        closed_at = Transform.position
        when player_near() {
            become Opening
        }
        wait forever
    }

    state Opening {
        let start = Transform.position
        for t in over(open_time, ease: cubic_in_out) {
            Transform.position = start + vec3(0.0, 0.0, lift * t)
        }
        wait 3s
        become Closing
    }

    state Closing {
        let start = Transform.position
        let goal = closed_at ?? start
        for t in over(open_time, ease: cubic_in_out) {
            Transform.position = start + (goal - start) * t
        }
        become Closed
    }
}
```

| Construct | Meaning |
|---|---|
| `component Name requires NavAgent { … }` | Data (fields, shown in Details) and behaviour of an entity. `requires` names components the entity must have |
| `system Name { … }` | Lives in the level, not on an entity: level rules, waves, timers. `on tick(dt: Duration) { … }` for work on many entities |
| `name: type = default`, `private name: …` | A field. `private` fields are not shown in Details. `@range(a..b)`, `@unit("m")` describe it for Details |
| `initial state A { … }`, `state B(x: entity) { … }` | Exclusive states; the body runs as a task |
| `become B(x)` | Leaves the state (its tasks are cancelled, its `defer` blocks run) and enters another. Never returns |
| `when cond { … }` | Checked every tick while the state runs; usually holds a `become` |
| `sustained cond { … }` | Runs the body while `cond` holds, stops it as soon as it does not |
| `wait 1.5s`, `wait tick`, `wait until cond`, `wait forever` | Suspends the task on game time (stopped while the game is paused) |
| `race { … }`, `sync { … }` | Run branches together: until the first ends / until all end |
| `defer { … }` | Runs when the block is left for any reason |
| `for t in over(1.2s, ease: cubic_in_out)` | One step per tick, `t` from 0 to exactly 1 |
| `for x in list { … } else { … }` | `else` runs when the list is empty. Adapters: `.enumerate()`, `.take(n)`, `.shuffled()`, `.cycled()`, `.filter(…)` |
| `for e in entities with mut Transform, Spinner without Dead within r of pos` | Query of the world; `within` uses the spatial index |
| `fn f(a: float) -> float`, `task t() requires NavAgent`, `pub` | Functions and tasks; `pub` exports them; tasks cannot be recursive |
| `use bots.vision.can_see` | Imports from another file: `Content/bots/vision.ox` is module `bots.vision` |
| `event Hit(amount: float)`, `send Hit(5.0) to target`, `on Hit(amount) { … }` | Fire-and-forget messages |
| `interface I { request Claim(by: entity) -> int }`, `ask Claim(self) from other`, `on Claim(by) -> int { … }` | Messages with a reply |
| `spawn Orc { position: p, speed: 3.0, Health.current: 50.0 }` | An instance of an Actor (`.oxactor`) by name: its place, the exported fields of its script, the fields of its Rust components. Returns the entity |
| `spawn "enemies/orc.oxactor" { … }`, `spawn (kind) { … }` | The same by path, or from a field `kind: actor = "enemies/orc.oxactor"` that Details fills |
| `spawn { Transform(position: p), Spark(life: 0.4s) }`, `despawn(e)` | An entity made of components; remove an entity |
| `T?`, `none`, `if let x = e`, `let x = e else { return }`, `e?`, `e ?? d` | Optional values; there is no null |

Types: `bool`, `int`, `float`, `string`, `vec2`, `vec3`, `vec4`, `quat`, `color`,
`Duration` (`1.5s`, `200ms`, `tick`), `Angle` (`90deg`, `0.5rad`), `entity`, `actor`, lists
`[T]`, maps `{K: V}`, `struct`, `enum`. Lists, maps and structs are values: assigning
one copies it.

Reading other entities: `player.Transform.position`; your own components without a
prefix: `Transform.position`, `NavAgent.move_to(point, speed: 3.0)`. Engine calls you
can rely on include `find_single(Component)`, `count(Component)`, `distance(a, b)`,
`lerp(a, b, t)` and `clamp(x, min, max)` on floats, `min`, `max`, `abs`, `sqrt`, `sin`, `cos`,
`log(message)`,
`Physics.raycast_any(from, to, ignore: [self])`, `NavAgent.move_to`,
`NavAgent.follow`, and `camera.mode(ThirdPerson | TopDown | PointAndClick, seconds)`,
`camera.follow(entity)`. Do not invent other engine calls: `oxide tarsia check` reports
unknown components and variables, but a call to a function that does not exist can
pass the check and simply do nothing in the game. Use the calls listed here, the ones
already used in the project's scripts, and functions you write yourself.

## Rules that save time

- **Z is up.** Heights are `.z`; an offset upwards is `vec3(0.0, 0.0, h)`. X is
  forward, Y is right, units are metres.
- **Every `loop` needs a `wait`.** A loop that never waits uses up the instruction
  budget of the tick: the engine stops that component and reports file and line.
- **Tasks cannot call themselves**, directly or through other tasks. Plain `fn`s can.
- **Everything runs on a fixed tick** (60 per second) in a fixed order: reads of other
  entities see the state at the start of the tick, and `send`, `spawn` and `despawn`
  take effect after it. The result is the same on any machine.
- **Saving keeps the game running.** Fields keep their values when their name and
  type stay the same. A component whose code did not change goes on from where it is; one
  whose code changed starts again the state it is in, from its first line (from the initial
  state when that one is gone or takes parameters). Write states that can start twice: keep
  what must be done once in a field.

## Live patches

A `patch` (also a `.ox` file) turns music, the clock and controllers into values for the
scene: `signal` declares a value, `bind` writes it into a field. Its node graph can be
edited without rewriting the text:

```powershell
oxide tarsia nodes --json                       # the operators a graph can use
oxide tarsia graph <file.ox> --patch <name> --json
oxide tarsia edit <file.ox> edit=connect from=s:swell to=b:0/value pin=b --patch <name>
oxide tarsia edit <file.ox> edit=set_value node=s:kick/value pin=release value=200ms --dry-run
```

`oxide --help` lists every `edit=` operation.

For driving the editor itself (levels, entities, Play, screenshots), see the
`oxide-editor` skill.
