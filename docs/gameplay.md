# Gameplay in Rust: project, hot-restart, hotpatching

An Oxide game is a Cargo crate with a binary that depends on `oxide_runtime`.
Whoever develops it writes Bevy components and systems in Rust; the orchestrator
(`oxide_devloop`) rebuilds it and restarts it on every save without losing the
scene state.

## Creating a game: project templates

A new project starts from a **template**: in the editor's Project Browser
(New Project: pick a card, type a name, Create Project), or from the command
line:

```powershell
oxide templates
oxide new C:\games\demo --template first_person
oxide-dev run C:\games\demo
```

| Template | What the project starts with |
|---|---|
| `blank` (default) | an empty level with a camera, a sun and the sky; `main.rs` only adds the engine |
| `first_person` | a level with blocks, steps and a ramp; WASD/Shift/Space and mouse look (`FirstPersonController`, `FirstPersonCamera`) |
| `third_person` | the animated Mannequin with the Cameraman camera rig (`ThirdPersonController`, `Cameraman`: orbit, top-down and point and click, Tab switches), material samples, a campfire, a shader cube with a spatial hum, main and pause menus |
| `landscape` | a 512 m valley with grass and pines (`oxide_terrain`), walked in first person |
| `live` | visuals that follow the music (`docs/live.md`): an EDM level whose effects follow the track's build-ups and drops, a second EDM level, a club, a virtual stage with lasers and DMX, a splat garden; a copy of `games/live_demo` |

The same choice everywhere: `oxide new --template <id>`, `oxide-dev new
--template <id>` (and `oxide-dev templates`), and the control API:
`project.templates` lists them, `project.new { "name", "template"? }` creates
one, `project.browser { "template"?, "name"?, "location"? }` fills in the
Project Browser's form. Without a template, the default one (Blank).

**Every template starts from a level** (`Content/levels/main.scn.ron`; Live
opens on `levels/night_away.scn.ron`), which
becomes `[game] start_level` in the project's `.oxideprj`: the world is data,
edited in the editor, and the Rust code only has gameplay systems. The player
controllers are components of the engine (`oxide_runtime::gameplay::character`,
in `oxide_gameplay`), so the levels set them up and no template copies their
code: First Person and Landscape share them, and so will any game.

### How templates work

A template is a folder `templates/<id>/` of the engine with a `template.toml`:

```toml
id = "first_person"          # the folder name, used by --template
name = "First Person"        # shown on the card
description = "Walk, run, jump and look around..."
order = 10                   # position in lists, lowest first
default = false              # exactly one template is the default (blank)
preview = "preview.webp"     # the card's picture (not copied)
start_level = "levels/main.scn.ron"
```

The rest of the folder (`Cargo.toml`, `src/`, `Content/`, `README.md`,
`.gitignore`, `rust-toolchain.toml`) is copied into the project. In text files
the placeholders `{{name}}` (crate name), `{{title}}` (project name),
`{{oxide_runtime_path}}` (absolute path of `crates/oxide_runtime`) and
`{{bevy_version}}` are replaced; levels use `{{name}}::` in the type paths of
the game's own components (`{{name}}::rotator::Rotator`). The engine's
`Cargo.lock` is copied too, so dependency versions match. `target/`, `Saved/`,
`.oxide/`, `Build/`, `Cargo.lock` and `.oxideprj` files in a template folder
are never copied, so a template can be tried in place.

**Adding a template is adding a folder**: nothing is compiled into the
binaries. Templates are read from disk when a project is created, from the
engine root found at run time (`oxide_devloop::template::engine_root()`):
`OXIDE_ENGINE_ROOT`, then `<exe folder>\..\Engine` (an installation), then
the repository the binaries were built from. Tests in `oxide_devloop` check
that every template of the repository has a preview, a start level and a game
that depends on the engine by path, and that exactly one is the default.

The previews are 640×360 WebP pictures of the template's level, taken in the
editor (`oxide editor editor.screenshot`) and cropped to the viewport.

The game's `Cargo.toml` has an empty `[workspace]` table: it is a project of
its own even when created inside another workspace. It also depends on `bevy`
directly, at the engine's version: the derives (`Component`, `Reflect`) look
for the `bevy` crate among the game's direct dependencies. A test of
`oxide_devloop` checks that `template::BEVY_VERSION` matches
`[workspace.dependencies]`.

### Build shared between projects

When the editor or `oxide-dev` builds a game that lives outside the engine's
workspace, they use the engine's `build-dir` (read with `cargo metadata`)
instead of the project's. The same profiles and the same `Cargo.lock` mean the
same compilation units: Bevy and the other dependencies already compiled for
the editor are reused, and the first build of a new project compiles only the game.
The executable still ends up in the project's `target/`.

- `OXIDE_GAMES_BUILD_DIR` picks another shared folder.
- If `CARGO_BUILD_BUILD_DIR` is already set, it wins.
- Games in `games/*` are in the engine's workspace and do not change.
- Two builds at the same time wait for each other (cargo lock).

## Component convention

```rust
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
pub struct Rotator {
    pub speed: f32,
}
```

- `Reflect` + `#[reflect(Component)]`: the type enters the type registry on its own
  (Bevy's `reflect_auto_register` feature, on by default), shows up in
  `registry.schema` via BRP, and so in the editor's inspector; it is read and
  modified with `world.get_components` and `world.mutate_components`.
- `#[reflect(Default)]` (optional) lets the editor add the
  component to an entity.
- A `Name` on the entity gives it a stable identity for the hot-restart.

## Hot-restart (level 1, always works)

Cycle of `oxide-dev run` (library: `oxide_devloop::DevSession::cycle`):

1. on every save in `src/`, `Cargo.toml` or `build.rs`,
   `cargo build --message-format=json` starts. **The old game stays active during
   the build**: a copy of the executable is always the one that runs
   (`target/oxide-dev/run/<name>-<ms>.exe`), because on Windows a running `.exe`
   cannot be overwritten;
2. if the build fails, the diagnostics arrive structured (see below) and the
   old game keeps running;
3. if it succeeds: `oxide.snapshot` via BRP, saved in `target/oxide-dev/snapshot.json`;
4. the old process is terminated and the new one started with
   `OXIDE_RESTORE_SNAPSHOT=<file>`;
5. the runtime reapplies the snapshot in `PostStartup`, that is after the new
   code's `Startup` systems have created the world and before the first frame:
   no visible jump;
6. the game is "active" when it answers `oxide.hello`; the orchestrator reads
   the outcome with `oxide.restore.report`.

### What is preserved

- Entities with a `Name`. The identity is (name, order among namesakes in
  creation order).
- Of those entities, the serializable reflect gameplay components: all the
  game's types (type path outside `bevy*`, `oxide_*`, `core`, `alloc`, `std`),
  plus `Transform` and `Visibility`.
- The game's serializable reflect resources.
- The criterion is changed with the `HotRestartPolicy` resource
  (`include::<T>()`, `exclude::<T>()`).

### What is not preserved

- Components and resources without `Reflect`, or with non-serializable fields (they are
  skipped with a warning).
- Assets loaded or created at runtime (meshes, materials, textures, audio): the code
  recreates them. `Handle`s are not serializable.
- The engine's internal state: window (including its position, in free
  window mode), camera, rendering, input, time.
- Entities spawned at runtime without a `Name`, and entities that the new code no longer
  creates (listed in `RestoreReport::missing_entities`).
- `Entity` references inside components: ids change between processes.
- Resources that the new code no longer initializes.

A value set by the code at spawn (for example `Rotator { speed: 1.0 }`
in `Startup`) is overwritten by the one from the snapshot: state wins over
code. To see a new initial value, change the system, exclude the
type from the policy or run `oxide-dev run --no-restore`.

## Structured diagnostics

`oxide_devloop::Diagnostic` (serializable): `level` (`error`, `warning`,
`note`, `help`, `ice`), `message`, `code` (`E0308`), `location` (absolute file,
line, column, end, label of the primary span), `children` (notes and
suggestions), `rendered` (rustc's text), `package`. The terminal prints it
as `file:line:column: error[E0308]: message`; `oxide-dev build --json`
emits one JSON object per line.

## Hotpatching (level 2)

Bevy 0.20.1 has the `hotpatching` feature (`bevy_app/hotpatching` +
`bevy_ecs/hotpatching`) that uses `subsecond`/`dioxus-devtools` 0.7: with the
feature on, `DefaultPlugins` adds `HotPatchPlugin`, every system and
observer goes through `subsecond::HotFn`, and when a patch arrives the systems'
new code runs on the next frame with no restart and without losing anything.

OxideEngine exposes it as a feature: `oxide_runtime/hotpatching`, forwarded by the
template as the game's `hotpatching` feature.

### Status on Windows (verified on 2026-12-01)

**It does not work today with our setup.** Test done with `dioxus-cli` 0.7.11
(the series compatible with the `dioxus-devtools`/`subsecond` 0.7 used by Bevy
0.20.1), Rust 1.100.1, on the template's game:

```powershell
dx serve --hot-patch --features hotpatching
```

```powershell
dx build --fat-binary --features hotpatching
```

Both fail with `ERROR Build failed: Missing rustc capture`. Cause:
dx captures the rustc arguments of the game crate by acting as
`RUSTC_WORKSPACE_WRAPPER`, and looks for them in `argv`. With Cargo 1.100 and the
per-crate layout of the build-dir, the rustc command line for a Bevy game has
about 420 `-L dependency=...\build\<crate>\<hash>\out` (60-64 kB): over the
Windows limit of 32 K characters, so cargo passes it as an `@argfile`.
dx 0.7.11's wrapper does not expand `@argfile`, does not find `--crate-name` and does not
save anything. Verified with a test wrapper: argv = `[wrapper, rustc,
@C:\...\cargo-argfile.XXXX]`. It happens both with the build-dir on another disk
and with build-dir = target-dir.

What would be needed, in order of cost:

1. **Fix dx**: make the wrapper (`rustcwrapper.rs`, `run_rustc`) expand
   the `@file` arguments before looking for `--crate-name`. It is a few lines; it
   can be proposed upstream or a build of `dioxus-cli` with the patch can be installed.
2. Then, for the editor, do not use `dx serve`: it launches the process itself and would not
   let us manage the parent HWND, the Job Object, the BRP port and the copy
   of the executable. The clean way is to drive dx from the orchestrator:
   - start: `dx build --fat-binary --json-output` (artifacts and link arguments);
   - in the runtime, behind `hotpatching`: a BRP method `oxide.hotpatch.info`
     that returns `subsecond::aslr_reference()` and the pid, and a method
     `oxide.hotpatch.apply` that receives the `JumpTable` and calls
     `subsecond::apply_patch`. Bevy's `HotPatchPlugin` already invokes the handlers
     and marks `HotPatchChanges`;
   - on every save: `dx tools hotpatch --aslr-reference <addr>` with the
     artifacts on stdin, then `oxide.hotpatch.apply`. If the change is not
     patchable (see below) or the patch fails, fall back to the hot-restart.
3. Limits of subsecond to keep in mind even when it works: only the "tip"
   crate is patched (the game, not `oxide_runtime` or other dependencies);
   layout changes of components and resources, newly registered types, `Startup` and
   the construction of the `App` still require a restart. The hot-restart remains
   the level that always works.

Today the `hotpatching` feature compiles and is forwarded to Bevy (the game with
`--features hotpatching` runs normally), but without a working dx it does not apply
patches.

## Measured times

Game from the template (`Rotator` on a cube), Ryzen 9 5950X, Windows 11,
incremental build after changing one line in `src/rotator.rs`, with other
heavy builds running on the same machine (CPU load 60-90%):

| Phase | Time |
|---|---|
| Incremental build (`cargo build`) | 21-46 s |
| Snapshot via BRP (7 entities, 1.4 kB) | 8-74 ms |
| Restart up to the first BRP response, state already restored | 2.5-5.2 s |
| **From save to the game active again** | **24-55 s** |
| First cold build (Bevy included) | 558 s |

Almost the whole cycle is compiling the game crate: monomorphization
and codegen of the Bevy generics used by the systems. Linking weighs little: with
`/DEBUG:NONE` the build drops only from ~23 to ~18 s. Possible levers, to be measured
on an idle machine: `bevy/dynamic_linking`, `rust-lld`, reduced debuginfo
for dependencies (`[profile.dev.package."*"] debug = "line-tables-only"`, today
the game's PDB weighs 1.3 GB), Cranelift backend for the game crate.

## What the editor needs

`oxide_devloop` is meant to be used by the editor as it is:

- `Project::open(dir, target_dir)` and `DevSession::new(project, options, sink)`
  with `SessionOptions { parent_hwnd: Some(hwnd), capture_output: true, .. }`:
  the game is born already attached to the viewport and its logs arrive as
  `DevEvent::GameLog`.
- `DevSession::cycle()` is blocking: it must be called from a background thread
  (like the editor's BRP client). The events (`DevEvent`) arrive from the sink,
  also from other threads: the editor forwards them to the UI.
- After every restart **the BRP port changes** (`DevEvent::GameStarted { brp_port }`,
  `DevSession::game_port()`): the editor must recreate its `BrpClient`,
  resend the viewport bounds (`oxide.viewport.set_bounds`) and reload
  the outliner. The new game window's HWND changes too.
- The clickable console uses `DevEvent::Build(BuildEvent::Diagnostic(d))`:
  `d.location` has an absolute file, line and column (1-based).
- The watcher (`watch::SourceWatcher`) is separate from the session: the editor can
  use it, or start `cycle()` from a "Recompile" command.
- The process spawn and the Job Object are duplicated with respect to
  `oxide_editor/src/game_process.rs`: at merge time the editor should use
  `oxide_devloop::process::GameProcess` (which also copies the executable, so the
  build is not blocked by the running game).
- The CLI (Phase 2's `oxide_cli`) can expose `oxide dev` by delegating to
  `DevSession`, as `oxide-dev` does (`oxide new` already uses `template::create_project`).
