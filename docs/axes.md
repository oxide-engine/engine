# Axes of the world

**X forward, Y right, Z up. Metres.** The axes of another engine (which counts in centimetres): a left-handed space. Every number a person or a script sees follows them: transforms in Details, levels, Rust and Tarsia gameplay code, the control API.

A positive rotation around Z turns right (from X towards Y). A rotation is written as roll X, pitch Y, yaw Z and applied in that order (`EulerRot::ZYX` in glam).

## How it lives with Bevy

Bevy is right-handed with Y up. We do not patch it and we do not convert back and forth every frame:

1. **The numbers are plain.** Transforms, `cross`, quaternions, Rapier and the shaders compute on X, Y and Z as always. Triangles keep facing outwards counter-clockwise *by the numbers* (`(b - a) × (c - a)` is the normal).
2. **Cameras mirror the picture.** `oxide_render::axes::AxesPlugin` flips the x of the projection of every `Camera3d` after Bevy computes it and sets `Camera::invert_culling`. `world_to_viewport`, `viewport_to_world`, picking, motion vectors, light clusters and depth reconstruction follow, because they all use that matrix.
3. **What comes from outside is converted once, when it enters.** glTF and GLB at import (`oxide_import`), splats at import, vector fields when read, the meshes Bevy generates with `.z_up()` / `.from_y_up()`.

The crate `oxide_axes` (glam only) holds the constants and the conversions; Bevy code finds them, with the Bevy side, in `oxide_render::axes` and `oxide_runtime::axes`.

## Two kinds of entities

| | Front | Top | Turn with |
|---|---|---|---|
| **Bodies**: characters, props, models, emitters | local +X | local +Z | `axes::facing(direction)` |
| **Lookers**: cameras, lights, projectors, lasers, anything Bevy draws along its -Z | local -Z | local +Y | `axes::look(direction)`, `axes::look_angles(yaw, pitch)`, `Transform::looking_at(target, UP)` |

- `Transform::forward()` is the direction of a looker, **not** of a body: for a body use `axes::front(rotation)`.
- `Transform::right()` is the **left** of a camera's picture: use `axes::look_right(rotation)`.
- By the numbers `right = up × forward` (Bevy has `forward × up`).
- A camera with no rotation looks straight down. `LOOK_FORWARD` looks along X.

## Conversions

| From | To the engine |
|---|---|
| glTF, Bevy's meshes (right-handed, Y up, front +Z) | `(x, y, z) → (z, -x, y)`, `oxide_axes::y_up` |
| The engine before 2026-12-12 (right-handed, Y up, forward -Z) | `(x, y, z) → (-z, x, y)` |
| Cubemap texel directions (left-handed, Y up, forward +Z) | `(x, y, z) → (z, x, y)` |

Both of the first two are reflections, so converting a mesh means: positions, normals, tangents **and** the sign of `tangent.w`, the winding of the triangles, joints and their bind matrices, animation tracks (a rotation `(x, y, z, w)` becomes `(-z, x, -y, w)`, a scale `(z, x, y)`). A light or camera node inside a converted file gets the rotation `y_up::LOOK`.

## Things that bite

- `Cuboid`, `Plane3d`, `Cylinder`, `Capsule3d`, `Cone`, `Torus`… from Bevy are Y up and, in our world, inside a mirror: always `.z_up()`. `Cuboid::from_size(y_up::size_back(size)).z_up()` has the sizes of `size` along our axes. `Plane3d` becomes the ground, `Rectangle` a panel whose front is +X.
- Rapier's cylinders and cones stand along Y: rotate them inside a compound. Height fields too, but inside a compound they answer rays and make no contacts: they go on a child entity that is turned. Capsules have `capsule_z`.
- A material with its own pipeline culls with `axes::cull_mode_for(key, side)`. A pipeline that is not a Bevy material and culls must look at `ExtractedView::invert_culling`.
- `@builtin(front_facing)` says the opposite in a mirrored view (`view.clip_from_view[0][0] < 0.0`). Bevy's `winding_corrected_front_facing` is corrected by `AxesPlugin`.
- `view.clip_from_view[0][0]` is negative: `abs()` where a size is meant.
- Cameras that render for a computation (faces of a cubemap, Patina's cards) carry `axes::Unmirrored`, and what they write must be read back with the same convention.
- The right of the screen in world space is `-view.world_from_view[0].xyz`.
- Bevy ignores `Camera::invert_culling` in the prepass and in the deferred pass: `AxesPlugin` adds it to the key of the pipelines.
- A standard cubemap (front +Z, top +Y) is used as it is, with its front towards +X: the conversion is in the sampling (`axes::cube_direction`, `.yzx` in the shaders). Baked probes are standard cubemaps too.
- A decal projects along its local −Z; the top of its picture is local +X and the right is +Y, so on the ground without a rotation it reads looking forward. The scale is X = height of the picture, Y = width, Z = depth.
- The View space of the material graphs has X to the right of the picture: `material_graph::core::wesl::VIEW_FROM_WORLD`.
- Spatial audio (kira) and anything else that hears left and right is right-handed: hand it positions through `y_up::point_back` and rotations through `y_up::rotation_back`.
- Heights are `.z`, the ground is `.xy` (it was `.y` and `.xz`).

## Checking by eye

`cargo run -p oxide_render --example axes_demo -- --screenshot out.png`: green bar on the right, blue at the top, red going away, the letter F readable on the card that faces the camera.
