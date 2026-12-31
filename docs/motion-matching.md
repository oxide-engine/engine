# Motion matching

Instead of states and transitions made by hand, several times a second the engine looks in some minutes of recorded movement for the
pose that best continues the one on the screen towards where the character is going (issue #203). Starts, stops and turns come by
themselves, if they are in the recordings. It is a node of the [animation graph](animation.md): locomotion can use it while jumps and
attacks stay ordinary states, and layers, look-at and feet go on top of it as on any pose.

The code: `crates/oxide_animation/src/matching.rs` (the set and the search, nothing of Bevy's ECS), the node in `graph.rs`, where the
character goes in `locomotion.rs`.

## Try it

The template **Motion Matching** (`oxide new --template motion_matching`) has all of it at work: a player that walks, runs and sneaks with one
node, and six people who share a set and walk each in their own way. In a project of yours:

1. Add the clips to an `.oxanim` as usual, with **Retarget** if they were made for another skeleton and **Root motion** if they have to
   move the character. The graph needs its `root_bone`.
2. In *Clips*, **+ Motion Set** takes all of them; in the Inspector take out what does not belong.
3. In the graph add **Motion Matching** and connect it, better through a **Feet on the Ground**, which holds the feet still.
4. **Try It**, in the Inspector of the node, sends the character of the preview ahead, back, to the sides, faster, turning. Under it is what
   plays and why. In the level, **Show › Motion Paths** draws where the character wants to go (white) and where the clip takes it (orange).

A character with `CharacterAnimation` (the players, the Actor *Character*) already says where it goes. `strafes` is for who looks where it
aims and walks sideways.

## The recordings

Minutes of continuous movement are better than many short loops: standing, walking and running at some speeds, starts, stops, turns to both
sides, turning back. What is not there cannot be found: with a walk and a run and nothing in between, the change is a blend.

- Motion capture: any humanoid that the retarget knows, those of BVH files too once they are a glTF or an FBX.
- [Text to Animation](text-to-animation.md): `batch` makes a list of starts, stops and turns in some minutes.

**Tags** give a name to a part of a clip: `crouch`, `tired`. In the node a tag goes with a parameter: while it is on only those parts are
used, while it is off only the others. The tag `never` is for the parts to play through but not to jump to: a stumble, the cut of a recording.

## In the file

```ron
clips: [
    (name: "walks", source: "movement/walks.glb#walks", looping: false, retarget: true, root_motion: true),
],
motion_sets: [(
    name: "Walks",
    clips: [(clip: "walks", from: 2.0, to: 95.0, tags: [(name: "never", from: 40.0, to: 42.5)])],
    // The moments ahead when the way is compared, and how much each thing counts.
    ahead: [0.33, 0.67, 1.0],
    weights: (feet_position: 0.75, feet_velocity: 1.0, hips_velocity: 1.0, path_position: 1.0, path_direction: 1.5),
)],
graph: (
    nodes: [
        (name: "Legs", node: MotionMatching(set: "Walks", every: 0.1, blend: 0.2, keep: 0.2, stretch: 0.15, rules: [(tag: "crouch", param: "crouched")])),
        (name: "Feet", node: FootIk(pose: "Legs", hold: 0.15)),
    ],
    output: "Feet",
),
```

`feet` (two bones) and `hips` of a set are found by their names; a creature with other names writes them.

## How it works

**The set.** When the graph is compiled, each clip becomes 30 rows a second of 27 numbers, seen from the character: where the feet are and how
fast they go, how fast the hips go, and where the character will be and look at the three moments ahead. Each group of numbers is brought to
the same size, then multiplied by its weight. The way ahead is smoothed: the sway of the steps is not a wish.

**Where it goes.** The speed and the direction of the character go to the ones that are wanted as a spring without bounces (`Steering`): from
the input of a player, of a path or of the game it is the same; the others in a match want to go as they go. Who is moved by its clips is asked for the speed that it *should* have by now,
held back by the real one: against a wall it stops.

**The search** is every `every` seconds, and at once when what is wanted changes. The row wanted has the pose of the row that plays, the speed that the
character will have after the blend, and the way ahead. It is compared with all the rows; blocks of 16 and of 64 rows have the bounds of their
numbers, and those that are already too far are skipped. What plays goes on unless another row is closer by `keep`, and by a little anyway: who stands still does not go from a pose to one as good. The rows played in
the last 0.7 seconds are not taken again: without this a character starts, and starts, and starts.

**The jump** is absorbed by inertialization in `blend` seconds, the movement of the root too.

**Who moves the character.** With root motion the clips do, and turn it: the controllers of the engine leave them four fifths of the turning
and keep the rest, so that it goes exactly where it is asked. Without, the game does, and the clips stretch by `stretch` to follow its speed.

**The feet.** For each clip the engine knows when a foot stands still. *Feet on the Ground* holds it there, in the world, until the pose is farther
than `hold`, then lets it go back. It works for every graph, not only here (see [animation.md](animation.md)).

**What the set does not have.** What is wanted beyond what anybody does in the set (faster, more to the side) counts as the closest that
somebody does: otherwise it would weigh the same on all the rows and hide how they differ. In a group of numbers that hardly varies
(5 cm, 0.2 m/s) the little that it varies does not count. The last moments of a clip that does not loop, shorter than the way ahead, are jumped to only when there is nothing else.

## Numbers

`cargo run -p oxide_animation --example matching_bench -- --content <Content> --graph <.oxanim>` plays a script of 33 seconds: stand, walk, turn, run,
turn back, stop. Here with 11 minutes of the *Neutral* style of the 100STYLE Dataset on the Mannequin, on 2026-12-31:

| | moved by the clips | moved by the game |
|---|---|---|
| the foot that carries slides, median (cm/s) | 6 | 6 |
| the same, for the blend space of the Mannequin | | 9 |
| the same, for the recordings played as they are | 3 to 10 | |
| from the input to the movement, on average | 0.75 s | 0.3 s (the time of the game) |

And with 134 seconds that [Text to Animation](text-to-animation.md) made from 19 lines of text, walking at 1.2 m/s and running at 3: the foot slides
12 to 14 cm/s at the median, 15 with the blend space, and the character answers in 0.6 s. *Hold within* alone takes the blend space from 20 to 15.

The player of the template has 61 clips made from text, 7 minutes, chosen by `tools/motion_matching/judge.py` among two to four takes of each. Walking at 1.4 m/s
and running at 3.6 the foot that carries slides 16 cm/s at the median, 21 with the blend space of the Mannequin; the character answers in 0.4 to 0.6 s,
and stops in 0.9.

| cost | |
|---|---|
| 11 minutes: 19,700 poses | 2.9 MB, and 5.3 MB of clips |
| loading them, with the retarget | 0.12 s |
| a search in 18,000 poses | 33 µs, one core |
| a frame with 200 characters | 2.1 ms on all the cores: as with a blend space (1.9 ms) |

Only parts of twelve of these recordings are in the repository, in the template: *The 100STYLE Dataset*, Ian Mason, Sebastian Starke, Taku Komura, CC BY 4.0 (zenodo.org/records/8127870).

## What there is not

- Mirrored clips: turns to both sides have to be recorded, or generated.
- Learned motion matching, which replaces the set with a network: a set of ten minutes takes 3 MB, there is no need yet.
- Choosing poses for what is in the way: an obstacle, a step.
