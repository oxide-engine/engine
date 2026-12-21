# Easing curves

How something goes from start to end over a stretch of time: a transition between two cameras today, fades, moving platforms, sequencer keys tomorrow. One type, one editor, the same presets everywhere.

An easing curve is a cubic Bezier from (0, 0) to (1, 1), given by its two handles: across is time, up is how much of the way is done. It is the `cubic-bezier(x1, y1, x2, y2)` of CSS and of most design tools, so a curve can be copied from there. Across the handles stay between 0 and 1; up they go from -2 to 3, and outside 0…1 the movement pulls back before it starts or goes past the end.

| Where | What |
|---|---|
| `oxide_curve::Ease` | the curve and `PRESETS`, without Bevy or GPUI |
| `oxide_spline::EaseCurve` | the same with reflection, for the fields of components (in the gameplay prelude) |
| `oxide_editor::curve_editor` | the editor: `CurveEditor`, `thumbnail`, `overlay` |

## Presets

Linear, Smooth (exactly the smoothstep), Ease, Ease In, Ease Out, Ease In Out, and In / Out / In Out of Sine, Cubic, Quint, Expo and Back. A curve does not remember its preset: the name is found from the handles, and moving one makes it Custom. A new preset is one line in `PRESETS`; editor, Tarsia and CLI get it from there.

## In a component

```rust
#[derive(Component, Reflect)]
#[reflect(Component, Default)]
struct Lift {
    seconds: f32,
    motion: EaseCurve,
}

let height = lift.motion.at(elapsed / lift.seconds) * top;
```

Details shows the field as a small picture of the curve with its name; a click opens the editor. Nothing to register: the type is enough.

## In the editor

Drag the two handles (Shift: steps of a tenth), pick a preset, type the four numbers or paste the text of CSS. The dot under the graph moves as the curve says. A drag is one undo step and the level follows it live.

To use it in a panel of its own, create a `CurveEditor`, listen to `CurveEvent` (`Begin`, `Change`, `End`, `Close`) and draw it with `curve_editor::overlay`; `panels/details.rs` is the example.

## From the CLI

`entity.set_field` takes a curve by name or as in CSS:

```powershell
oxide editor curve.presets
oxide editor entity.set_field entity=<id> component=oxide_gameplay::camera_rail::CameraRail path=.blend_in.curve value='"Back Out"'
oxide editor details.curve_editor entity=<id> component=oxide_gameplay::camera_rail::CameraRail path=.blend_in.curve
```
