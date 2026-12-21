# Cameraman: the camera rig

`Cameraman` is the camera of the gameplay framework (`oxide_gameplay::cameraman`, in the prelude). One component on a camera covers the views most games need, and moves between them smoothly:

| Mode | Like | The player |
|---|---|---|
| **Third Person** | Unreal's Spring Arm on a character | WASD moves the character relative to the camera; the mouse orbits, the wheel zooms |
| **Top Down** | the camera of a strategy game (RTS, city builder, tactics) | WASD, the arrows and the edges of the screen pan; Q/E or the middle mouse rotate; the wheel zooms |
| **Point and Click** | Top Down, plus clicks on the ground | a click on the ground walks the character there |

It replaces `ThirdPersonCamera`. The name comes from a friend of the project who asked for "a Spring Arm, but smarter, that also does top-down".

## Using it

Add **Cameraman** to the camera (Details, + Add Component). With the defaults it follows the player in third person: the first entity with a `ThirdPersonController` (else a `FirstPersonController`, else the `PlayerPawn`). `target` names another entity of the level to follow.

Change `mode` and the camera moves to the new view over `transition_seconds`. That works from everywhere, because the rig notices the change:

- **Details**: the Mode buttons (during Play, the change shows at once);
- **Rust**: `cameraman.mode = CameraMode::TopDown`, or the `CameramanCommand` message to choose the time or the target;
- **Tarsia**: `camera.mode(TopDown, 1.5)`, `camera.follow(self)` (see [tarsia.md](tarsia.md));
- **BRP and the CLI**: `oxide.camera.mode`, `oxide.camera.target`, `oxide.camera.click`, `oxide.camera.state` (below).

## The component

`mode`, `target`, `transition_seconds` and `transition_curve` are on top; the settings of each mode are in a group of their own (`third_person`, `top_down`, `point_and_click`). The Details panel shows only the groups of the current mode, and every field has a tooltip. The fields that change while playing (the orbit's yaw and pitch, the arm length, the top-down focus and zoom) are live state: they can be set from Details, BRP or code, and the rig carries on from there.

### Third Person (`third_person`)

The camera hangs at the end of an arm that starts at the **pivot**: the target's position plus `target_offset` (world axes, Z up: the height of the shoulders). The arm points back from where the camera looks; `socket_offset` moves the camera at its end in the picture's axes (X forward, Y right, Z up): `(0, 0.5, 0)` is an over-the-shoulder view.

- **Orbit**: `yaw_degrees` (0 looks along +X, positive turns right), `pitch_degrees` (negative looks down) within `min_pitch_degrees`…`max_pitch_degrees`, `sensitivity` in radians per pixel. The mouse is captured, as before.
- **Zoom**: `arm_length` within `min_arm_length`…`max_arm_length`, `zoom_step` (fraction per wheel step).
- **Collision**: with `collide` on, a sphere of `probe_radius` is swept from the pivot to the camera against the physics world (`PhysicsQuery::shape_cast`, the target and sensors excluded). The camera stops where the sphere touches, so it never goes through walls. Like Unreal's arm it comes in at once and goes back out smoothly (`collision_recovery_speed`).
- **Lag**: `position_lag_speed` smooths the pivot (the camera trails a running character, at most `max_lag_distance` behind); `rotation_lag_speed` smooths the arm's rotation. Both are speeds in 1/s of an exponential approach (as Unreal's CameraLagSpeed); 0 turns them off.
- `fov_degrees`: the field of view (vertical).

### Top Down (`top_down`)

The camera looks at a **focus** point on the ground from above. `zoom` goes from 0 (close) to 1 (far) and drives both the distance (`min_distance`…`max_distance`) and the tilt (`near_pitch_degrees`…`far_pitch_degrees`): close it looks more across the ground, far more straight down, as in strategy games.

- **Follow or free**: with `follow_target` on the focus is the target (the character is still moved by WASD in Top Down; in Point and Click by clicks). With it off the camera is free (RTS): WASD and the arrows pan, and so does the mouse at the edges of the window (`edge_scroll`, `edge_size` as a fraction of the window). The focus is `focus` (live); turning `follow_target` off during play leaves the view where it is.
- **Speeds**: `pan_speed` is in metres per second at 20 m of distance and grows with the distance, so the picture slides at the same pace at every zoom. `rotate_speed_degrees` for Q/E, `drag_sensitivity` (degrees per pixel) while the middle mouse is held, `zoom_step` per wheel step, `smoothing` (1/s) for the focus, the zoom and the yaw.
- **Bounds**: with `use_bounds` the focus stays within `bounds_min`…`bounds_max` (X and Y of the world).
- `yaw_degrees` (live) and `fov_degrees`.

### Point and Click (`point_and_click`)

The view is the one of Top Down (its settings apply). A click with the left button on the ground walks the target there:

- the click is a ray from the camera through the cursor against the physics world (the target and sensors excluded);
- the character walks along a path on the navmesh (`CurrentNavMesh`, generated from the static colliders) when there is one and the point is reachable; otherwise **in a straight line, and it stops on obstacles**: when it has not been able to move for `stuck_seconds` it gives up. A straight line does not go around a wall: levels for point and click need the navmesh, which the engine builds by itself;
- it walks at `move_speed` (m/s) and turns at the `turn_rate` of its `ThirdPersonController` (or 12/s), writing `CharacterInput` (or the `Transform`, without a character controller);
- `marker`: a ring shows where it was clicked (`marker_color`), and fades out when the character arrives.

WASD does not move the character in this mode; with `follow_target` off it pans the camera.

## Transitions

When the mode (or the target) changes during play, the rig takes the current pose of the camera (position, rotation, field of view) and blends it into the pose of the new mode over `transition_seconds`, along `transition_curve` (Smooth by default; see [curves.md](curves.md)). The new mode keeps updating during the blend, so the camera lands exactly where the new mode puts it, even with the character moving. The new mode starts with the yaw of the camera, so the view does not spin, and a free top-down camera starts above the target. The first frame of a level has no blend.

A blend is a straight line between the two positions: with very different poses it can cross a wall for a moment.

This is between the views of one Cameraman. To go to another camera of the level (a fixed one, a [Camera Rail](camera-rail.md)) and back there is `ViewCommand`.

## Input

The actions are input actions like the controllers' ones, so they can be rebound, used with a gamepad and injected with `oxide.input.inject`:

| Action | Default | Used by |
|---|---|---|
| `character.look`, `character.zoom` | mouse, wheel | Third Person |
| `camera.pan` (2D) | WASD, arrows, left stick | Top Down and Point and Click, when free |
| `camera.rotate` (1D) | Q/E | Top Down, Point and Click |
| `camera.orbit` + `camera.drag` | middle mouse + mouse | Top Down, Point and Click |
| `camera.zoom` (1D) | wheel | Top Down, Point and Click |
| `camera.click` | left mouse | Point and Click |

The `camera` context is on while a Cameraman is in Top Down or Point and Click, `camera.pan` (context `camera_pan`, above `character`) only while it is free, so WASD then pans instead of walking. The mouse is captured only in Third Person.

## BRP

Constants in `oxide_protocol::gameplay::methods`, parameters in the same module. `camera` (the entity bits) is optional everywhere: without it, every Cameraman.

| method | parameters | reply |
|---|---|---|
| `oxide.camera.state` | none | for each Cameraman: `entity`, `mode`, `target`, `blending` (0..1 or null), `position`, `rotation`, `fov_degrees`, `arm_length` (after collision), `destination` |
| `oxide.camera.mode` | `{"mode": "third_person" \| "top_down" \| "point_and_click", "seconds"?, "camera"?}` | `{"queued": true}` |
| `oxide.camera.target` | `{"entity"?: bits, "name"?: "Player", "camera"?}`; neither: back to the player | `{"queued": true}` |
| `oxide.camera.click` | `{"screen": [x, y]}` (logical pixels of the game window from its top left, as a mouse click) or `{"point": [x, y, z]}` (a destination), `"camera"?` | `{"queued": true}`; the destination shows in `oxide.camera.state` |

```powershell
oxide editor game.brp '{"method": "oxide.camera.mode", "params": {"mode": "top_down", "seconds": 1.0}}'
oxide editor game.brp '{"method": "oxide.camera.click", "params": {"point": [4.0, 2.0, 0.0]}}'
```

## Rust

```rust
use oxide_runtime::gameplay::prelude::*;

/// When the boss shows up, look at it from above for a moment.
fn show_the_boss(boss: Single<Entity, Added<Boss>>, mut camera: MessageWriter<CameramanCommand>) {
    camera.write(CameramanCommand::mode(CameraMode::TopDown).over(2.0));
    camera.write(CameramanCommand::follow(Some(*boss)));
}
```

`CameramanCommand::move_to(point)` and `CameramanCommand::click(screen)` give a point-and-click destination. The systems run in `CameramanSystems` (in `CharacterControlSystems`, so only in `GameState::Playing` and, in the editor, during Play); the pose is written in `PostUpdate` before transforms propagate, after the physics interpolation of the character.

## Limits

- No navmesh path when the navmesh is missing or the point is not on it: a straight line that stops on obstacles.
- The collision probe only sees physics colliders: a mesh without a collider does not stop the camera.
- One local player: the target defaults to the first player found.
- The free top-down focus keeps the height it started with (it does not follow hills).
