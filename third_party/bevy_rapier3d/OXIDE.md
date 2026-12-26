# bevy_rapier3d, with one change

`bevy_rapier3d` 0.37.0 as published on crates.io (Apache-2.0, by
[Dimforge](https://github.com/dimforge/rapier)), without its examples, assets and
development dependencies. The engine and the project templates put it in the place of the
published one with `[patch.crates-io]`; opening a project in the editor adds the line where
it is missing.

A game that uses `bevy_rapier3d` itself (for joints, for instance) must have the line too:
the types of two copies of the crate are different types.

## What changes

`writeback_rigid_bodies` in `src/plugin/systems/rigid_body.rs`, marked `Oxide:`.

After each step it writes the position of a body in its `Transform`, which is local to its
parent. It took the inverse of the parent apart into scale, rotation and translation and
applied the scale first and the rotation after: the inverse of a turned and scaled parent
needs the opposite order. A body under a parent turned by 90° and scaled was written in
another place at each step, and flew away. The point now goes through the whole inverse
matrix.

Outside the crate it cannot be done well: rapier keeps the transform it wrote in a private
map, and one that is not exactly that counts as moved by the game, which sets the body again
and wakes it up at each step.

The test is `a_body_under_a_turned_and_scaled_parent_falls_straight_down` in `oxide_physics`.

## Until when

Until a version of `bevy_rapier3d` writes the right place. When the engine moves to another
version, look at `writeback_rigid_bodies` there: with the correction in it this folder and
the `[patch.crates-io]` lines can go.
