# Zones: modifiers by place

**Status: being built on the branch `zones-foundations`** (resolved settings, sphere
and region zones on Render Settings, splines, the editor side; see "What is there and
what is not yet" below). Decisions taken with the user on 2026-12-18; the clients are the water system ([water.md](water.md)) and the weather
([weather.md](weather.md)).

A level has one set of Render Settings, one weather, one mix of sounds. A **zone** changes
some of those values in a part of the level, and the change fades in as the camera
approaches. There are no post-process volumes in OxideEngine and there will be none: a
box that switches values at its faces is hard to read in the level and gives no control
over the transition. Zones are shapes whose **weight** is visible and editable.

## What a zone is

A zone is an entity with three things:

1. A **shape** that gives a weight between 0 and 1 for a position in the world.
2. A list of **overrides**: the values it wants, each on one field of a target.
3. A **strength** (0–1) that multiplies the weight, so gameplay and Tarsia can fade a
   zone in and out over time.

For everything that is drawn, the weight is evaluated **at the position of the camera
that draws the picture**: the game camera during Play, the viewport camera in the editor.
Flying through the level in the editor shows exactly what a player standing there sees. A
second camera (a split screen, a probe) evaluates its own position.

The same evaluation works **at any position**, for what belongs to a place and not to a
view: "is it raining on this actor?", the sound at a listener, the sea state at a point
of the water. In Rust it is a system parameter, `Zones`, with
`WeatherAt::resolve(position)` for the weather; in Tarsia and in the control API (`zone.state`) it
takes a position too. The result at each camera is computed once per frame and cached.

## Shapes

### Sphere

The weight is a function of the distance from the centre, written as a gradient:

| Stop | Where | Value |
|---|---|---|
| `center` | the centre of the sphere | `a`, 1 by default |
| `middle` (optional) | a fraction of the radius, 0–1 | any value, the mean of `a` and `b` by default |
| `edge` | the radius | `b`, 0 by default |

Between two stops the value is a linear interpolation (`lerp`), as in a colour gradient;
without `middle` it is one lerp from `a` to `b`. Outside the radius the weight is 0, so a
zone with `b = 1` is full everywhere inside and ends sharply, and `a = 0, b = 1` is a
ring. Moving `middle` towards the edge keeps the zone full for longer and shortens the
fade; a `middle` value outside the `a`–`b` range makes a bump.

A non-uniform scale of the entity makes an ellipsoid: the distance is measured in the
local space of the zone.

### Spline region

A closed spline drawn on the level, as the weather volumes of Ultra Dynamic Sky:

- The **outline** is a closed 3D spline; the region is its projection on the ground
  (`.xy`), with a height range below and above the points (`floor`, `ceiling`,
  both optional: without them the region is a column of any height).
- `fade` is the width in metres of the transition, measured inwards from the outline:
  0 on the outline, the full value `fade` metres inside. The same optional `middle` stop
  as the sphere shapes it.
- The height range has its own `fade`, so a region can end softly above a valley.

Both shapes use the same gradient type, edited by the same control.

### Later

A **path** shape (weight from the distance to an open spline: a road, a river, a
corridor) comes for free from the spline and the gradient. It is not in the first
version unless the water needs it.

## Overrides

An override is "this field, this value". The target is a reflected field, written as a
path the same way the Live binds write them (`oxide_live/src/destinations.rs`):
`RenderSettings.height_fog.density`, `Weather.rain`, `Water.wave_scale`.

In the first version the targets are:

| Target | Examples |
|---|---|
| Render Settings | exposure, colour grading, fog, bloom, vignette, any numeric or colour field |
| Weather | a preset, each weather value (rain, clouds, fog, wind), the ground (wetness, puddles, snow and dust cover) |
| Water | wave height, wind, colour and clarity of a water body ([water.md](water.md)) |
| Audio | a bus volume, a low-pass, a reverb send |

The list is open: a target is a type that registers itself as *zone target*. A game can
register its own resource. A target says:

- how to read its base values in the level;
- how its values **interpolate**. Numbers, vectors and colours need nothing; a target can
  give its own rule for a type of its own;
- which of its overrides **expand**: one override that stands for several fields. The
  weather's `preset` is one: a reference to a `.oxweather` asset that expands into the
  values of that preset (rain, snow, fog, cloud coverage, wind…), each then blended as a
  number. It never switches at 0.5. A zone that sets a preset and also one field of it
  uses the field for that value.

Rules:

- A zone changes **only the fields it lists**. Everything else stays as the level has it.
- Numbers, vectors and colours are interpolated. Colours are interpolated in linear space.
- Values that cannot be interpolated (a choice, a switch, a texture) change when the
  weight crosses 0.5. The Details panel marks them with a "switches" label so nobody
  expects a fade.
- A zone never writes into the saved component. It contributes to a **layer** computed
  every frame, exactly as the Sky does today (`SkyLayer`). Removing the zone returns the
  level to how it was.

## Blending

Zones blend **by weight**; there is no priority.

For each field, with `w_i` the weight of each zone that overrides it (shape × strength),
`v_i` its value, `base` the value of the level and `W = Σ w_i`:

- `W ≤ 1`: `result = base × (1 − W) + Σ w_i × v_i`
- `W > 1`: `result = Σ w_i × v_i / W`

One zone at full weight replaces the base value; two overlapping zones at full weight
give their mean; the result is continuous everywhere the weights are.

Order on a camera, every frame:

1. The level's values of every target.
2. Zones resolve the targets that are **not** Render Settings (weather, audio, water) at
   the camera's position.
3. The Sky computes its layer **for this camera** from the weather resolved in 2: clouds,
   fog, exposure.
4. Zones apply their overrides on Render Settings, over the result of 3.
5. The scalability caps (`r.*`).

So a zone that changes the weather changes the sky that camera sees, and a zone that
sets the fog density directly has the last word over what the weather asked.

## The resolved settings

Today "the settings of this camera" are worked out in seven places (`apply_to_cameras`
and six extract systems each repeat `own.or(global)` plus the sky layer). Zones would
make it eight. Instead:

- One system per frame computes a `ResolvedRenderSettings` component on every camera:
  own or global settings, Sky layer, zones, in the order above. The Sky layer stops being
  one global resource (`SkyLayer`) and becomes part of this component, one per camera.
- Every reader (cameras, height fog, clouds, film grain, lens flare, Patina, the editor
  camera) reads that component.
- The fields that zones animate must not rebuild the Bevy components every frame. The
  camera setup splits the settings into *structure* (which effects are on, which
  algorithm) and *values*; values are written into the existing components, and only a
  change of structure rebuilds. A zone that fades a value in is free; a zone that
  switches an effect on pays once, at the crossing.

The editor camera stops copying the game camera's settings and resolves its own, at its
own position.

## In the editor

The interface is the feature: a zone that cannot be read at a glance is a volume with
extra steps.

**In the viewport**

- A selected sphere shows its shells: the centre, the `middle` shell if there is one, the
  edge. Each is labelled with its weight ("Center 100%", "Middle 50%", "Edge 0% · 10 m"):
  the labels are interface text on a dark plate, the same size at any distance, moved
  apart when they would cover each other (`oxide_remote::editor::labels`). A translucent fill,
  denser where the weight is higher, shows the gradient.
- The shells have handles: drag the edge to change the radius, drag the `middle` shell to
  move the stop. No typing needed for the common edits.
- A selected spline region shows its outline with point handles (move, insert on a
  segment, delete), the inner line where the fade ends, and the same fill.
- Unselected zones show their icon and, with *Show › Zones* on, a faint outline.
- **Zone weights view**: a viewport mode that paints the ground with the total weight of
  the zones, one colour per zone, to see overlaps and holes at once.

**In Details**

- The gradient is edited as a gradient: a bar from centre to edge with the stops on it,
  the same control for sphere and region.
- Overrides are added from a searchable *Add Override* menu grouped by target, never by
  typing a path. Each row shows the field's own editor (slider, colour, choice) and, next
  to it, the level's current value, so the difference is visible.
- A **Here** read-out at the top: the weight of this zone at the viewport camera, and the
  resulting value of each field ("Fog density 0.031: level 0.010, this zone 0.060 at
  42%").

**In the Render Settings panel**

- Every field that a zone is changing at the camera position shows a marker; hovering it
  lists the zones and their weights. Nobody should wonder why a slider does nothing.

**Commands**

- *Add › Zone › Sphere*, *Add › Zone › Region*, each with its own icon, in the colour of
  the family of Sky and Render Settings.
- Control API: `entity.create kind=zone_sphere|zone_region`, `zone.state` (weights and
  resolved values at a position or at the camera, and `catalog`: what can be
  overridden), `zone.add_override`, `zone.remove_override`; spline points through the
  spline methods below.

**What is there and what is not yet.** Done: shells and outlines with the weight
written on the handles, handles for radius, middle stop, fade, bottom and top, the
points of the spline, *Show › Zones*, the override rows with *Add Override*, the *Here*
badge, the gradient strip (a preview: the stops are still edited in the fields under
it), the marker in Render Settings, the fill of the selected zone (rings, denser
where the weight is higher) and the Zone weights view (*Show › Zone Weights*: a level
sheet at the height of the selected zone, not draped over the terrain). Not yet: the
stops dragged on the gradient bar.

Targets: Render Settings, **Weather** (`Weather.preset`, each value, and the state of the
ground: `Weather.snow_cover`…; `oxide_render::weather::zones`) and the water's wave scale.
Not yet: audio.

## Splines

Zones and rivers both need what the engine lacked: a 3D spline that can be edited in
the viewport. It is one shared piece, the crate `oxide_spline` (Bevy, no renderer):

- `Spline` component: points with position, tangent mode (`Auto`, `Linear`, `Free`) and,
  per point, a width and a roll for the clients that need them. Open or closed. A place
  on the curve is a number `t` (`1.5`: halfway between the second and the third point).
- Editing in the viewport as in Unreal: the points of the selected spline are handles.
  Drag a point to move it over the ground (Shift: up and down), Alt+drag to pull a copy
  out of it, Ctrl+click on the curve to add a point there, click a point to select it
  (the transform gizmo then sits on the point), Delete to remove it, Esc to let go of
  it or to cancel a drag. A `Free` point has a second handle for its tangent. Every
  finished change is one undo step.
- Control API: `spline.get` and `spline.edit` (`change` = `set_point`, `insert_point`,
  `remove_point`, `set_closed`, `select_point`).

### Handles

The points of a spline, the radius of a sphere zone and the fade of a region are all
*handles* (`oxide_remote::editor::handles`): who owns a component offers them every
frame with a position and a way to move (free over the ground, or along a line), the
editor tools find the one under the cursor, follow the drag and draw them; the owner
changes its component and, when the drag ends, hands the editor a `ComponentEdit`
(the component before and after) through `oxide.editor.poll`. Water inputs and flow
domains will use the same piece.

## Tests

- The gradient: with and without `middle`, `a < b`, values at the stops and between.
- Blending: one zone, two zones under and over a total of 1, a zone at zero strength.
- Region: inside, on the outline, in the fade, outside the height range; concave outline.
- A level with a zone renders the same as without when the camera is outside it.
- Every new system has its `initialize` test.

## Order of work

1. `ResolvedRenderSettings` with the Sky layer per camera, and the structure/values
   split (no visible change; makes everything else cheap). The zone target API
   (interpolation, expanding overrides, `Zones::resolve` at a position) is defined here,
   so the weather ([weather.md](weather.md)) can register against it.
2. Sphere zone on Render Settings, with viewport shells, gradient control and *Here*.
3. `Spline` and its viewport editing.
4. Region zone.
5. Targets beyond Render Settings: Sky/weather, audio, water.
6. Zone weights view and the markers in the Render Settings panel.
