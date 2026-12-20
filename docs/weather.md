# Weather

**Status: implemented** (see *Order of work*), except what is listed here:

- the bindings for Tarsia of *Gameplay* (Rust, the control API and the Live binds are
  there);
- the layers of a terrain that answer the weather each in its own way: the terrain takes
  it as a whole, like any Automatic surface;
- the wet band of a place seen from above and the wet objects (*The surface pass*): the
  shore of the water has its own band, the rest waits for the water;
- what is under *Later*.

Decisions taken with the user on 2026-12-18. Zones,
which give weather to a part of the level, are in [zones.md](zones.md); the pieces shared
with the water ([water.md](water.md)) are listed in *Shared with water and zones*.

Today the weather is an enum of five presets that drives two numbers: cloud coverage and
extra fog. This document turns it into a system: rain, snow, storms, dust, wind, wet and
snowy surfaces, sounds, and weather that changes by itself with the seasons.

The feature checklist is Ultra Dynamic Sky for another engine. Only the checklist:

> **Clean room.** Ultra Dynamic Sky is a paid product under the Fab licence, which
> forbids distributing its content and deriving data from its files, and this repository
> is public. Nothing from it enters the repository or a template: no texture, sound,
> mesh, icon, curve, default value or transcribed graph. We work from its public
> documentation, from published papers and from the open projects listed in *Sources*.

## Weather values

The weather is a set of **continuous values**, not a choice. Everything else (presets,
transitions, zones, the forecast) only decides these numbers, and everything that draws
or plays reads only these numbers.

| Value | Range | Meaning |
|---|---|---|
| `cloud_coverage` | 0–1 | fraction of cloudy sky, as today |
| `fog` | 0–1 | extra height fog; 1 is the density of today's Foggy |
| `rain` | 0–1 | 0.25 drizzle, 0.6 steady rain, 1 downpour |
| `snow` | 0–1 | 0.25 flurries, 1 heavy snowfall |
| `dust` | 0–1 | sand and dust in the air |
| `thunder` | 0–1 | how often lightning strikes |
| `wind` | m/s on the ground (X forward, Y right) | velocity of the wind: direction and speed in one value, so it interpolates without turning the long way round |
| `gusts` | 0–1 | how much the speed swings around its mean |

Rain and snow are separate values: sleet is both. Temperature does not decide which one
falls; it arrives with the seasons (phase 4) and is a value for gameplay.

### Surface state

What the weather leaves on the ground builds up and goes away over time:

| Value | Range | Grows with | Goes away |
|---|---|---|---|
| `wetness` | 0–1 | rain; snow that melts | dries in minutes, faster with sun and wind |
| `puddles` | 0–1 | rain, once `wetness` is full | drains more slowly than `wetness` |
| `snow_cover` | 0–1 | snow | melts with rain and with sun, into `wetness` |
| `dust_cover` | 0–1 | dust | washed away by rain |

- The rates are fields of the Sky (`wet_time`, `dry_time`, `snow_time`, `melt_time`), in
  seconds of game time.
- Each value can be pinned by hand (`surface: Simulated | Manual`), for a level that
  starts after the rain or for a screenshot.
- The state is integrated **per source**: once for the level's weather and once for each
  zone that changes rain, snow or dust. The values are then blended by the zone weights
  like any other. Walking into a zone where it has been raining for an hour finds the
  ground already wet, not a ground that starts getting wet as the camera arrives.
- The state is runtime data on the Sky entity, not saved in the level. A game that saves
  its progress saves it with the rest of its state.

## Presets

A preset is an asset, `.oxweather`: a name, an icon and one number per weather value.

```ron
// Content/weather/monsoon.oxweather
(
    name: "Monsoon",
    icon: Rain,
    cloud_coverage: 1.0,
    fog: 0.3,
    rain: 0.9,
    wind: (12.0, 20.0),
    gusts: 0.5,
    thunder: 0.2,
)
```

`Sky.weather` becomes the path of a preset instead of an enum. The levels of the
repository (templates and games) change in the same commit; there is no code to read the
old enum.

The engine ships thirteen presets. The numbers below are starting points, tuned on the
Showcase level when each phase lands.

| Preset | Clouds | Fog | Rain | Snow | Dust | Thunder | Wind (m/s) | Gusts |
|---|---|---|---|---|---|---|---|---|
| Clear | 0 | 0 | | | | | 2 | 0.1 |
| Partly Cloudy | 0.3 | 0 | | | | | 3 | 0.2 |
| Cloudy | 0.55 | 0 | | | | | 4 | 0.2 |
| Overcast | 0.92 | 0.07 | | | | | 5 | 0.3 |
| Foggy | 0.6 | 1 | | | | | 1 | 0 |
| Light Rain | 0.85 | 0.1 | 0.25 | | | | 5 | 0.3 |
| Rain | 0.95 | 0.2 | 0.6 | | | | 8 | 0.4 |
| Thunderstorm | 1 | 0.25 | 1 | | | 0.8 | 16 | 0.8 |
| Light Snow | 0.8 | 0.15 | | 0.25 | | | 3 | 0.2 |
| Snow | 0.9 | 0.3 | | 0.6 | | | 5 | 0.3 |
| Blizzard | 1 | 0.7 | | 1 | | | 20 | 0.9 |
| Dust | 0.2 | 0.1 | | | 0.4 | | 9 | 0.5 |
| Dust Storm | 0.3 | 0.3 | | | 1 | | 22 | 0.8 |

The engine's presets are defined in code and always listed first in the picker; *Copy to
Project* makes an editable `.oxweather` of one. *New › Weather Preset* in the Content
Browser makes an empty one. The wind direction of an engine preset is the Sky's
`wind_direction` (a level decides where its wind comes from); a project preset may give
its own.

## Where the weather comes from

In this order, each one on top of the previous:

1. **The preset** of the Sky. Changing it fades all values over `weather_transition`
   seconds, as today.
2. **The forecast** (phase 4), which changes the preset by itself.
3. **Overrides by value** on the Sky: any value can be pinned whatever the preset says
   ("this preset, but no wind").
4. **Gameplay**: Rust, Tarsia, the control API and the Live binds change the preset or
   write a value (*Gameplay*, below).
5. **Zones**: a zone overrides values in a part of the level ([zones.md](zones.md)). A
   zone may name a preset; the preset expands into its values and fades with the weight
   of the zone, it does not switch at the half-way point.

The system publishes two weathers (`LevelWeather`, and `ViewWeather` with `WeatherAt` for
any other position):

- The **weather of the level**: steps 1–4, without zones. It is a function of the
  level's time (and of what gameplay asked, which a multiplayer game replicates), so it
  is the same for every player. The sea uses this one.
- The **resolved weather** at a position: the weather of the level with the zones on
  top. Each camera has its own, evaluated at its position like every zone target, and
  the same question can be asked for any position (`weather at (position)`), for
  gameplay, for sounds and for the rain on a stretch of water.

In both, the steady wind (`wind`) and the gusts are separate values.

A storm that crosses the map is a sphere zone moved by a script: no separate feature.

### The light of a cloudy sky

Bevy draws the environment map of the atmosphere without clouds. A pass right after it
(`weather/overcast.rs`) fades the map towards the grey of an overcast sky with the cloud
coverage of the camera's settings: ambient light, reflections and Patina's sky turn grey
together, and the snow is white instead of blue. Scattered clouds (up to 0.3) leave the
light as it is.

### One limit, stated

The weather is resolved where the camera is. Rain, sounds, the sky and the look of the
surfaces are those of the camera's place, for everything in the picture: from a dry zone
the rainy valley in the distance looks dry. This is the same limit as the reference, and
the fade of the zones hides it. Weather that differs within one picture (a rain curtain
seen from afar, clouds that follow the zones) is not planned.

## Wind

There is **one wind**. It is a weather value, so presets, zones and gameplay change it,
and every system that moves with the wind reads the same one:

| Reader | Today | With the weather |
|---|---|---|
| Clouds | `clouds.wind_direction`, `wind_speed` in the Render Settings | with a Sky, the weather's wind (faster at altitude); the Render Settings fields stay for levels without a Sky |
| Materials | Simple Wind node with its own direction and strength | Simple Wind has a *Wind* choice, Own or Weather: with Weather it bends along the wind and shakes harder as it blows; a new **Wind** node gives direction, speed and the gust of the moment |
| Particles | none | a **Wind** module: the weather's wind as a force. Rain, snow and dust use it; so can smoke |
| Water | planned: wind speed and direction per body | a body takes the steady wind of the level's weather unless it sets its own (*Shared with water and zones*) |
| Sounds | none | volume and tone of the wind loops |

Gusts are a function of the level's time (a few summed waves with a seed), computed once
per frame on the CPU: grass, rain, clouds and the sound swell together, and every player
of a multiplayer game sees the same gust.

A simulated wind volume around the camera (wind that goes round buildings) is not
planned. Local wind is a zone.

## Precipitation

Rain, snow and dust are **particle effects** (`.oxfx`), drawn by the VFX system of
[vfx.md](vfx.md) and edited in the Effect Editor. The engine ships its own; a project
can replace them on the Sky (`rain_effect`, `splash_effect`, `snow_effect`,
`dust_effect`). No second renderer.

The VFX system gains four things, useful beyond the weather:

| Addition | What it does |
|---|---|
| **Camera Box** shape | particles live in a box around the camera (40 × 40 × 25 m for rain) and **wrap**: one that leaves a side re-enters from the opposite one. Moving or turning never empties the box and the density is constant |
| **Wind** module | above |
| **Collision from above** | the Collision module reads the precipitation depth map instead of the camera's depth: a drop dies where it meets a roof or the ground, also behind the camera and behind walls |
| **Ground Surface** shape | spawns on the surface the precipitation depth map sees: splashes appear where drops land, without passing events between emitters |

The weather drives the effects the way the Live binds do, through `ParticleOverrides`:
the spawn rate follows `rain`, `snow` or `dust`, without rewriting files or compiling
shaders.

- **Rain**: stretched unsorted sprites falling at 7–9 m/s plus the wind. 10 000 drops for
  a drizzle, up to 150 000 for a downpour; 100 000 unsorted particles cost about 0.13 ms
  on the reference machine ([vfx.md](vfx.md), Measures). Splashes: small rings and
  crowns from the Ground Surface shape.
- **Far rain**: beyond the box, heavy rain is read as layers, not drops. Two layers of
  streaks on cylinders 34 and 70 m around the view, slanted by the wind, drawn in a pass
  after the height fog (`weather/far_rain.rs`), hidden by what is nearer and, as far as
  the depth map goes, under a roof. All procedural. They fade in with `rain` above 0.4.
- **Snow**: lit sprites with Turbulence, 1–2 m/s, a larger box. A blizzard is the same
  effect with the wind and the fog of its preset.
- **Dust**: few, large, soft, lit sprites, and the fog takes the colour of the dust.
- **In the editor** precipitation runs outside Play too, on the clock the materials use
  (`MaterialClock`): the level looks in the viewport as it will in the game.

Scalability: `r.weather.precipitation_density` (0–1) scales the spawn rates and
`r.weather.far_rain` turns the layers off; both belong to `sg.effects`.

### The precipitation depth map

So that it does not rain under a roof, the engine keeps a depth map seen **from where
the rain comes**:

- An orthographic depth capture above the camera (the capture from above shared with the
  water), 64 × 64 m at 512² (12.5 cm per texel), tilted along the direction the rain
  falls (the wind slants it), so the windward side of a porch gets wet. It snaps to its
  texel grid so it does not shimmer.
- Bevy meshes and Facet meshes are drawn in it. It is refreshed when the camera moves by
  a texel, when the wind turns, and otherwise every few frames for what moves.
- Readers: the particles (collision and splashes), the far rain, the surface pass (no
  ripples and no fresh snow under cover), the sounds (how much sky is above the
  listener), later the drops on the lens and the ripples on water.
- Beyond the 64 m everything counts as open sky.
- It exists only while `rain`, `snow` or `dust` is above zero.

There are no "rain blocker" volumes to place: the geometry is the blocker. A cave or a
large interior where even the view outside must change is a zone.

## Surfaces

Wetness and snow apply **to every opaque surface by themselves**. A material can opt
out, or take over.

### The surface pass

A pass between the G-buffer and the lighting changes what the weather touches:

- It runs after Bevy's deferred prepass and Facet's material passes and before the
  lighting and Patina, so every kind of mesh and every material is covered, including
  `StandardMaterial` and the shaders of the Content.
- It reads the G-buffer and the depth, and rewrites base colour, roughness and normal.
- A pixel is skipped when its material set the **weather handled** flag, bit 3 of the
  eight deferred flags Bevy packs next to the normal. Graph materials set it, in Bevy's
  pipelines and in Facet's; a Content shader can do the same
  (`out.deferred.a |= 0x08000000u`). The plain materials of a glTF are always Automatic:
  to keep a part of a model dry, give its material slot a graph material.
- What it does to a surface is one WGSL file, `weather/functions.wgsl`, that the
  materials with Weather nodes include too.
- Forward and translucent surfaces are not touched. Water has its own look.

The wetness of a pixel is the strongest of three inputs, so that water and weather wet
things the same way:

| Input | From | Form |
|---|---|---|
| The weather | `wetness` and `puddles` of the surface state, cut by the depth map under cover | one value for the view |
| Places | the water: a wet band along the shore, the ground a flow has just left | a texture in world space seen from above, with its matrix |
| Objects | the water: a body that has been under water and is drying | one value per entity, carried in the four remaining flag bits (sixteen steps) |

What it does, from the surface state:

| Effect | Where | How |
|---|---|---|
| **Wet** | everywhere exposed, by `wetness` | porosity is estimated from roughness and metalness (rough non-metals are porous). Base colour darkens with porosity, roughness goes towards smooth. Lagarde's wet-surface model |
| **Puddles** | surfaces facing up, by `puddles` | a mask from world-space noise fills as `puddles` grows. Inside: flat normal, very low roughness, darker colour. Screen-space reflections, which exist, do the rest |
| **Ripples** | puddles and wet flat ground, by `rain` | procedural rings in a few layers, only where the depth map sees the sky |
| **Streaks** | steep surfaces while it rains | noise scrolling downwards on the roughness |
| **Snow** | surfaces facing up, by `snow_cover` | the threshold on the slope drops as the cover grows, broken by noise. Snow colour, its own roughness, a sparkle in the normal. No change of shape |
| **Dust** | surfaces facing up, by `dust_cover` | a tint and more roughness |

All patterns are procedural: no texture ships for them.

### Materials

The settings of a material have **Weather** (opaque and masked materials):

| Choice | Result |
|---|---|
| Automatic (default) | the surface pass does everything |
| None | the material sets the flag: dry and clean whatever the weather (a hologram, a screen, an interior prop) |
| Custom | the material sets the flag and uses the nodes below with its own masks |

New nodes of the material graph, in a *Weather* group:

- **Weather**: the values (`rain`, `snow`, `dust`, `wetness`, `puddles`, `snow_cover`,
  `dust_cover`) and `open_sky`, 0 under a roof.
- **Wind**: direction, velocity, speed, gust.
- **Wet Surface**, **Snow Surface**, **Dust Surface**: the same functions the pass uses.
  They take the base color, the roughness and the normal and give them back changed. Wet
  Surface has a `height` (from the height of a cobblestone, so water lies in the joints)
  and a `porosity`; Snow Surface gives its `coverage`, which can drive Displacement or
  World Position Offset.

Wet, Snow or Dust Surface in a material whose Weather is Automatic is a warning: the pass
would do it a second time. The terrain is Automatic: in the material of a layer these
nodes read a dry weather, and the pass puts the weather on the terrain as a whole.

### Weather data for shaders

Bevy's global uniform has time and nothing else, and cannot be extended. The weather
values, the surface state, the wind with its gust and the matrix of the depth map live in
one small buffer, **`OxwData`** in the shaders (`weather/types.wgsl`), bound in the surface
pass, in the far rain and in the graph materials (Bevy and Facet pipelines, bindings
123–125 with the precipitation map). It is the weather where the main camera is.

### Limits

- Patina lights what its rays hit with the material's own colour: bounced light does not
  know the ground is wet or white. The first version accepts it; passing `wetness` and
  `snow_cover` to its hit shading is a later step, to be weighed with
  [patina.md](patina.md).
- Snow has no thickness in Automatic. Footprints and trails are in *Later*.
- Cover is known only within the depth map: a far interior seen through a door counts as
  open.

## Lightning and thunder

- **When**: strikes follow a random schedule whose mean interval comes from `thunder`
  (about 6 s at 1, a minute at 0.2), computed from the level's time and a seed, so it is
  the same for every player. Gameplay can ask for one: `weather.strike(position)`.
- **Where**: a random point in a ring from 500 m to 8 km around the camera.
- **The bolt**: a branched path made on the CPU by midpoint displacement, drawn as
  additive strips facing the camera by a small pass of its own (the Ribbon of the VFX
  system joins particles in birth order and cannot branch). One to three restrikes.
- **The light**: a short directional flash from the bolt, a glow inside the clouds
  around it (a term added to the cloud pass), a lift of the sky light for the frames it
  lasts.
- **Thunder**: delayed by distance / 343 m/s. A crack under a kilometre, a rumble
  beyond, quieter and duller with distance.
- **Events**: `LightningStrike { position, distance }` for Rust and Tarsia.
- **Accessibility**: `r.weather.lightning_flash` (0–1) scales the flashes down to a soft
  glow, for players sensitive to them. The project settings expose it.

## Sounds

- A **Weather** bus under Master, next to Music and SFX, so a game and the player can
  set its level, and a zone can muffle it.
- Loops follow the **values**, not the presets: three rain loops crossfaded by `rain`
  (equal power), two wind loops plus a gust layer by wind speed, a blizzard wind, a dust
  wind. Thunder is a set of one-shots, near (four) and far (two), chosen by the strike.
  They are the sounds of the camera's place, zones included.
- **Under cover** the rain moves to a loop recorded inside and the wind fades. How much
  sky is above the camera comes from the precipitation depth map: a small compute pass
  looks at 2.5 m around it and the GPU sends back one number (`WeatherCover`), so any mesh
  is a roof, without colliders or volumes. A doorway is heard as one.
- The engine's clips are in the executable (`oxide_audio::weather_clips`, 11 MB). The
  recordings that did not loop have their end blended over their start, and every loop
  has the same level.
- The clips are replaceable on the Sky, like the effects: an empty field is the engine's.

Where the clips come from is in *Assets*.

## Forecast, seasons, climate

- **Climate** asset (`.oxclimate`): for each of the four seasons, a list of presets with
  a weight and a shortest and longest duration, and a temperature range for day and
  night.
- `Sky.forecast`: off, or a climate. With one, the Sky changes preset by itself, each
  change with the usual transition.
- The forecast is a **function of the level's time and a seed**, not a running random
  generator: `weather.forecast(hours)` tells what is coming (a weather report in the
  game), a saved game resumes the same weather, and every player has the same.
- The season comes from `day_of_year` and the hemisphere from `latitude`, both already on
  the Sky. `days_per_year` shortens the year for games where a day lasts minutes.
- **Temperature** is derived (season, hour, clouds, rain) and is a value for gameplay:
  breath, freezing water, what the characters wear.
- The engine ships a few climates (Temperate, Mediterranean, Tropical, Desert, Alpine,
  Arctic) written from public climate normals.

## Gameplay

The same things from Rust, Tarsia, the control API and the Live binds.

| What | Rust and Tarsia | Control API |
|---|---|---|
| Read the weather of the camera or of a place | `ViewWeather`, `WeatherAt::resolve(position)`; Tarsia: to do | `weather.state` (the level's values and surface state, their sources; `here`: the weather at `position` or at the camera, zones included; `open_sky`) |
| Change preset | `weather.change("weather/rain", over: 30s)` | `weather.set preset=… transition=…` |
| Pin or release a value | `weather.set(rain: 0.8)`, `weather.release(rain)` | `weather.set_value`, `weather.release_value` |
| Lightning | `weather.strike(position)` | `weather.strike` |
| Forecast | `weather.forecast(hours)` | `weather.forecast` |
| Presets | | `weather.presets`, `weather.preset.get`, `weather.preset.set` |

Events: `WeatherChanged` (from, to), `RainStarted`, `RainStopped`, `SnowStarted`,
`SnowStopped`, `LightningStrike`.

Live destinations work without new code, because the values are reflected fields:
`Sky.values.rain` bound to a fader makes it rain on stage.

## In the editor

- **Sky, Details › Weather**: the preset as a grid of icons with names; the transition;
  one slider per value showing the preset's number, with a pin to override it; the
  surface state with *Simulated* or *Manual*; the forecast.
- **Preview Weather**: a menu on the viewport toolbar with the same grid. It shows a
  preset in the viewport without changing the level, and says so with a badge until it
  is turned off. Tooltip with its shortcut.
- **Weather Preset editor**: double click on a `.oxweather`. The sliders, and the
  viewport previews the preset while the document is open.
- **Icons**: one per engine preset (thirteen), plus Weather Preset, Climate and Preview
  Weather. Drawn by `docs/brand/icons/icons-weather.ps1` in the style of the other
  icons, in the blue of the Sky family. Meteocons (MIT) is a reference for the shapes,
  nothing is copied from it. A project preset picks one of the thirteen.
- Words on screen are about the weather ("Rain", "Wet ground", "Under cover"), never
  about passes or buffers.

## Shared with water and zones

Agreed with the water session on 2026-12-18; [zones.md](zones.md) and
[water.md](water.md) say the same from their side. The names of the water's code below
are those of its crates (`oxide_water`, `oxide_render::water`).

| Piece | Agreement | Built by |
|---|---|---|
| Weather as a zone target | the values are numeric fields that interpolate. An override may name a preset: it **expands** into the preset's values, each blended as a number, and never switches at the half-way point. A zone that sets a preset and one field of it uses the field for that value | zones |
| Order on a camera | the level's values; zones resolve the weather at the camera; the Sky computes its layer (clouds, fog, exposure) **for that camera** from the resolved weather; zones apply their own Render Settings overrides; scalability caps. `SkyLayer` stops being one resource for the whole level | zones, step 1 of [zones.md](zones.md) |
| Evaluation at any position | `zones.resolve::<Weather>(position)` in Rust, a position in `zone.state` and in Tarsia: "is it raining on this actor?", the sound at a listener | zones |
| Wind | one wind, owned by the weather. A water body has `wind: FromWeather` by default, or its own values. The weather writes the steady wind of the level into the resource `oxide_water::LevelWind` (speed in m/s, direction in radians); while it holds `None` the bodies use their own wind | weather |
| Capture from above | one piece of `oxide_render`: an orthographic depth-only camera that draws Bevy and Facet meshes into a texture, with its matrix. Each client gives a rectangle, a direction, a resolution, a filter and when to refresh. Flow asks once, straight down, up to 4096², static meshes only, without water and translucents, as world heights in metres, and reads it back to the CPU; the weather keeps a small one that follows the camera, along the fall of the rain. An entity can opt out of each use separately: a glass roof shelters from the rain and is not part of a river bed | whoever needs it first |
| Wet lens | one lens pass for the engine, with a `LensWetness` input per camera fed by several sources (the strongest wins). A source gives an amount and a kind: `sheet`, a film that runs off after a dive, or `drops`, from the rain when the camera is in the open. The pass is `oxide_render::lens_wetness`, the input the component `LensWetness { sheet, drops }` on the camera: the water writes `sheet`, the weather writes `drops` (0 to 1) and adds no pass of its own | water builds the pass, weather writes `drops` |
| Rain on water | the weather publishes `rain` resolved at a position and the depth map with its matrix; the water draws the rings of the drops as detail in its normals (no displacement, nothing in the water query); drops use the "collide with water" module. The input the water takes for the rings is designed by the two together before either side writes code | water |
| Wet things | the wet-surface function and its inputs are written with the weather (*Surfaces*). Water feeds two of them: a texture from above for the shore and for where a Flow domain has just been, and a value per entity that rises under water and dries afterwards | weather builds the function and the inputs |
| Zone catalog | the weather's targets are listed next to the water's (`Water.wave_scale`) in `other_targets()` of `oxide_runtime/src/zones.rs` | weather adds its own |
| Puddles | a look of the surfaces. They are not water bodies, do not answer the water query and nothing floats in them | weather |

Three rules keep the sea the same for every player, and bound what the wind may do:

- The sea uses the **weather of the level**, not the weather a zone gives to one camera.
  A zone that raises the wind over a region reaches the water there as a local scale of
  the waves, evaluated at the place of the water (`zones.resolve::<Weather>(point)`), as
  does a zone set on the water body itself.
- The sea follows the wind over a response time of minutes, set on the body: a
  thunderstorm raises it gradually.
- Only the steady wind reaches the waves. Gusts are for what is seen and heard near the
  camera: grass, rain, clouds, sound.

## Where the code goes

| Piece | Crate |
|---|---|
| Weather values, `.oxweather` and `.oxclimate` formats, forecast and lightning schedule as pure functions (no Bevy, used by the editor) | `oxide_weather_core` |
| Sources and resolution, surface state, events, `WeatherData`, precipitation depth map, engine effects, surface pass, lightning | `oxide_render::weather` (Bevy) |
| Control methods (`oxide.weather.*`) and the sounds on the Weather bus | `oxide_runtime::weather` |
| Camera Box, Ground Surface, Wind, collision from above | `oxide_render::vfx` |
| Capture from above | `oxide_render` |
| Weather nodes | `oxide_render::material_graph` |
| Weather bus | `oxide_audio` |
| Zones, splines | `oxide_runtime` ([zones.md](zones.md)) |

`Sky` stays in `oxide_render::sky` and keeps the sun, the time and the exposure; its
weather fields hold the preset path and the overrides, and the resolved values come from
`LevelWeather` in `oxide_render::weather`. The planned `oxide_weather` crate was not made:
the resolution needs the Sky and the render settings, which live in `oxide_render`, and a
crate between them would only forward types.

The engine's effects, generated textures and sounds are embedded in the crates, as the
shaders are, so a new project has weather without copying files.

## Assets

Nothing here comes from Ultra Dynamic Sky.

| Need | Source | Licence |
|---|---|---|
| Rain streak, splash, snowflake, dust and far-rain textures | generated by the engine or drawn by us | ours |
| Ripples, puddle masks, streaks, snow sparkle | procedural in the shader | ours |
| Lightning | procedural | ours |
| Rain, wind and thunder sounds | 18 Freesound sounds chosen by ear on 2026-12-18, in `crates/oxide_audio/assets/weather/` with a `.LICENSE.md` beside each (author, link, changes), played by the engine. They are made from Freesound's MP3 previews, since the originals need an account; replace them with the original uploads when one is available | CC0 |
| Snow, mud, wet ground materials for the Showcase | ambientCG, Poly Haven | CC0 |
| Preset icons | drawn by us | ours |
| Moon, star map (later) | NASA CGI Moon Kit, NASA Deep Star Maps 2020 | public domain, credit NASA |

Every third-party file is listed in a `CREDITS.md` next to it with source, author and
licence. Not usable: BBC Sound Effects, the Sonniss bundles, the Columbia rain streak
database (no licence), the ESA and Yale star catalogues. Sounds generated with ElevenLabs
are not usable either: its terms (ElevenCreative Terms, Exhibit 4, section 2) allow the
output only combined with other material and forbid making it available "as isolated
audio files", which is what a file in this repository or in a template is. A game may
use them in its own build.

## Sources

Designs and shaders are ported from permissive projects and re-verified; GPL projects
and papers are read for ideas only.

| Source | Licence | What we take |
|---|---|---|
| [Wicked Engine](https://github.com/turanszkij/WickedEngine) | MIT | Rain depth pass along the rain direction, weather component |
| three.js [rain](https://raw.githubusercontent.com/mrdoob/three.js/dev/examples/webgpu_compute_particles_rain.html) and [snow](https://raw.githubusercontent.com/mrdoob/three.js/dev/examples/webgpu_compute_particles_snow.html) compute examples, `LightningStrike.js` (r150) | MIT | Drops against a height target, splashes at the hit point, bolt generation |
| [bevy_elements](https://github.com/bevy-coven/bevy_elements) | MIT OR Apache-2.0 | A Bevy 0.20 reference for lightning timing, the scheduler and the weathered material. Two months old and not reviewed by its authors: read and re-verify, never a dependency |
| [bevy_weather](https://github.com/etwodev/bevy_weather) | MIT OR Apache-2.0 | Climate as a function of the clock, `forecast()` |
| [Torque3D](https://github.com/TorqueGameEngines/Torque3D) `Precipitation` | MIT | The box that follows the camera |
| Lagarde, *Water drop* [2a](https://seblagarde.wordpress.com/2012/12/27/water-drop-2a-dynamic-rain-and-its-effects/), [2b](https://seblagarde.wordpress.com/2013/01/03/water-drop-2b-dynamic-rain-and-its-effects/), [3b](https://seblagarde.wordpress.com/2013/04/14/water-drop-3b-physically-based-wet-surfaces/) | articles | Far rain layers, depth map from above, puddles and ripples, the wet-surface model |
| Tatarchuk, [*Artist-Directable Real-Time Rain Rendering in City Environments*](https://advances.realtimerendering.com/s2006/Chapter3-Artist-Directable_Real-Time_Rain_Rendering_in_City_Environments.pdf) | course notes | The whole picture of a rainy scene |
| Schneider, [*The Real-Time Volumetric Superstorms of Horizon Forbidden West*](https://gdcvault.com/play/1028023/The-Real-Time-Volumetric-Superstorms) | talk | Lightning inside clouds |
| Rockenbeck, [*Simulating Wind in Ghost of Tsushima*](https://www.gdcvault.com/play/1027124/Blowing-from-the-West-Simulating) | talk | One wind for particles, grass and cloth |
| Veloren, OpenMW | GPL-3.0 | Ideas only: no code is read into ours |
| [Ultra Dynamic Sky documentation](https://ultradynamicsky.com/Documentation/V10/10-0.html) | public documentation | The feature checklist |

What Bevy 0.20 gives and we use: the atmosphere and its environment light, `FogVolume`,
depth-only cameras for the capture, screen-space reflections, `bevy_curve` for the
transitions. It has no particles, wind, moon or stars.

## Showcase

`levels/weather.scn.ron` in the Showcase template, kept up to date with the engine: a
courtyard with a porch and a house with an open door (cover), surfaces of different
materials (cobblestones with the water in their joints, plaster, steel, a screen that
stays dry), banners in the wind, a storm and a snowfield one can walk into, a day that
passes, and the presets on the number keys during Play (`src/weather_keys.rs`).

## Tests

- Values: interpolation of every value, of the wind through opposite directions, of a
  preset inside a zone.
- `.oxweather` and `.oxclimate` read and written; every engine preset valid.
- Surface state: wetting, drying, snow melting into wetness, pinned values, one state per
  source.
- Forecast and lightning schedule: the same answer for the same time and seed, in any
  order of calls.
- Depth map: the matrix for a tilted rain, the snapping, a point under a roof and one
  beside it.
- Shaders: the wet and snow functions leave a dry, clean surface unchanged; the surface
  pass skips flagged pixels.
- Levels: a level without rain renders the same with the system on.
- Every new Bevy system has its `initialize` test.

## Order of work

Each phase ends usable, documented, in the Showcase, with its control API methods, its
icons and its page of the documentation site.

1. **Weather and precipitation**
   - Values, `.oxweather`, the thirteen presets, `Sky.weather` as a path, overrides by
     value; levels of the repository updated; icons; Details and Preview Weather.
   - Wind: the one wind, gusts, the clouds and the Simple Wind node on it, the Wind node.
   - Capture from above and the precipitation depth map.
   - VFX: Camera Box, Wind, collision from above, Ground Surface.
   - Rain, splashes, snow; far rain.
   - Weather bus, rain and wind loops, cover.
   - `weather.*` in Rust, Tarsia and the control API; events.
2. **Surfaces**: `WeatherData`, surface state, the surface pass (wet, puddles, ripples,
   streaks, snow), the Weather option of materials, the Weather nodes, the terrain.
3. **Storms**: lightning, flash and cloud glow, thunder, `r.weather.lightning_flash`;
   dust, dust cover.
4. **Forecast**: `.oxclimate`, seasons, temperature, the engine's climates,
   `weather.forecast`.
5. **Zones**: the weather as a zone target (`weather/zones.rs`), with a ground of its own
   for each zone.

### Later

Drops on the lens (with the water's wet lens); rainbow; a textured moon with phases and a
star map; aurora; heat haze; hail; footprints and trails in snow; wet characters;
weather that differs within one picture; Patina aware of wet and snowy ground.

## Two rules for whoever writes a shader here

- **The sun is `sun_index()`** (`sun_light.wesl`), never `directional_lights[0]`: Bevy puts the lights without shadows first, and the flash of a lightning is one of them.
- **What the wind moves is added up frame by frame** on the CPU (`CloudDrift` in `clouds.rs`, `advance_phase` in `facet/bulk.rs`), never computed as `wind * time`: the wind changes with the gusts, and the product jumps, the more the longer the game has run.
