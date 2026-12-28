# AI: senses, queries and the tools to see them

An agent needs to know **who is there** and to choose **where to go**. The engine does both:

- **AI Senses** see, hear, remember and tell the team;
- an **AI Query** looks for the best place, or the best object, among many.

They work with the behavior trees, the state machines and the navmesh of the [gameplay framework](gameplay-framework.md), from Rust and from Tarsia. The code is in `crates/oxide_gameplay/src/ai`. The work is followed in #141.

## In five minutes

1. **Add › Actors › AI Agent** puts in the level somebody who sees, hears and walks on the navmesh. Players are seen without doing anything: who has no `AiVisible` and no `AiTeam` gets them at Play, on the team `Players`.
2. Press Play, then **Window › AI Debugger** (`Shift+8`). Choose the agent: what it sees, what it remembers and how sure it is.
3. In the Content Browser, **Create › AI Query**. The window shows the places it finds while you change it. Drag the file into the level and you have a **Query Tester**: move it, and the answer follows, without Play.

## Senses

Components, in Details and in the Add menu:

| Component | What it does |
|---|---|
| `AiSenses` | the eyes, the ears and the memory of an agent: `sight_range`, `sight_angle`, `near_range` (it feels who is this close, behind it too), `eye_height`, `notice_secs`, `hearing_range`, `through_walls`, `memory_secs`, `report_range`, `report_delay` |
| `AiTeam` | the side it is on, by name. Same name: friends. Another: enemies. None: neutral |
| `AiVisible` | agents can see this: `height`, and how much it `stands_out` (crouched or in the dark: 0.5) |
| `AiNoiseMaker` | steps and wheels: a noise while it moves faster than `min_speed` |
| `AiSightBlocker` | hides without being solid: smoke, tall grass. A sphere, larger with the scale of the object |

- **Noticing takes time.** The nearer, the more in front and the more in view somebody is, the sooner. Head, chest and feet are looked at one by one: behind a low wall only the head shows.
- **Noises** come from `AiNoiseMaker` and from the message `AiNoise { by, at, radius }`: a shot, a door. A wall in between leaves `through_walls` of the reach.
- **Memory.** Of who is no longer seen the agent keeps the last place and speed. It is less and less sure, and after `memory_secs` it forgets.
- **Reports.** Who sees an enemy tells the teammates within `report_range`, after `report_delay`.
- **Teams** are all against all, unless the resource `TeamRelations` says otherwise.

What the agent knows is in its `Awareness`:

```rust
use oxide_runtime::gameplay::prelude::*;

fn shoot(agents: Query<(Entity, &Awareness)>) {
    for (agent, aware) in &agents {
        // The enemy that matters most: the nearest in sight, or the one it is surest of.
        if let Some(enemy) = aware.target().filter(|enemy| enemy.in_sight) { /* … */ }
    }
}
```

`Awareness::learn` tells it something the senses cannot know (a shot that hits it says where it came from), `forget` takes somebody away, `looks_towards` turns the head away from the body. The message `AiSensed` says when something changes: `Noticed`, `Lost`, `Heard`, `Told`, `Forgotten`.

The **blackboard** of the agent, if it has one, gets `enemy_known`, `enemy_in_sight`, `enemy_place`, `enemy_distance` and `heard_place`: a behavior tree needs no code to use them.

## Queries

A `.oxquery` file says three things: which places to think of, how to judge them, which one to take.

```ron
// Content/ai/cover.oxquery
(
    note: "A place to hide, close by, from where one can come back",
    generators: [Navmesh(around: Asker, radius: 25.0, count: 60)],
    tests: [
        // The enemy must not see who crouches there.
        (measure: Sight(to: LastKnown, eyes: 0.9, aim: 1.6), keep: Some((max: Some(0.0)))),
        (measure: Path(from: Asker), keep: Some((max: Some(40.0))), score: Some((weight: 2.0, less_is_better: true))),
        (measure: Distance(to: LastKnown), score: Some((range: Some((5.0, 15.0)), curve: Early))),
        (measure: Crowding(of: Friends, radius: 4.0), score: Some((less_is_better: true))),
    ],
    pick: AmongBest(0.1),
)
```

**Generators**: `Grid`, `Ring`, `Navmesh` (points here and there where one can walk), `Objects` (those with a component, for example `PlayerStart`) and `Custom` (a function of the game).

**Tests** measure `Distance`, `Height`, `Crowding`, `Direction`, `Sight`, `Path` or something of the game (`Custom`). `keep` drops the candidates out of a range; `score` gives from 0 to 1 along a curve, and counts as much as its `weight`. A place that cannot be reached is always dropped by `Path`.

**From whom** things are measured: `Asker`, `Target`, `LastKnown`, `Enemies` (those it knows of), `Friends` (where they are and where they are going, so two agents do not choose the same corner), `With("Component")`, `Named("name")` (places given with the question).

**Pick**: `Best`, `AmongBest(0.1)` (one of those within 10% of the best, so that agents do not all do the same), `All`.

### Asking

From a behavior tree, with the answer in the blackboard:

```ron
Sequence([ Query(query: "ai/cover.oxquery", key: "cover"), Action("go_to_cover") ])
```

`Query` succeeds when a place was found and fails when none was good.

From Rust:

```rust
queries.ask(QueryAsk::new("ai/cover.oxquery", "cover").target(enemy));
// Some frames later:
if let Some(best) = queries.answer("cover").and_then(|answer| answer.best) { /* best.place */ }
```

`AiQueries` is a component of who asks. A query can be made in code too (`app.add_query("cover", query)`), and generators and tests of the game are systems:

```rust
app.add_query_test("light", |In(input): In<QueryInput>, lights: Query<&GlobalTransform, With<Lamp>>| {
    input.candidates.iter().map(|candidate| Some(light_at(candidate.place, &lights))).collect()
});
```

From Tarsia: `ai.ask(self, "ai/cover.oxquery", "cover")`, then `ai.waiting` and `ai.answer` ([tarsia.md](tarsia.md)).

### What it costs

The tests that cost little come first, whatever their order in the file; rays and paths are only for the candidates that can still win. The resource `AiBudget` limits a frame: 500 µs for the queries and 200 rays for the senses. With many agents the answers come later; the game does not slow down.

A query makes at most 2000 candidates. Files are read again when they change, also during Play.

## Seeing why

**The Query window** (double click on a `.oxquery`): generators, tests and pick; the places seen from above, coloured from red to green by their score; the list of candidates, with what each test measured and which one dropped the others. The same places are drawn in the viewport.

**The Query Tester** (`AiQueryTester`) asks its query from where it stands, while editing. With a `target` the question is about that object.

**The AI Debugger** (`Shift+8`): the agents with their team and what they are doing. Of the chosen one, who it knows and why it does not see them (a wall, smoke, out of the angle), its blackboard, its state, the nodes of its tree, its last queries. The last 20 seconds are kept: pause and go back to when it chose. The top line says what queries and senses take of each frame.

**Show › AI** in the viewport: Senses (the cone, the hearing range, lines to who is seen and to what stops the sight), Memory (the last known places), Noises, Queries; for the selected agent or for all of them, while editing and during Play. The range and the angle of the sight have handles.

From the command line:

```powershell
oxide editor ai.query.get path=ai/cover.oxquery
oxide editor ai.query.run path=ai/cover.oxquery entity=<id>      # every candidate, with the reasons
oxide editor ai.debug entity=<id> ago=3                          # what it knew three seconds ago
oxide editor viewport.show ai_sight=true ai_all=true
```

## In a multiplayer game

Senses and queries run where the match is decided: on the server, or on the machine that hosts ([multiplayer.md](multiplayer.md)).

## Not done yet

- Moving the bots of our shooter from their own code to this: it is how the numbers will be tuned.
- Touch and damage as senses: `Awareness::learn` is the way for now.
