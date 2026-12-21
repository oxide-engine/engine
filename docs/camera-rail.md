# Camera Rail, and going from one camera to another

Two things that work together: a camera that travels along a curve (`oxide_gameplay::camera_rail`), and the view of the game that moves smoothly from any camera to any other (`oxide_gameplay::view`). Issue [#44](https://gitlab.altercode.dev/altercode/oxideengine/-/issues/44).

## A rail in the level

**Add → Camera Rail** makes two entities: the rail (a `Spline`, edited in the viewport like any other spline) and under it **Rail Camera**, a camera with a `CameraRail`. A camera anywhere else follows a spline too: add `CameraRail` to it and write the name of the entity with the spline in `spline`.

With the rail selected the viewport shows the path, a tick for every second of the run (close together: slow), the frustum of the camera and the line to where it looks. In Details, above the fields:

- **Play / Stop** run it right there, without starting the game;
- the **bar** goes to any moment of the run;
- **Look Through** (Ctrl+Shift+P, also in the bar of the viewport) shows what the camera sees. It works on every camera. Moving the view leaves it.

All this is a preview: the level does not change.

## The component

| Field | Default | What it does |
|---|---|---|
| `spline` | empty | The name of the entity with the spline; empty: the one the camera is under |
| `distance` | 0 | Where the camera is, in metres from the start of the rail |
| `look` | `AlongPath` | `AlongPath`, `Target` or `AimSpline` |
| `look_ahead` | 4 m | Along Path: how far ahead on the rail it looks |
| `look_target`, `look_offset` | empty, 0 | Target: the name of the entity, and a point from its origin (world axes) |
| `aim_spline` | empty | Aim Spline: the entity with a second spline; the camera looks at the point as far along it as it is along its own |
| `roll_degrees` | 0 | Leans the picture (positive: to the right), on top of the roll of the points of the spline |
| `timing` | `Duration` | The whole rail in `seconds` (10), or `speed` metres per second (4) |
| `ease_in_seconds`, `ease_out_seconds` | 1, 1 | Getting up to speed and stopping; not in a loop |
| `at_end` | `Stop` | `Stop`, `Loop` (no seam on a closed spline), `PingPong` |
| `play_on_start` | on | Runs when the match starts: with a main menu, after it. A script can start a rail in the menu too |
| `take_view`, `return_view` | on, on | The game is seen through this camera while it runs, and goes back to the player's at the end |
| `blend_in`, `blend_out` | 1 s, Smooth | The transitions to this camera and back: `seconds` (0: a cut) and `curve` ([curves.md](curves.md)) |

Details shows only the fields that count with the others as they are.

## The pose depends only on the distance

`rail_pose(rail, track, aim, target, distance)` is a pure function: any moment can be asked for directly, backwards or out of order, and gives the same picture. The track is a `MeasuredSpline` (`oxide_spline`): the spline as a line measured in metres, so equal times are equal distances whatever the spacing of the points.

What moves the distance is separate. The playback (`RailRun`) is one driver. Anything else that writes `distance` during play takes over: a script, an animation, a sequencer. That is the hook for timelines: animate `distance`.

## Going from one camera to another

A level can hold many cameras, but the game draws with **one**: its own (the Cameraman, else the first-person camera, else any other). Looking through another camera takes the picture of the own camera to where the other one is, with its field of view. So a transition is a movement of one camera, not a switch between two, and antialiasing and global illumination keep what they have gathered. The other cameras never draw.

- Both ends stay alive: the player walks and the rail runs under the blend.
- Position goes straight, the view turns the short way by the angles of a camera (so the horizon stays level), the field of view changes with them, all along the curve. A curve that goes past the end (Back Out) goes past the other camera and returns.
- A blend cut short by another starts from where the picture is.
- The own camera is only borrowed: at the start of every frame it gets its `Transform` back, so controllers and game code never see the borrowed place. What is drawn is `GlobalTransform` and `GameView::pose`.
- At the start of a level there is nothing to come from: a rail with `play_on_start` begins with a cut.

Length and curve come from the command; what it leaves out comes from the rail it goes to (`blend_in`) or comes back from (`blend_out`), else one second, Smooth.

## Rust

```rust
use oxide_runtime::gameplay::prelude::*;

fn on_the_bridge(mut view: MessageWriter<ViewCommand>, mut rails: MessageWriter<CameraRailCommand>) {
    // Any camera of the level, a fixed one too.
    view.write(ViewCommand::named("Bridge Camera").over(1.5).along(EaseCurve::named("Cubic In Out").unwrap()));
    // Back to the player.
    view.write(ViewCommand::back().over(0.8));
    // A rail: it takes the view by itself.
    rails.write(CameraRailCommand::named("Rail Camera", RailAction::Play));
}
```

`GameView` tells which camera is looked through and how far the blend is.

## Tarsia

| Call | What it does |
|---|---|
| `camera.view(name, seconds, curve)` | looks through the camera with that name |
| `camera.view_player(seconds, curve)` | back to the player's camera |
| `camera.play_rail(name)`, `pause_rail`, `stop_rail` | runs the rail of that camera, holds it, stops it and gives the view back |
| `camera.seek_rail(name, seconds)` | to a moment of its run |

## BRP and the CLI

| Method | Parameters |
|---|---|
| `oxide.camera.view` | `{"camera"? : bits, "name"?, "seconds"?, "curve"?}`; neither camera nor name: back to the player's |
| `oxide.camera_rail.state` | none: `rails: [{entity, name, playing, time, seconds, distance, length, position, rotation}]` |
| `oxide.camera_rail.control` | `{"action": "play" \| "pause" \| "stop" \| "seek", "entity"?, "name"?, "seconds"?}` |
| `oxide.view.look_through` | `{"entity": bits \| null}` (the editor) |

```powershell
oxide editor entity.create kind=camera_rail
oxide editor camera_rail.seek name="Rail Camera" seconds=4
oxide editor viewport.look_through name="Rail Camera"
oxide editor play.start
oxide editor camera.view name="Bridge Camera" seconds=2 curve="Back Out"
oxide editor camera.view seconds=1
```

## Limits

- A transition goes straight from one camera to the other: with a wall between them it goes through it. Shorten it, or cut.
- Exposure, depth of field and the other settings of the picture stay those of the own camera; only place, rotation and field of view move.
- The names of entities are looked up at run time: two with the same name, the first one found counts.
