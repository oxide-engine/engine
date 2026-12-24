# Console variables: plan

Status: plan complete, phases 1–6 done (2026-12-07); usage and API in
[console-variables.md](console-variables.md).

## What they are and what they are not

A console variable (cvar) is a value of the **engine or the machine** with a
stable name (`r.patina.trace_distance_scale`), readable and editable from the
command line, from files, from the control API and from a console in the editor.

These do not become cvars:

- `RenderSettings` and the other scene components: they are content, decided
  by the artist, saved in the level;
- editor preferences (theme, language, layout): they stay in
  `preferences.rs`;
- asset import settings.

These become cvars: Facet and Patina budgets and quality, debug switches,
internal formats, internal resolution, audio backend, everything that today lives in
environment variables (`PATINA_MESHES`, `OXIDE_AUDIO`) or requires
recompiling.

## Architecture

### Where they live

Cvars live in the **game process** (Bevy), where the systems that read them
live. The editor keeps no copy: it asks the game for them via BRP, as it already
does for components.

A new small crate `crates/oxide_cvar` (depends only on `bevy_ecs`,
`bevy_reflect`, `bevy_app`), so `oxide_render`, `oxide_audio`,
`oxide_physics` can register their own without depending on
`oxide_runtime`.

### Declaration: reflected resources

No new macros and no global variables: a cvar is a **field of a reflected
`Resource`**, registered with a prefix.

```rust
// oxide_render/src/patina/settings.rs (already exists with Reflect)
app.register_cvars::<PatinaSettings>("r.patina");
// → r.patina.trace_distance_scale, r.patina.radiance_cache, …
```

- The name is `prefix.field` in snake_case; nested structs add a
  level (`r.patina.quality.probes`).
- The description is an explicit attribute, in English like the UI:
  `#[reflect(@CvarHelp("…"))]`. No `///` comments: the
  `reflect_documentation` feature would recompile all of Bevy in every build dir (decided
  on 2026-12-07; it can be reconsidered at the next Bevy update).
- Per-field options are custom reflect attributes:
  - `#[reflect(@CvarRange(0.0..=4.0))]` limits, with clamp and warning;
  - `#[reflect(@CvarFlags::DEV)]` development only: rejected in the packaged
    game (`shipping` configuration);
  - `#[reflect(@CvarFlags::READ_ONLY)]` read-only (statistics, GPU
    capabilities);
  - `#[reflect(@CvarFlags::RESTART)]` read only at startup: it can be set,
    but applies at the next start (and the editor says so);
  - `#[reflect(@CvarFlags::GAMEPLAY)]` touches the simulation: after startup a
    change applies from the start of the next fixed tick;
  - `#[reflect(@CvarSkip)]` excludes a field.
- Values are written through `ReflectResource`: the resource changes, change
  detection fires, `ExtractResource` carries it to the render world. Existing
  systems do not change.

### Values and priority (who wins)

Each cvar remembers **where** its value comes from, like Unreal's "set by".
A source cannot override one of higher priority.

| Priority | Source | Where |
|---|---|---|
| 1 (low) | default | the resource's `Default` |
| 2 | project | `[cvars]` section of the project file (`.oxideprj`) |
| 3 | scalability | quality group presets (phase 5) |
| 4 | user | `Saved/cvars.toml`, local to the machine, excluded from git (`.gitignore` of `oxide new`) |
| 5 | command line | `--set r.patina.radiance_cache=0` (also repeated) |
| 6 (high) | runtime | console, control API, BRP |

`cvar.reset` returns a variable to the value of the source below the runtime
one.

### Value conversion

From text to value via reflect, with the same types as today: `bool`
(`0/1/true/false/on/off`), integers, floats, enums by variant name (case-insensitive),
`String`. An invalid value changes nothing and
returns an error that lists the allowed values.

## Interfaces

1. **BRP in the game**: `oxide/cvar.list` (with prefix filter, value,
   default, source, description, flags), `oxide/cvar.get`, `oxide/cvar.set`,
   `oxide/cvar.reset`.
2. **Editor control API**: `cvar.list`, `cvar.get`, `cvar.set`,
   `cvar.reset`, which forward to the game. From the CLI it works right away with the existing
   form:
   `oxide editor cvar.set name=r.patina.radiance_cache value=0`.
   `CONTROL_VERSION` goes up and `editor.help` is updated.
3. **Game startup**: `LaunchArgs` learns `--set name=value`. Variables
   set at runtime by the editor survive `game.restart` and hot
   restart: the editor passes them again at startup as a command line.
4. **Console in the editor** (English UI with i18n): command line at the bottom
   of the Output Log drawer, autocompletion on names, description and
   current value in the suggestion, history, `?` after a name for help.
   A "Console Variables" panel with search, modified values highlighted and
   reset, for those who do not want to type.

## What gets migrated

- `PatinaSettings` and `PatinaQuality` → `r.patina.*` (the comments already cite the
  matching Unreal names, `gi.TraceDistanceScale` etc.: they stay in the
  description).
- Facet budgets and streaming → `r.facet.*`.
- `PATINA_MESHES` → `r.patina.debug_meshes` (`DEV` flag).
- `OXIDE_AUDIO` → `audio.backend` (`RESTART` flag).
- Internal resolution of `view_resolution` → `r.screen_percentage`.
- Environment variables are still read for a while as a "command
  line" source, with a warning in the log.

## Phases

Each phase ends with a green build and tests; new Bevy systems have their
`initialize` test.

1. **Core** (`oxide_cvar`): registry, `register_cvars`, attributes,
   value conversion, sources and priorities. Unit tests on names,
   conversions, clamp, priorities, reset.
2. **Interfaces**: BRP methods, control API methods, `--set` in
   `LaunchArgs`, `[cvars]` in the project file, `Saved/cvars.toml`. Live test
   with the CLI on an editor with its own port.
3. **Migration**: Patina, Facet, audio, internal resolution, environment
   variables. Documentation in `docs/console-variables.md` with the list
   generated by `cvar.list`.
4. **Console in the editor**: line in the Output Log and Console Variables panel.
   Test with splash and Project Browser.
5. **Scalability**: groups `sg.shadows`, `sg.effects`, `sg.volumetrics`,
   `sg.gi` and `sg.overall` with Low/Medium/High/Ultra levels that set the
   `r.*` with "scalability" priority; High is the defaults (Ultra until 2026-12-24). Outside `sg.gi`:
   `r.patina.radiance_cache`, `lighting_data_format`,
   `cached_lighting_pre_exposure_ev`, `hardware_ray_tracing` (they are not quality
   levels). In the panel, Scalability group at the top.
6. **Commands**: separate registry in `oxide_cvar` (`add_console_command`,
   `register_command`, `run_console_line`), same console line with
   mixed completion and `help`; in the game `stat fps|unit|gpu|none`,
   `screenshot`, `cvars`, `quit`; BRP `oxide.command.run`/`list`, control API
   `console.run`. `recompile_shaders` is still to be done when it is needed.

## Names

Unreal-style prefixes, all lowercase with dots and fields in snake_case:
`r.` rendering, `p.` physics, `a.` audio, `ui.` interface, `tarsia.`
language, `sg.` quality groups.

## Tarsia

- Tarsia `system`s (World Settings) are scene content, like
  `RenderSettings`: they do not become console variables.
- The registry works with `CvarAccess` (read/write by name from text), not
  only with Rust reflection: the `TarsiaRegistry`, whose types have no
  `TypeId`, will be able to provide its own implementation (for example with
  `@cvar("game.waves.rest_time")` in `.ox` files).
- Variables that touch gameplay have `GAMEPLAY`: they apply from the start
  of the next fixed tick and must be recorded in the Time-Travel ring buffer.
- Capability: scripts of the base game read console variables with a
  `#[tarsia_fn]`; mods get at most an allowed list (`sg.*`). `DEV` variables
  stay excluded from scripts.
- Candidates: `tarsia.instruction_budget`, `tarsia.time_travel`,
  `tarsia.time_travel_ticks`. Whoever develops Tarsia decides.

## Before the real `r.*`

It must be decided with the session that coordinates rendering whether the `RenderSettings`
(per-scene or per-camera component) become console variables or stay
components with console variables as a global override. Proposal: console
variables for quality and scalability (steps, resolutions, debug), `RenderSettings`
for the look of the scene.

## Decisions (formerly open questions)

- **`DEV` variables in the packaged game**: rejected in Shipping
  builds, allowed in Development. No startup option.
- **Commands** (`stat fps`, `recompile_shaders`, `screenshot`): same console,
  separate registry; done in phase 6.
