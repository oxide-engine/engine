# Console variables (`oxide_cvar`)

A console variable is a value of the **engine or the machine** with a
stable name, for example `r.patina.radiance_cache`. It is set from a file,
the command line, the console and the control API. Scene data (`RenderSettings`, the
Tarsia `system`s) are not console variables. The plan and phases are in
[console-variables-plan.md](console-variables-plan.md).

Status: **phase 6, plan complete**. The game has the registry, reads files and the command line, and
answers via BRP and the control API. It registers rendering scalability (`r.*`),
Patina GI (`r.patina.*`) and Tarsia (`tarsia.*`). In the editor there are the
console line at the bottom of the Output Log and the Console Variables panel; the
`sg.*` quality levels set the `r.*` together; the same console runs
commands (`stat fps`, `screenshot`, `help`).

## List

Rendering scalability (`RenderScalability`, `oxide_render::scalability`).
They are caps: they lower the cost, they do not change the look chosen in the scene's
`RenderSettings`. The defaults are the quality a game starts with, High
([the quality levels](#quality-levels-sg)). With the editor viewport's
quality limits, the lowest always applies.

| Name | Default | What it limits |
|---|---|---|
| `r.screen_percentage` | 0 | resolution the game is drawn in, per side, in percent of the window (25–100); 0 is what the antialiasing wants, 67 with TSR and FSR and 100 with the others. With TSR, FSR or TAA the frames before fill in the rest ([rendering.md](rendering.md)); the editor view has its own, in the quality menu of the viewport |
| `r.temporal_sharpness` | 6 | with TSR or TAA, how close to a pixel a sample must fall to count for it: higher is sharper, lower is smoother (2.3 is the wide filter of most temporal anti-aliasing) |
| `r.fsr.reactive_mask` | 1 | with FSR, how much less the frames before count where see-through things (particles, glass, water) changed the picture (0–4): higher leaves less of a trail behind them, lower is steadier; 0 does not run the pass ([rendering.md](rendering.md#fsr-31)) |
| `r.clouds.max_steps` | 128 | steps of the volumetric clouds (8–256) |
| `r.clouds.shadows` | 1 | cloud shadows on the ground; 0 does not run the pass |
| `r.clouds.max_distance` | 0 | maximum cloud distance in meters, 0 for no limit (with few steps it avoids banding at the horizon) |
| `r.facet.pixel_error` | 1.5 | pixels the shape of a model may be off when it is simplified from afar (0.25–8): higher is faster, lower is finer |
| `r.facet.shadow_error` | 4 | texels of a shadow map the shape of what casts the shadow may be off (0.25–16): higher is faster, lower is finer |
| `r.facet.stats` | 0 | writes in the log every two seconds what virtual geometry examines and draws |
| `r.height_fog.max_steps` | 64 | steps of the height fog (4–128) |
| `r.ssr.enabled` | 1 | 0 turns off screen-space reflections on all cameras |
| `r.contact_shadows.enabled` | 1 | 0 turns off contact shadows |
| `r.motion_blur.max_samples` | 16 | motion blur samples per side; 0 turns it off |
| `r.ssao.max_quality` | `High` | highest SSAO quality (`Low`, `Medium`, `High`, `Ultra`) |
| `r.shadows.directional_map_size` | 2048 | side of the directional lights' shadow map, rounded to a power of two |
| `r.shadows.point_map_size` | 512 | side of the shadow map of point lights and spot lights, power of two |
| `r.shadows.soft_sun` | 1 | shadows of the sun as soft as its size makes them ([the shadows of the sun](rendering.md#the-shadows-of-the-sun)); 0: the same narrow edge everywhere |
| `r.shadows.sun_cascades` | 6 | the most cascades the shadows of a sun are split in, 1 to 10. A sun gets as many as it takes for none to be more than three times as deep as the one before ([the cascades of the sun](rendering.md#the-cascades-of-the-sun)) |
| `r.shadows.sun_distance` | 1 | how far the shadows of a sun reach, as a share of what its level asks for |
| `r.shadows.plant_reach` | 150 | how far from the camera a plant of the terrain casts a shadow, in times its height: grass for some tens of metres, trees as far as they are seen; 0: every plant as far as it is seen |
| `r.shadows.still_lights` | 1 | point and spot lights draw their shadow map again only when something that they reach changes ([the lamps at rest](rendering.md#the-lamps-at-rest)); 0: at every frame |
| `r.shadows.virtual` | 1 | virtual shadow maps for the sun in place of its cascades: a shadow texel of about a pixel, near and far ([virtual-shadow-maps.md](virtual-shadow-maps.md)). 0: the cascades, which a card that does not run Facet has in any case |
| `r.shadows.virtual_resolution_bias` | 0 | levels coarser (up to 4) or finer (down to -2) than a texel for a pixel; a level coarser is a quarter of the pages |
| `r.shadows.virtual_pool_pages` | 2048 | pages of 128 texels kept, 64 kB each; when a picture needs more its shadow texels get coarser |
| `r.shadows.virtual_moving_pages` | 1024 | pages drawn at every frame for what moves, 64 kB each |
| `r.shadows.virtual_moving_texel` | 50 | the shadow of what sways moves with it where a texel is up to so many millimetres in a picture of 1080 rows with upscaling, some 50 to 70 m from the camera; farther away it stands still. 0: nowhere |
| `r.shadows.virtual_moving_finest_texel` | 5 | what moves is not drawn with texels finer than so many millimetres |
| `r.shadows.virtual_moving_error` | 3 | texels the shape of what moves may be off (1–8); with more than 2 one of the levels near the camera is filled from the next one instead of drawn |
| `r.shadows.virtual_pages_per_frame` | 512 | the most pages drawn in a frame, beside those of what moves; the others wait and show the wider level meanwhile. Each has 64 kB of its own |
| `r.shadows.virtual_normal_offset`, `r.shadows.virtual_depth_offset` | 1.5 | how far off a surface its shadow is read, in texels, along its normal and towards the sun |
| `r.shadows.virtual_stats` | 0 | writes in the log every two seconds how many pages are asked for, kept and drawn; the views of the editor's Visualize menu show the same on the screen ([to look inside](virtual-shadow-maps.md#to-look-inside)) |
| `r.displacement.max_triangles` | 8000000 | triangles that the meshes subdivided for Displacement have together (100,000–100,000,000); beyond it the heaviest get longer edges ([material-graph.md](material-graph.md)) |
| `r.displacement.max_distance` | 25 | how far from the camera Displacement moves and subdivides the meshes, in metres (0–1000; 0 has no end); it fades before it ends, and a material can have a distance of its own |
| `r.streaming.enabled` | 1 | 0: the textures of the models are loaded whole ([texture streaming](rendering.md#texture-streaming)) |
| `r.streaming.pool_mib` | 2048 | memory for the textures of the models, in MiB; when what is seen does not fit, the largest lose a mip first |
| `r.streaming.upload_mib` | 16 | how much of the textures on their way is copied to the GPU in a frame, in MiB |
| `r.vt.pool_mib` | 256 | memory of the tiles of the [streaming virtual textures](virtual-textures.md#streaming-virtual-textures), in MiB |
| `r.vt.upload_tiles` | 64 | tiles copied to the GPU in a frame at most |
| `r.terrain.displacement` | 1 | gives the ground near the camera the relief of its layers ([the relief of the ground](terrain.md#the-relief-of-the-ground)); 0: as smooth as its samples |
| `r.terrain.displacement_distance` | 64 | metres from the camera where the relief has gone flat |
| `r.terrain.virtual_texture_size` | 1024 | texels per side of each level of the shape of the ground (relief and height), rounded to a power of two (1024: a centimetre near the camera) |
| `r.terrain.virtual_texture` | 1 | 0: no landscape reads its look from its [Runtime Virtual Texture](virtual-textures.md#runtime-virtual-texture-the-ground), for comparison |
| `r.terrain.virtual_texture_mib` | 160 | memory of the pages of a landscape that does not choose it, in MiB |
| `r.terrain.virtual_texture_pages` | 32 | pages of the ground drawn in a frame at most |
| `r.terrain.virtual_texture_compression` | 1 | 0: the pages of the ground stay as they are drawn, for comparison |
| `r.patina.distance_field_mib` | 64 | video memory of the distance fields of the meshes, in MiB (16–256); a level that needs more gets coarser fields, the heaviest meshes first |
| `r.patina.max_quality` | `High` | highest Patina GI quality (`Low`, `Medium`, `High`, `Ultra`) |
| `r.water.max_cascades` | 4 | wave cascades the water draws (1–4); fewer drops the finest ripples first, floating bodies still feel every cascade |
| `r.water.screen_reflections` | 1 | 0: the water does not reflect what is on screen |
| `r.water.traced_reflections` | 1 | 0: no Patina rays for the water's reflections (they run only on cameras with Patina, from Medium) |
| `r.water.caustics` | 1 | 0 turns off the caustics under the water |
| `r.water.spray_density` | 1 | scales the spray of bows and falls (0–1) |
| `r.water.wakes` | 1 | 0 turns off the wakes of floating bodies |

Shadow map sizes are given with these variables, not by inserting
`DirectionalLightShadowMap` or `PointLightShadowMap` in the game: the variable
system rewrites them when they change.

Patina GI (`PatinaSettings`): `r.patina.cached_lighting_pre_exposure_ev`,
`r.patina.hardware_ray_tracing`, `r.patina.lighting_data_format`,
`r.patina.radiance_cache`, `r.patina.trace_distance_scale`, `r.patina.crown_openness`
(how much of the light of the sky gets through the crown of a tree, 0 = the crowns are solid),
`r.patina.character_shadows` (1: strength of the [soft shadow of characters](patina.md#characters) in the indirect light, 0 turns it off),
`r.patina.saved_fields_mib` (2048: disk space of the distance fields kept between runs, 0 keeps nothing).

Tarsia: `tarsia.instruction_budget`, `tarsia.time_travel`,
`tarsia.time_travel_ticks` (see [tarsia.md](tarsia.md)).

The complete, up-to-date list for the running game: `oxide editor cvar.list`.

## Quality levels (`sg.*`)

Scalability groups (`oxide_render::scalability_groups`).
Each group has a level `Low`, `Medium`, `High`, `Ultra` (also `0`–`3`) and
writes its `r.*` with the "scalability" source (in the panel: Quality).
A game starts at **High**.

| Group | Variables |
|---|---|
| `sg.overall` | sets all the groups below |
| `sg.geometry` | `r.facet.pixel_error`, `r.displacement.max_triangles`, `r.displacement.max_distance` |
| `sg.shadows` | `r.shadows.*`, `r.facet.shadow_error`, `r.contact_shadows.enabled` |
| `sg.effects` | `r.ssr.enabled`, `r.motion_blur.max_samples`, `r.ssao.max_quality`, `r.terrain.*` |
| `sg.volumetrics` | `r.clouds.*`, `r.height_fog.max_steps` |
| `sg.gi` | `r.patina.max_quality`, `r.patina.distance_field_mib`, `r.patina.trace_distance_scale`, `r.patina.character_shadows` |
| `sg.textures` | `r.streaming.pool_mib`, `r.vt.pool_mib`, `r.terrain.virtual_texture_mib` |
| `sg.water` | `r.water.*` |

The values of each level (the `TABLE` in the code). Low and Medium come
from the editor viewport's quality; High is the defaults, so at High nothing
changes (a test checks it, variable by variable).

| Variable | Low | Medium | High | Ultra |
|---|---|---|---|---|
| `r.facet.pixel_error` | 3 | 2 | 1.5 | 1 |
| `r.displacement.max_triangles` | 2000000 | 4000000 | 8000000 | 16000000 |
| `r.displacement.max_distance` | 8 | 15 | 25 | 40 |
| `r.shadows.directional_map_size` | 512 | 1024 | 2048 | 2048 |
| `r.shadows.point_map_size` | 256 | 512 | 512 | 1024 |
| `r.shadows.soft_sun` | 0 | 1 | 1 | 1 |
| `r.shadows.sun_cascades` | 3 | 4 | 6 | 10 |
| `r.shadows.sun_distance` | 0.5 | 0.75 | 1 | 1 |
| `r.shadows.plant_reach` | 20 | 60 | 150 | 300 |
| `r.facet.shadow_error` | 4 | 4 | 4 | 2.5 |
| `r.shadows.virtual` | 0 | 1 | 1 | 1 |
| `r.shadows.virtual_resolution_bias` | 1 | 0.5 | 0 | 0 |
| `r.shadows.virtual_pool_pages` | 1024 | 1536 | 2048 | 4096 |
| `r.shadows.virtual_moving_pages` | 512 | 768 | 1024 | 2048 |
| `r.shadows.virtual_pages_per_frame` | 512 | 512 | 512 | 1024 |
| `r.shadows.virtual_moving_finest_texel` | 20 | 10 | 5 | 5 |
| `r.shadows.virtual_moving_error` | 4 | 4 | 3 | 2 |
| `r.contact_shadows.enabled` | 0 | 1 | 1 | 1 |
| `r.ssr.enabled` | 0 | 1 | 1 | 1 |
| `r.motion_blur.max_samples` | 1 | 1 | 16 | 32 |
| `r.ssao.max_quality` | Low | Low | High | Ultra |
| `r.terrain.displacement` | 0 | 1 | 1 | 1 |
| `r.terrain.displacement_distance` | 16 | 32 | 64 | 64 |
| `r.terrain.virtual_texture_size` | 512 | 512 | 1024 | 1024 |
| `r.terrain.virtual_texture_pages` | 12 | 20 | 32 | 48 |
| `r.terrain.virtual_texture_mib` | 64 | 96 | 160 | 256 |
| `r.clouds.max_steps` | 24 | 48 | 128 | 256 |
| `r.clouds.shadows` | 0 | 1 | 1 | 1 |
| `r.clouds.max_distance` | 15000 | 25000 | 0 | 0 |
| `r.height_fog.max_steps` | 12 | 24 | 64 | 128 |
| `r.patina.max_quality` | Low | Medium | High | Ultra |
| `r.patina.distance_field_mib` | 32 | 64 | 64 | 128 |
| `r.patina.trace_distance_scale` | 0.5 | 0.75 | 1 | 1 |
| `r.patina.character_shadows` | 0 | 1 | 1 | 1 |
| `r.streaming.pool_mib` | 512 | 1024 | 2048 | 3072 |
| `r.vt.pool_mib` | 96 | 160 | 256 | 512 |
| `r.water.max_cascades` | 3 | 4 | 4 | 4 |
| `r.water.screen_reflections` | 0 | 1 | 1 | 1 |
| `r.water.traced_reflections` | 0 | 0 | 1 | 1 |
| `r.water.caustics` | 0 | 1 | 1 | 1 |
| `r.water.spray_density` | 0.25 | 0.5 | 1 | 1 |
| `r.water.wakes` | 0 | 1 | 1 | 1 |

How they combine:

- at High a group does not write its values but removes them: the
  default or the project's value applies again;
- at the other levels the group writes them, but for what the project chose
  ([below](#the-values-of-a-project)); an `r.*` set in `Saved/cvars.toml`, with
  `--set` or in the session wins over the group;
- `sg.overall` sets the groups with the same source: a group set by
  hand (for example `sg.shadows High` while `sg.overall` is `Low`) stays;
- a player who picks Ultra in the settings of the game (`GameSettings`) also gets
  the Ultra level of `sg.gi`, or the default would hold global illumination at High. What the
  project says of it holds ([below](#the-values-of-a-project)), and another quality
  gives back the level there was.

For example, in the project: `"sg.overall" = "Medium"` in `[cvars]`; for a
player: `--set sg.volumetrics=Low`.

### The values of a project

A project says in its file the values it wants, for every level and for each:

```toml
[cvars]
"r.shadows.virtual_moving_error" = 1

[scalability.low]
"r.shadows.virtual_moving_error" = 3
"r.screen_percentage" = 50

[scalability.ultra]
"r.patina.distance_field_mib" = 192
```

For each variable the first of these that has a value decides:

1. the player: the session, `--set`, `Saved/cvars.toml`;
2. `[scalability.<level>]` of the project, at that level;
3. below High, the lighter of `[cvars]` of the project and the engine's table;
4. from High up, `[cvars]` of the project;
5. the engine's table, and the default.

So a level never makes worse what a project chose, and who picks Low still gets something
lighter. Nor does Ultra make finer what the project named: a game that turns something off in
`[cvars]` has it off at Ultra too. What Ultra is to add goes in `[scalability.ultra]`.

"Lighter" is towards the value of Low in the table, whichever way that is: 4 is lighter than 1
for an error, 24 than 128 for the steps. Where 0 is no limit (`r.clouds.max_distance`,
`r.shadows.plant_reach`, `r.displacement.max_distance`) it is the heaviest value of all. The
levels `sg.*` themselves go by the same rule (`"sg.gi" = "Medium"` in `[cvars]` keeps global
illumination from going beyond Medium, for a player who picks Ultra too).

The variables of the table follow their own group, `sg.shadows` say; any other variable can
be in a level too, and follows `sg.overall`. A name that does not exist ends up in the log.

They are edited in the file, in **Edit › Project Settings… › Quality**, or from outside:

```powershell
oxide editor project.set key=scalability.ultra value="r.patina.distance_field_mib = 192"
```

and hold from the next start of the game. The packaged game has them in its archive.

The other Patina variables are not quality levels and stay out of the
groups: `r.patina.radiance_cache` (turning it off costs more),
`r.patina.lighting_data_format` (the default is already the lightest format),
`r.patina.cached_lighting_pre_exposure_ev` (exposure, not quality),
`r.patina.hardware_ray_tracing` (GPU choice; at Ultra quality Patina already uses
hardware ray tracing if available).

## DEV variables

Variables with the `DEV` flag are rejected in Shipping builds (the `dist`
profile, which packaging passes to the game as `OXIDE_PROFILE`) and allowed in
all the others, including Development. There is no startup option to turn
them back on.

## Using them

### In the editor

**Console line** at the bottom of the Output Log (Editor view):

- `r.clouds.max_steps` prints the value and where it comes from;
- `r.clouds.max_steps 32` sets it for the session;
- `r.clouds.max_steps ?` prints the help (type, limits, default value);
- a command (`stat fps`, `screenshot`, `help`) is run by the game: see
  [Commands](#commands);
- while you type, a menu suggests commands and variables together, marked
  Command or Variable, with the value (or the arguments) and the short help: up
  and down arrows to choose, Tab to complete, Esc to close it;
- with no menu open, the arrows scroll the command history;
- errors are red and written as sentences
  (`Unknown command or variable: r.foo`).

**Console Variables panel** (Window > Console Variables):

![Console Variables panel](console-variables/panel.png)

- one row per variable, grouped by prefix, with search by name or
  description; at the top the Scalability group with the `sg.*` levels;
- the value is changed in the row: checkbox for yes/no, buttons for
  choices, field for numbers and text (Enter or a click outside confirms, Esc cancels);
- the "Set by" column says who decided the value: Default, Project, Quality,
  User, Command line, Session; the help is in the name's tooltip;
- "Save to Project" writes a session value to `Saved/cvars.toml`,
  Reset removes it (with the file, if it was saved); "Save Session Values to
  Project" saves them all;
- "Restart needed" marks the values that apply from the next game start;
- the panel updates by itself when values change elsewhere (console,
  control API, CLI).

Session values stay after `game.restart`: the editor passes them to the game
again as `--set` at every start.

### Control API and CLI

From the editor (control API, so also from the CLI):

```powershell
oxide editor cvar.list prefix=r.patina
oxide editor cvar.get name=r.patina.radiance_cache
oxide editor cvar.set name=r.patina.radiance_cache value=0
oxide editor cvar.set name=r.patina.trace_distance_scale value=0.5 save=true
oxide editor cvar.reset name=r.patina.trace_distance_scale save=true
```

- `cvar.list` returns `cvars` (one `CvarInfo` per variable) and `text`,
  the readable list.
- `cvar.set` without `save` applies to the editor session: the editor
  passes it to the game again as `--set` at every start, so it stays after
  `game.restart`. With `save` it goes to `Saved/cvars.toml` and stays forever on
  this machine.
- `cvar.reset` removes the session values (runtime and command line);
  with `save` also the one in `Saved/cvars.toml`.

At editor startup: `oxide_editor --set r.patina.radiance_cache=0` (also
repeated) passes the value to the game at every start.

The game on its own: `my_game.exe --set r.patina.radiance_cache=0`.

In the project, the `.oxideprj` file:

```toml
[cvars]
"r.patina.trace_distance_scale" = 0.75

[cvars.r.patina]
radiance_cache = true
```

Packaging writes them in the archive of the game, with those of each quality level
([above](#the-values-of-a-project)), so a shipped game starts with the same values; `--set`
still wins over them.

`Saved/cvars.toml` has the same format without the `[cvars]` section; the
`.gitignore` of new projects excludes it. A broken file, an unknown name
or a wrong value end up in the game log: startup never stops.

Game BRP (`oxide_protocol::cvar::methods`): `oxide.cvar.list`,
`oxide.cvar.get`, `oxide.cvar.set`, `oxide.cvar.reset`, with the same
parameters as the control API.

## Names

Lowercase, with dots, fields in snake_case. Prefixes: `r.` rendering, `p.`
physics, `a.` audio, `ui.` interface, `tarsia.` language, `sg.` quality
groups. Names are compared case-insensitively.

## Declaring variables

Every field of a reflected `Resource` becomes a variable `prefix.field`;
nested structs add a level.

```rust
use oxide_cvar::{CvarAppExt, CvarFlags, CvarHelp, CvarRange, CvarSkip};

#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
pub struct PatinaSettings {
    #[reflect(@CvarRange::new(0.0, 4.0), @CvarHelp("Scales every trace distance."))]
    pub trace_distance_scale: f32,
    #[reflect(@CvarFlags::RESTART)]
    pub hardware_ray_tracing: bool,
    #[reflect(@CvarSkip)]
    pub internal: u32,
    pub quality: PatinaQuality, // → r.patina.quality.*
}

app.add_plugins(oxide_cvar::CvarPlugin)
    .register_cvars::<PatinaSettings>("r.patina");
```

`register_cvars` initializes the resource if it is missing. The default of each variable
is the value the resource has at registration time.

| Field type | Accepted text |
|---|---|
| `bool` | `0 1 true false on off yes no` |
| integers (`i8`…`u64`, `isize`, `usize`) | number within the type's limits |
| `f32`, `f64` | finite number |
| enum with only data-less variants | variant name |
| `String` | the text as it is |

Other types (vectors, lists, `Duration`…) do not become variables for now.

Per-field attributes (those of a struct field also apply to its fields):

| Attribute | Effect |
|---|---|
| `@CvarHelp("…")` | help text, **in English** like the editor UI |
| `@CvarRange::new(min, max)` | numbers outside the limits are clamped to the limit, with a warning |
| `@CvarZeroIsNoLimit` | 0 is no limit, not the least: a quality level replaces a project's 0 with its own value below High. For every distance or count whose 0 means "all of it" |
| `@CvarFlags::DEV` | development only: rejected if `CvarRegistry::allow_dev` is off (packaged game) |
| `@CvarFlags::READ_ONLY` | cannot be set from any source |
| `@CvarFlags::RESTART` | after startup the value is saved but applies at the next start |
| `@CvarFlags::GAMEPLAY` | after startup a change applies from the start of the next fixed tick (`FixedFirst`) |
| `@CvarSkip` | the field does not become a variable |

Several flags together: `@CvarFlags::DEV.with(CvarFlags::RESTART)`.

## Sources and priority

Each variable keeps one value per source; the value of the highest source
that has one applies.

| `CvarSource` | From where |
|---|---|
| `Default` | the resource's value at registration |
| `Project` | `[cvars]` section of the project file |
| `Scalability` | the quality levels: `[scalability.*]` of the project, or the `sg.*` groups where `[cvars]` lets them ([which](#the-values-of-a-project)) |
| `User` | `Saved/cvars.toml` (local, excluded from git) |
| `CommandLine` | `--set name=value` |
| `Runtime` | console, control API, BRP |

A value set by a lower source stays pending
(`CvarApplied::Overridden`) and applies again when the sources above it
are removed with `reset_cvar`.

## API

All functions work on the `World`. The public API is deliberately small.

| Function | What it does |
|---|---|
| `set_cvar(world, name, text, source)` | sets from text; returns `CvarSetReport` (value written, whether it was clamped, `applied`: `Now`, `NextFixedTick`, `NextRestart`, `Overridden(source)`) |
| `reset_cvar(world, name, source)` | removes the value of a source |
| `cvar_info(world, name)` | `CvarInfo`: current value read from the `World`, default, deciding source, help, type, flags, limits, restart pending |
| `list_cvars(world, prefix)` | the `CvarInfo`s whose name starts with `prefix`, in alphabetical order |
| `format_cvar_list(&list)` | readable list, one row per variable: name, value, source (`*` if waiting for a restart), help |
| `preset_cvar(world, name, text, source)` | startup value even for a variable not yet registered; names never registered end up in the log at the end of `PostStartup` |
| `parse_set_args(args)` | the pairs of `--set name=value` and `--set=name=value` |

`CvarInfo`, `CvarSetReport` and `CvarKind` are `Serialize`: they are the format
of the upcoming control API and BRP.

Errors (`CvarError`, text in English because it goes to the user): unknown name
with up to five suggestions, read-only, development-only, invalid value
(with the allowed values), `Default` source.

### Change notification

When the registry writes a new effective value into the `World` it sends the
Bevy message `CvarChanged { name, value, source }` (with `CvarPlugin`). It does not
fire if the value does not change, nor if the code modifies the resource by itself.
The resource's change detection also fires only when the value really
changes.

### Other registries

The registry does not know where the value lives: each variable has a `CvarAccess`
(`read` and `write` of a `CvarValue` in the `World`). Reflected resources use their
own implementation; another registry (for example Tarsia's, whose
types have no `TypeId`) can register its variables with
`register_cvar(world, CvarDesc { name, help, kind, flags, range }, Box::new(access))`.

## Commands

Commands are actions, not values: they live in a separate registry
(`CommandRegistry` in `oxide_cvar`) but are typed in the same console
line. The game runs the whole line with `run_console_line`: a command,
`help`, or a variable (`name`, `name value`, `name ?`).

| Command | What it does |
|---|---|
| `help` | lists the commands |
| `help <name>` | the help of a command or a variable |
| `stat fps` | FPS and frame time at the top right in the game |
| `stat unit` | frame, game CPU, render CPU and GPU (if the GPU has timestamp queries) |
| `stat unitgraph` | the same times as `stat unit` with a graph of the last seconds, in real time |
| `stat gpu` | the most expensive GPU passes |
| `stat none` | removes the statistics |
| `screenshot [file]` | saves an image of the game in the project's `Saved/Screenshots` (without a name: `screenshot-YYYY-MM-DD-hhmmss.png`, UTC time) |
| `cvars [prefix]` | text list of the variables |
| `window [fullscreen \| windowed \| toggle \| 1920x1080]` | the window of a game started on its own (Alt+Enter toggles it); without an argument, how it is now |
| `quit` | closes a game started on its own; in the editor it answers that you must stop Play or close the editor |

`stat unit`, `stat unitgraph` and `stat gpu` read the profiler: in the editor it is always on, a
game started on its own turns it on with `--oxide-profiler`. `stat fps` does not
need it. A packaged game saves screenshots in its user data
folder (`%LOCALAPPDATA%\<title>\Saved\Screenshots`).

From the editor the line reaches the game with the BRP method `oxide.command.run`
(`{ "line" }` → `{ "text" }`); `oxide.command.list` gives the commands for
completion. From the control API, and so from the CLI:

```powershell
oxide editor console.run "line=stat fps"
oxide editor console.run "line=screenshot test"
oxide editor console.run line=help
```

It is `console.run` and not `command.run`: the latter runs the editor commands (the
command palette).

A game started on its own has the same console through [`oxide game`](gameplay.md#driving-a-game-on-its-own):
`oxide game run stat fps`.

### Registering a command

```rust
use oxide_cvar::CommandAppExt;

app.add_console_command("spawn_wave", "<count>", "Spawns a wave of enemies.", |world, args| {
    let count: u32 = args.first().and_then(|a| a.parse().ok()).ok_or("Give the number of enemies")?;
    // ... use the World ...
    Ok(format!("Spawned {count} enemies"))
});
```

- the name is lowercase, without spaces; arguments arrive already split (quotes
  keep spaces together: `screenshot "my photo"`);
- `usage` describes the arguments for `help`, `help` is a sentence in English;
- the returned text goes to the Output Log, an `Err` becomes a red line;
- the same name registered twice: the last one wins, with a warning.

Without `App` (for example from Tarsia's registry, which Antigravity will be able to
connect): `oxide_cvar::register_command(world, name, usage, help, |world,
args| ...)`. `list_commands(world)` and `run_console_line(world, line)`
complete the API.
