<p align="center">
  <a href="https://oxideengine.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/wordmark/oxide-horizontal-orange-light.svg">
      <img src="docs/brand/wordmark/oxide-horizontal-orange.svg" alt="OxideEngine" width="460">
    </picture>
  </a>
</p>

<p align="center">
  <b>A game engine in Rust with a full visual editor.</b><br>
  Runtime built on <a href="https://bevy.org">Bevy</a>, native editor built on GPUI. Windows only, in development.
</p>

<p align="center">
  <a href="https://oxideengine.com">Website</a> ·
  <a href="https://oxideengine.org">Documentation</a> ·
  <a href="https://oxideengine.com/#download">Download</a> ·
  <a href="https://github.com/oxide-engine/engine/issues">Issues</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-DB4316" alt="License: MIT OR Apache-2.0"></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-1A1715?logo=windows" alt="Platform: Windows 10 and 11">
  <img src="https://img.shields.io/badge/rust-1.100.1-1A1715?logo=rust" alt="Rust 1.100.1">
  <a href="https://bevy.org"><img src="https://img.shields.io/badge/bevy-0.20-1A1715" alt="Bevy 0.20"></a>
  <a href="https://github.com/oxide-engine/engine/commits/dev"><img src="https://img.shields.io/github/last-commit/oxide-engine/engine/dev?color=DB4316" alt="Last commit"></a>
  <a href="https://github.com/oxide-engine/engine/issues"><img src="https://img.shields.io/github/issues/oxide-engine/engine?color=DB4316" alt="Open issues"></a>
  <a href="https://github.com/oxide-engine/engine/stargazers"><img src="https://img.shields.io/github/stars/oxide-engine/engine?color=DB4316" alt="GitHub stars"></a>
</p>

<p align="center">
  <img src="games/live_demo/screenshot.png" alt="The OxideEngine editor playing the Live demo level: viewport, Outliner, Details and Content Browser" width="900">
</p>

OxideEngine pairs a Bevy runtime with a full visual editor: dockable panels, a level that is always there, Play-In-Editor, asset editors that open as documents. The editor and the game are separate processes, so a crash in game code never takes the editor down, and everything the editor does with the mouse can also be done from the command line.

> [!NOTE]
> OxideEngine is at version 0.1.0 and changes every day. File formats, the editor protocol and the APIs change without migration paths. It runs on Windows 10 and 11 only.

## What is in it

| Area | What you get | Read more |
|---|---|---|
| **Editor** | Viewport with gizmos and snapping, Outliner, Details generated from reflection, Content Browser, Output Log, Play-In-Editor, undo for everything, command palette, customizable shortcuts | [docs/editor.md](docs/editor.md) |
| **Facet** | Virtual geometry: meshes of any density split into clusters with automatic level of detail, at a cost that follows the pixels on screen | [docs/facet.md](docs/facet.md) |
| **Patina** | Dynamic global illumination, with a path for GPUs without ray tracing | [docs/patina.md](docs/patina.md) |
| **Rendering** | Post-processing, sky and time of day, fog, decals, probes, GPU particles, Gaussian splatting | [docs/rendering.md](docs/rendering.md), [docs/vfx.md](docs/vfx.md), [docs/splatting.md](docs/splatting.md) |
| **Material graph** | Node-based materials, reusable functions and instances, compiled to WESL and hot reloaded | [docs/material-graph.md](docs/material-graph.md) |
| **Multiplayer** | A player hosts, or a dedicated server for Windows and Linux; prediction, saved worlds, Play with several players in the editor | [docs/multiplayer.md](docs/multiplayer.md) |
| **Tarsia** | A gameplay language (`.ox`) with its own compiler and VM, next to plain Rust | [docs/tarsia.md](docs/tarsia.md) |
| **Gameplay** | Remappable input actions, game states, physics and character controller, animation with state machines and IK, game UI, audio | [docs/gameplay-framework.md](docs/gameplay-framework.md), [docs/physics.md](docs/physics.md), [docs/animation.md](docs/animation.md), [docs/ui.md](docs/ui.md), [docs/audio.md](docs/audio.md) |
| **Terrain** | Terrain and foliage | [docs/terrain.md](docs/terrain.md) |
| **Large World** | Levels of kilometres with a hundred thousand objects: what is around the player is loaded, the rest is drawn from afar; two people can work on the same place and Git merges it | [docs/large-worlds.md](docs/large-worlds.md) |
| **Procedural graphs** | Nodes that say where things go: woods, orchards, avenues along a road, over kilometres | [docs/procedural.md](docs/procedural.md) |
| **Live** | Visuals for music and stage: audio analysis and beat grids, MIDI and OSC, DMX, lasers, outputs | [docs/live.md](docs/live.md) |
| **Asset pipeline** | Asset database with GUIDs and dependencies, KTX2 textures, glTF import, hot reload, `.oxpak` archives, a Blender add-on that sends models to the open project | [docs/asset-pipeline.md](docs/asset-pipeline.md), [docs/blender.md](docs/blender.md) |
| **Editor add-ons** | Programs apart that bring panels, commands and documents into the editor, in any language, with a Rust crate and a sample to start from | [docs/addons.md](docs/addons.md) |
| **Text to Animation** | An add-on, free: write what a character does and get the clip on its own skeleton, with takes, sequences, directions and loops, all on your computer | [docs/text-to-animation.md](docs/text-to-animation.md) |
| **Motion matching** | A node of the animation graph that finds, in minutes of recorded movement, the pose that goes where the character goes: starts, stops and turns with no transitions to draw | [docs/motion-matching.md](docs/motion-matching.md) |
| **Tooling** | The `oxide` command, Windows packaging, profiler, console variables | [docs/profiler.md](docs/profiler.md), [docs/console-variables.md](docs/console-variables.md) |

<table>
  <tr>
    <td width="50%"><img src="docs/material-graph/editor-lava.png" alt="The Materia Editor with a lava material"></td>
    <td width="50%"><img src="docs/patina/sponza_lit_dopo.jpg" alt="Sponza lit by the sun and the sky with Patina"></td>
  </tr>
  <tr>
    <td align="center">The Materia Editor</td>
    <td align="center">Sponza, lit by Patina</td>
  </tr>
</table>

## Getting started

### Install a build

The installer is on [oxideengine.com](https://oxideengine.com/#download). It needs 64-bit Windows 10 or 11 and a DirectX 12 GPU. Projects are Rust crates that the editor compiles for you, so the installer also sets up Rust and the MSVC build tools.

### Build from source

You need [rustup](https://rustup.rs) and the Visual Studio Build Tools with the "Desktop development with C++" workload. The toolchain version is pinned in [`rust-toolchain.toml`](rust-toolchain.toml) and rustup installs it on the first build.

```powershell
git clone https://github.com/oxide-engine/engine.git
```

```powershell
cargo build --workspace
```

```powershell
.\target\debug\oxide_editor.exe
```

The first build compiles Bevy and takes a while. The editor opens on the **Project Browser**: recent projects, Open Project and New Project with the templates as cards. After you pick a project, a splash shows the progress (compiling the game, importing assets, starting) and then the editor opens with the level in the viewport.

Linking with Bevy's debug information is slow. If a link takes minutes, set `$env:_LINK_ = '-DEBUG:NONE'` before building.

### Create a project

From the Project Browser, or from the command line:

```powershell
cargo run --release -p oxide_cli -- new C:\OxideProjects\MyGame --template third_person
```

`oxide new` creates the game crate from a template, plus `<Name>.oxideprj` and a `Content/` folder with the template's level. The templates are `blank` (the default), `first_person`, `third_person`, `coop` (for one to eight players, with a menu to host and join), `landscape`, `large_world` (the same valley with seventeen villages, loaded around the player), `live` and `showcase` (Patina and Facet levels); `oxide templates` lists them. To open the project directly:

```powershell
.\target\debug\oxide_editor.exe --project C:\OxideProjects\MyGame
```

A game also runs on its own, in a normal window. The repository has a test game and several demos under [`games/`](games):

```powershell
cargo run -p sandbox
```

### Package a game

```powershell
cargo run -p oxide_build --bin oxide-package -- sandbox
```

This writes to `target\package\` the distribution folder (an executable without a console, `assets\`, `THIRD_PARTY_LICENSES.txt`), its zip, the `.pdb` files for crash reports and `package-report.json`. Name, version, publisher and icon come from the project file (`.oxideprj`), and are changed in **Edit › Project Settings**; a game without a project takes them from its `Cargo.toml`. Packaging needs the Windows SDK for `rc.exe`. In the editor the same thing is **File › Package Project**.

## The command line

Everything the editor does is also a command, which makes the editor scriptable and lets AI agents drive it:

```powershell
oxide editor command.list
```

`oxide editor <method> …` talks to a running editor and prints JSON: open a level, select and edit entities, press Play, take a screenshot of the UI. The same `oxide` command works on projects without the editor: `new`, `templates`, `scan`, `import`, `assets`, `deps`, `pack`, `package`, `material` and `tarsia`. See [Editor control](https://oxideengine.org/automation/editor-control) in the documentation.

## How it is built

The editor and the game are **separate processes**. The editor starts the game and hands it its window handle and a port; the game makes its window a child of the editor's viewport, and the two talk over the Bevy Remote Protocol on `127.0.0.1`. The game lives in a Windows Job Object, so it ends with the editor. When game code crashes, the game restarts on its own with the level as it was, unsaved changes, selection and undo history included. While your code compiles you keep working on the previous build.

| Crate | Role |
|---|---|
| `oxide_editor` | The editor (GPUI). Never links Bevy. |
| `oxide_runtime` | `OxidePlugins`: what a game adds to its Bevy `App`. Scenes (`.scn.ron`) and assets at runtime. |
| `oxide_remote` | The game's side of the editor link: Bevy Remote Protocol, `oxide.*` methods, editor tools inside the game world (camera, picking, gizmos). |
| `oxide_protocol` | The contract between editor and game, and the types of the editor control API. |
| `oxide_material` | The graph materials: format, nodes, WESL generation. No Bevy, runs in a browser too. |
| `oxide_materia` | The Materia Editor as a view (GPUI), for the desktop editor and for the web page. |
| `oxide_materia_web`, `oxide_materia_preview` | The two programs of <https://materia.oxideengine.com>: the editor and the live material in WebAssembly. |
| `oxide_render` | The renderer: Facet, Patina, material graph, effects, painted vertex colors (`docs/vertex-paint.md`). |
| `oxide_physics`, `oxide_gameplay`, `oxide_audio`, `oxide_ui`, `oxide_animation`, `oxide_terrain`, `oxide_cvar` | Engine subsystems, each behind a feature of `oxide_runtime`. |
| `oxide_zones`, `oxide_spline` | Zones that change values of the level by place (a sphere, a region drawn with a spline), and splines edited in the viewport. See `docs/zones.md`. |
| `oxide_mosaic` | Large worlds: a level in tiles and cells, what each contains, which are needed around who looks at them. No Bevy, no GPUI. See `docs/large-worlds.md`. |
| `oxide_procedural` | Procedural content: graphs of nodes that say where models go (woods, orchards, lamps along a road), worked out a square at a time. No Bevy, no GPUI. See `docs/procedural.md`. |
| `oxide_curve` | Easing curves with their presets, shared by the components and by the curve editor. No Bevy, no GPUI. See `docs/curves.md`. |
| `oxide_platform` | What changes from a system to another, for the crates of the runtime: the clock, work in the background, the user's folders, Zstandard. No Bevy, no GPUI. See `docs/portability.md`. |
| `oxide_water`, `oxide_water_core` | Water: oceans, lakes and rivers with FFT waves, Flow domains of real shallow water (Live, Baked, Baked + local), buoyancy, the camera under water. See `docs/water.md`. |
| `oxide_tarsia`, `oxide_tarsia_macros` | The Tarsia language: compiler, VM, `#[tarsia_fn]`. |
| `oxide_live` | The Live module, behind the `live` feature of `oxide_runtime`. |
| `oxide_project`, `oxide_import`, `oxide_beat`, `oxide_wave` | Project format and asset database, asset import, offline analysis of music tracks, edits and measures of audio clips. No Bevy. |
| `oxide_devloop`, `oxide_build`, `oxide_cli` | Game builds with structured diagnostics and hot restart, Windows packaging, the `oxide` command. No Bevy. |
| `sandbox`, `games/*` | Test and demo games: `live_demo`, `gameplay_demo`, `terrain_demo`, `sponza`, `facet_test`, `patina_test`, `large_world`. |
| `templates/<id>` | Project templates, read from disk when a project is created. Adding a template is adding a folder. |

## Documentation

The documentation site is [oxideengine.org](https://oxideengine.org). The design documents of each subsystem live in [`docs/`](docs), and what is decided but not started yet is in [docs/roadmap.md](docs/roadmap.md). Some design documents are still written in Italian and are being translated; the code, the editor and the documentation site are in English.

Logo, icons and motion assets are in [`docs/brand`](docs/brand/README.md).

## Contributing

Bug reports, ideas and questions are welcome as [issues on GitHub](https://github.com/oxide-engine/engine/issues). [CONTRIBUTING.md](CONTRIBUTING.md) explains what to put in a report, how to send a change and the few rules of the codebase.

## License

OxideEngine is licensed under either of

- the MIT license ([LICENSE-MIT](LICENSE-MIT)), or
- the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)),

at your option. Games made with OxideEngine belong to their authors: the license of the engine places no condition on them beyond keeping the notices of the engine and of its dependencies, which `oxide-package` writes to `THIRD_PARTY_LICENSES.txt`.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in OxideEngine by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
