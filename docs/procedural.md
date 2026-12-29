# Procedural content

A wood of a hundred thousand trees is not placed by hand, and not kept as a hundred thousand
objects. A **Procedural Graph** (`.oxproc`) says the rules: points at random on the ground, not
where it is steep, not on the road, a pine or an oak on each, bushes around them. An object of the
level with a graph (**Procedural Content**) fills an area with what the graph makes. Change a rule,
move the area or paint the landscape, and the wood follows.

- [The graph](#the-graph)
- [In the level](#in-the-level)
- [How it is worked out](#how-it-is-worked-out)
- [In the editor](#in-the-editor)
- [From the command line](#from-the-command-line)
- [In code](#in-code)
- [What it does not do yet](#what-it-does-not-do-yet)

## The graph

A graph is made of nodes: what comes out of one goes into others. Three things go through the
links: **points** (a place, a rotation and a size, and a number of its own from which every random
choice about it comes), **shapes** (a part of the ground) and **numbers**.

| Category | Nodes |
|---|---|
| Points | **Scatter** (at random, never nearer than a distance), **Grid** (rows, as in an orchard), **Along a Spline** (lamps, fences), **Around Points** (bushes under the trees) |
| Choose | **Slope**, **Height**, **Landscape Layer** (where a layer is painted, or where it is not), **Patches** (groves and clearings), **Chance**, **Inside / Outside a Shape**, **Keep Apart**, **Away from Points**, **Join** |
| Change | **Vary** (turn, tilt, size, place, height at random), **Follow the Ground**, **Put on the Ground** |
| Shapes | **This Area**, **Circle**, **Strip along a Spline** (a road, the banks of a river), **Inside a Spline**, **Join / Cut Shapes** |
| Numbers | **Parameter**, **Math** |
| Results | **Place Models** |

A graph can have several **Place Models**: each has its models with how often each one is taken, how
far they are seen from, whether they are solid and whether they throw shadows.

Each node keeps or drops a point there and then. There is no hidden density that a node at the end
turns into fewer points: the number under each node is how many points come out of it, and the ones
that are not there any more are gone.

A **Parameter** is a number that the graph leaves to who uses it: the same wood can be thick in one
place and thin in another. It is always between its *Smallest* and its *Largest*, whoever writes it: a
default beyond them becomes the nearest of the two.

The file is text, one line for each node and one for each link, so two people who change different
nodes do not meet in git:

```ron
(
    version: 1,
    nodes: [
        (id: 1, kind: "scatter", pos: (0.0, 0.0), set: {"spacing": Number(6.0)}),
        (id: 2, kind: "slope", pos: (260.0, 0.0), set: {"to": Number(25.0)}),
        (id: 3, kind: "models", pos: (520.0, 0.0), set: {"models": Models([(model: "models/pine.glb", weight: 2.0), (model: "models/oak.glb", weight: 1.0)])}),
    ],
    links: [
        (from: (node: 1, pin: "points"), to: (node: 2, pin: "points")),
        (from: (node: 2, pin: "points"), to: (node: 3, pin: "points")),
    ],
)
```

## In the level

**Add › Environment › Procedural Content**, or a graph dragged from the Content Browser into the
viewport. The object has:

- **Graph**: the `.oxproc`.
- **Seed**: another number gives another result of the same kind.
- **Size**: the sides of the area, with the object in the middle. It turns with the object. An
  object that has a **spline** too fills the inside of the spline when it is closed (an orchard, a
  field) and the ground along it when it is open, as wide as the second number (the trees of an
  avenue, the lamps of a road). The nodes about splines use that one where no other is chosen.
- **Parameters**: the numbers that are not as in the graph.

What a graph makes is not an object of the level: it is not in the Outliner and it is not saved. A
click on a tree selects the object that made it. The file of the level has one object, however many
trees there are. **F** frames the whole area, from above.

It is drawn by Facet as copies of a few meshes, so what counts is what is on the screen. In a
[large world](large-worlds.md) the object belongs to the whole level and is always there; what it
makes comes and goes with who looks.

**Convert to Objects** (the button next to *Parameters* in Details, or the menu of the object in the
Outliner) puts an ordinary object in the level for each model, in a folder with the name of the
object, which goes away: from there one goes on by hand. It takes the whole area, also what is made
only around who looks, up to 20,000 objects; Ctrl+Z brings the graph back.

**Collisions** are there near what moves, and only there: the trees within some thirty metres of a
character, a vehicle or a thrown stone are solid, and further ahead of the fast ones. A wood of a
hundred thousand trees costs the physics as much as a grove. In multiplayer the server does the same
around every player.

## How it is worked out

A square of the world at a time, by background threads, the nearest to who looks first. Models that
are seen from anywhere come in squares of 256 m, all of them; those with a distance come in smaller
squares, only around who looks.

Two things make this possible:

- **A point is born from where it is.** Its random number comes from the seed, the node and its
  place, never from the points made before it. Any square, worked out alone, in any order, by any
  thread, on any computer, has the same points it has in the whole.
- **Each node says how far it looks.** *Keep Apart* has to know the points a few metres outside of
  its square: what is before it is worked out as much beyond the edge.

So a change makes again only the squares it can touch. When the area moves, the squares that were
inside before and after stay as they are. When the landscape is painted or sculpted, the squares
whose ground is the same (their samples are compared, not a date) are not made again. What was there
stays in view until there is something in its place.

| Console variable | What it does |
|---|---|
| `procedural.at_once` | How many squares are given to the background threads at the same time (48) |
| `procedural.distance_scale` | Multiplies the distances up to which models are seen (1) |

## In the editor

A double click on a graph opens its window. Right-click (or drag a link into the void) for the
search of the nodes: it offers those that fit what is pulled. **F** frames, **C** puts a comment
around what is selected, **Ctrl+C / V / D / Z** as everywhere, **Alt+Click** on a pin or on a link
disconnects. Models can be dragged in from the Content Browser.

Every change is written at once and the level follows. In the corner of each node there is how many
points come out of it in the open level, and a node with something wrong is red and says why: an
input that needs something, a spline that the level does not have, a layer that the landscape does
not have.

**Show Points** (P) draws in the level the points that come out of the selected node: a pin for
each, with a line towards where it faces, in the 256 metres around what the camera looks at. Select
one node after the other to see which of them takes away the trees that are missing. For this it
helps to have the graph in a window of its own, beside the viewport (the button on its tab).

## From the command line

| Method | What it does |
|---|---|
| `procedural.nodes` | The library: every node with its inputs, properties and what comes out |
| `procedural.get { path }` | A graph, what is wrong with it, its parameters |
| `procedural.set { path, graph }` | Writes a graph, from its text or from JSON |
| `procedural.edit { path, edits }` | Adds, sets, links, moves and removes nodes: all of them or none |
| `procedural.state` | What every object made: models, squares that wait, problems, points and time of each node |
| `procedural.convert { entity }` | Convert to Objects |
| `procedural.show { path, node }` | Show Points: those that come out of a node; without a node they go away |

A wood in one call:

```
oxide editor procedural.edit '{ "path": "nature/wood.oxproc", "edits": [
  { "add": { "kind": "scatter", "as": "all", "set": { "spacing": 6 } } },
  { "add": { "kind": "slope", "as": "gentle", "set": { "to": 25 } } },
  { "add": { "kind": "models", "as": "trees", "set": { "models": ["foliage/pine_a.gltf", { "model": "foliage/ash.gltf", "weight": 0.5 }] } } },
  { "link": { "from": "all", "to": "gentle" } },
  { "link": { "from": "gentle", "to": "trees" } }
] }'
```

`content.spawn { "path": "nature/wood.oxproc" }` then puts it in the level, as a drag from the
Content Browser does.

## In code

The crate `oxide_procedural` does not know Bevy: a `Graph`, a `Setup` (the area, the seed, the
parameters, the splines) and somebody who knows the ground (`trait World`) are enough to run a square
of it, in a tool or in a test:

```rust
let (plans, problems) = Plan::all(&graph, &Arc::new(setup));
for plan in &plans {
    let made = plan.run(&ground, Area::new(Vec2::ZERO, Vec2::splat(256.0)))?;
    for placed in made.placed { /* placed.model, placed.point */ }
}
```

In a game, an entity with `ProceduralContent` is all there is to it.

A node is a function from a square and its inputs to points, in `nodes.rs`, with its line in the
library. It must take every random choice from `job.chance(point)`, and say with `.reach(…)` how far
it looks around itself.

## What it does not do yet

These are in issue #163, in this order: a click that takes one tree out or moves it and is
remembered, graphs inside graphs, Actors in the place of models, points along the walls of a
building, blocks of a city between its roads.

The characters of the [navigation](gameplay-framework.md) do not know the trees: they walk around
them only by feeling them. Trees that must be known go in the level as objects (Convert to Objects).
