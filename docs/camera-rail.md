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
| `turns` | none | From some point of the rail on, look somewhere else: see below |
| `roll_degrees` | 0 | Leans the picture (positive: to the right), on top of the roll of the points of the spline |
| `timing` | `Duration` | The whole rail in `seconds` (10), or `speed` metres per second (4) |
| `paces` | none | From some point of the rail on, go faster or slower: see below |
| `ease_in_seconds`, `ease_out_seconds` | 1, 1 | Getting up to speed and stopping; not in a loop |
| `at_end` | `Stop` | `Stop`, `Loop` (no seam on a closed spline), `PingPong` |
| `play_on_start` | on | Runs when the match starts: with a main menu, after it. A script can start a rail in the menu too |
| `take_view`, `return_view` | on, on | The game is seen through this camera while it runs, and goes back to the player's at the end |
| `lock_player` | on | The player's controls are off while the game is seen through this camera |
| `show_mouse` | off | Meanwhile the mouse is free and visible, for the buttons of a UI |
| `blend_in`, `blend_out` | Glide, 1 s, Smooth | The transitions to this camera and back: `transition` (`Glide` or `FadeToBlack`), `seconds` (0: a cut) and `curve` ([curves.md](curves.md)) |

Details shows only the fields that count with the others as they are.

## Looking elsewhere and changing pace on the way

`turns` and `paces` are two lists that say what changes from some point of the rail on, in metres from its start. Each entry holds until the next one.

- A **turn** (`from`, `over`, `target`) brings the look to the entity named `target` within `over` metres, and back to where the rail looks with an empty name. The horizon stays level, and the side it turns on is decided where the turn begins.
- A **pace** (`from`, `over`, `speed`) multiplies the speed: 2 is twice as fast, 0.5 half, 1 back to normal. With `timing: Duration` the rail still takes `seconds` in all; with `Speed`, `speed` is that of the parts no pace changes.

The flyover of the Landscape template ends with both: past the last ridge the camera turns to an empty entity in the middle of the valley and climbs, three times as fast, to a kilometre and a half.

## The pose depends only on the distance

`rail_pose(rail, track, aim, target, turns, distance)` is a pure function: any moment can be asked for directly, backwards or out of order, and gives the same picture. The track is a `MeasuredSpline` (`oxide_spline`): the spline as a line measured in metres, so equal times are equal distances whatever the spacing of the points.

What moves the distance is separate. The playback (`RailRun`) is one driver. Anything else that writes `distance` during play takes over: a script, an animation, a sequencer. That is the hook for timelines: animate `distance`.

## A tour the player goes into: `CameraTour`

Add **Camera Tour** to the camera of a rail (with `play_on_start` off) and the player goes into the shot with a key, without writing code:

- the screen says which key to press (**C**, or Y on a gamepad): the view goes to the rail along `blend_in`, and the run starts by itself;
- during the shot the player stands still and the mouse is free. **Space** (A on a gamepad) holds the run and lets it go on, **C** goes back to the player; the same buttons are on the screen, for the mouse;
- the **bar** goes to any moment of the run: click it or drag it. The run waits while the mouse button is down, then goes on as it was, running or held;
- the **stops** are the places worth going straight to: a button each, a mark on the bar, and the left and right arrows (the triggers on a gamepad) go from one to the other;
- the way back, also at the end of the rail, is `blend_out`: through black, for a shot that ends far from the player.

| Field | Default | What it does |
|---|---|---|
| `title` | `@camera_tour.enter` | What the screen says next to the key (`@key`: a string of the game) |
| `document` | `ui/screens/camera_tour.oxui` | The UI with the invitation and the controls; empty: none, the keys work all the same |
| `stops` | none | A list of `title` and `seconds` (from the start of the run) |

The document is an ordinary one ([ui.md](ui.md)): a file at the same path in the Content takes its place. It reads the resource `CameraTourState` (`available`, `running`, `playing`, `title`, `key`, `play_key`, `time`, `seconds`, `progress`, `stops`) and presses the input actions `camera_tour`, `camera_tour_play`, `camera_tour_next` and `camera_tour_previous`, which are rebound like all the others. `time` can be written too: the run goes there. One tour per level.

## The player's controls and the mouse

`PlayerControls` (a resource) says whether the player's keys and mouse play: `enabled` off keeps the controllers and the Cameraman still, `show_mouse` frees the mouse and shows it. A game writes it for a dialog, an inventory, a map; a rail does it by itself while it is seen (`lock_player`, `show_mouse`), without touching what the game asked. It works the same in Play in the editor and in the packaged game. Stopping Play and going back to the main menu reset it.

```rust
fn open_map(mut controls: ResMut<PlayerControls>) {
    controls.enabled = false;
    controls.show_mouse = true;
}
```

## Going from one camera to another

A level can hold many cameras, but the game draws with **one**: its own (the Cameraman, else the first-person camera, else any other). Looking through another camera takes the picture of the own camera to where the other one is, with its field of view. So a transition is a movement of one camera, not a switch between two, and antialiasing and global illumination keep what they have gathered. Only a cut, and the middle of a fade to black, have the antialiasing start again: what it has is of another place. The other cameras never draw.

- Both ends stay alive: the player walks and the rail runs under the blend.
- Position goes straight, the view turns the short way by the angles of a camera (so the horizon stays level), the field of view changes with them, all along the curve. A curve that goes past the end (Back Out) goes past the other camera and returns.
- With `FadeToBlack` nothing travels: the picture goes dark, changes camera while it is black and comes back. Use it when there is something in the way or the two cameras are far apart. The black covers the level, not the HUD and the menus.
- A blend cut short by another starts from where the picture is, and as dark as it is.
- The own camera is only borrowed: at the start of every frame it gets its `Transform` back, so controllers and game code never see the borrowed place. What is drawn is `GlobalTransform` and `GameView::pose`. All of it is written before Bevy makes the matrix of the picture (`CameraUpdateSystems`): with no order between the two, a frame now and then was drawn with the field of view of the own camera, and the picture jumped. Between two pictures `GlobalTransform` stays that of the last one (`stay_where_drawn`): the physics propagates the transforms at each of its steps and took it back to the player, and whoever asks from where the game is seen (streaming, light, sound) got now one place and now the other.
- At the start of a level there is nothing to come from: a rail with `play_on_start` begins with a cut.

Length and curve come from the command; what it leaves out comes from the rail it goes to (`blend_in`) or comes back from (`blend_out`), else one second, Smooth.

## Rust

```rust
use oxide_runtime::gameplay::prelude::*;

fn on_the_bridge(mut view: MessageWriter<ViewCommand>, mut rails: MessageWriter<CameraRailCommand>) {
    // Any camera of the level, a fixed one too.
    view.write(ViewCommand::named("Bridge Camera").over(1.5).along(EaseCurve::named("Cubic In Out").unwrap()));
    // Back to the player, through black.
    view.write(ViewCommand::back().by(ViewTransition::FadeToBlack).over(1.5));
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
| `camera.fade_to(name, seconds)` | there through black; `""`: back to the player |
| `controls.player(on)`, `controls.show_mouse(on)` | the player's keys and mouse on or off, the mouse free and visible |
| `camera.play_rail(name)`, `pause_rail`, `stop_rail` | runs the rail of that camera, holds it, stops it and gives the view back |
| `camera.seek_rail(name, seconds)` | to a moment of its run |

## BRP and the CLI

| Method | Parameters |
|---|---|
| `oxide.camera.view` | `{"camera"? : bits, "name"?, "transition"?: "glide" \| "fade_to_black", "seconds"?, "curve"?}`; neither camera nor name: back to the player's |
| `oxide.input.controls` | `{"enabled"?, "show_mouse"?}`; replies with how they are |
| `oxide.camera_rail.state` | none: `rails: [{entity, name, playing, time, seconds, distance, length, position, rotation}]` |
| `oxide.camera_rail.control` | `{"action": "play" \| "pause" \| "stop" \| "seek", "entity"?, "name"?, "seconds"?}` |
| `oxide.view.look_through` | `{"entity": bits \| null}` (the editor) |

```powershell
oxide editor entity.create kind=camera_rail
oxide editor camera_rail.seek name="Rail Camera" seconds=4
oxide editor viewport.look_through name="Rail Camera"
oxide editor play.start
oxide editor camera.view name="Bridge Camera" seconds=2 curve="Back Out"
oxide editor camera.view seconds=1.5 transition=fade_to_black
oxide editor game.brp method=oxide.input.inject params='{"action":"camera_tour","tap":true}'
```

## Limits

- A transition goes straight from one camera to the other: with a wall between them it goes through it. Shorten it, cut, or go through black.
- Exposure, depth of field and the other settings of the picture stay those of the own camera; only place, rotation and field of view move.
- The names of entities are looked up at run time: two with the same name, the first one found counts.
