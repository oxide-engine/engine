# OxideEngine

Game engine in Rust, Windows only. The runtime is built on [Bevy](https://bevy.org) 0.20 (exact pin), the editor on GPUI (`gpui-pre` 0.3.15 with `gpui-component` 0.12). The user-facing overview is [README.md](README.md); design documents live in [docs/](docs/) (roadmap in [docs/roadmap.md](docs/roadmap.md)).

## Language

- **Code is written in English**: identifiers, comments, doc comments (`//!`, `///`), log and error messages, panic messages, test names, CLI help text and output.
- **The project README (`README.md`) is in English**, and so are the README files of crates, games and templates.
- Much of the existing code and the README are still in Italian. Write every new or rewritten line in English; when you substantially edit an Italian comment or doc block, translate it while you are there. Do not mix languages inside one comment or one function. Large translation passes are separate changes, not side effects of unrelated work.
- Editor UI strings are English and always go through the i18n layer: `i18n::tr("…")` / `i18n::trf("… {name}", &[("name", &value)])` in `crates/oxide_editor/src/i18n.rs`. The English text is the key.
- The user talks to you in Italian: answer in Italian. Commit messages and the design docs in `docs/` have no fixed rule yet; follow the surrounding history unless the user says otherwise.

## Names and privacy

Everything committed to `dev` is public within minutes, old commits included. This holds for code, comments, test names, docs, READMEs, the changelog, editor text, both websites, commit messages, tags and release notes.

- **Never name another engine, editor or product we have no connection with**, nor its features, not even as a comparison ("like X", "as in X"). We have no rights to those brands. Say what our feature does instead.
- **Never name a private project**: games, clients, demos or tests that are not in this repository. Write "a shooter", "a test project".
- **No personal data**: no names of people, user folders, drives of somebody's PC, private servers, or links to private issues. In examples use neutral paths such as `C:\OxideProjects\MyGame`.
- **What may be named**: what we depend on, build for or exchange files with (Bevy, wgpu, GPUI, Rust, Windows, Linux, Blender, glTF, graphics card makers and their libraries we use), what a license asks us to credit, and the sources of third-party code in `third_party/`, which stay as their authors wrote them.
- In doubt, leave the name out and ask. If you find one that is already there, take it out when you touch that file.
- Before you commit, read your own diff and your commit message looking for names.

## Architecture

The editor and the game are **separate processes**. The editor starts the game with its own HWND and a port (`--oxide-parent-hwnd`, `--oxide-brp-port`); the game reparents its window into the editor viewport and the two talk over the Bevy Remote Protocol on `127.0.0.1`. The game lives in a Windows Job Object, so it dies with the editor. Do not propose merging them into one process.

| Crate | Role | Bevy | GPUI |
|---|---|---|---|
| `oxide_protocol` | Editor ⇄ game contract, editor control API types | no | no |
| `oxide_project` | `.oxideprj` project format, asset database (GUIDs, dependencies) | no | no |
| `oxide_import` | Asset import (KTX2 BCn textures, rewritten glTF, track analysis) | no | no |
| `oxide_axes` | Axes of the world: constants and conversions (glam only), see `docs/axes.md` | no | no |
| `oxide_beat` | Offline analysis of music tracks: tempo, beat grid, downbeats, sections (`.oxbeat`) | no | no |
| `oxide_wave` | Audio clips: edits that leave the file as it is (`.oxwave`), loudness, waveform pictures, WAV files with markers and loops | no | no |
| `oxide_build` | Windows packaging, `oxide-package` binary | no | no |
| `oxide_devloop` | Game build, structured diagnostics, hot-restart, `oxide-dev` | no | no |
| `oxide_cli` | The `oxide` command, including `oxide editor …` | no | no |
| `oxide_editor` | GPUI editor | **never** | yes |
| `oxide_runtime` | `OxidePlugins`, scenes (`.scn.ron`), assets at runtime | yes | no |
| `oxide_remote` | Bevy side of the editor link: BRP, `oxide.*` methods, in-game editor tools | yes | no |
| `oxide_render` | Renderer: Facet (virtual geometry), Patina (GI), material graph | yes | no |
| `oxide_physics`, `oxide_gameplay`, `oxide_audio`, `oxide_ui`, `oxide_animation`, `oxide_terrain`, `oxide_cvar` | Engine subsystems | yes | no |
| `oxide_tarsia`, `oxide_tarsia_macros` | Tarsia gameplay language (`.ox`): compiler, VM, `#[tarsia_fn]`, Live patches | yes | no |
| `oxide_live` | Live module (`docs/live.md`): MIDI/OSC, DMX, lasers, outputs, patch runtime; behind the `live` feature of `oxide_runtime` | yes | no |
| `sandbox`, `games/*` | Test and demo games: `live_demo`, `gameplay_demo`, `terrain_demo`, `sponza`, `facet_test`, `patina_test` | yes | no |
| `templates/<id>` | Project templates, read from disk at project creation: `blank` (default), `first_person`, `third_person`, `landscape`, `live` (a copy of `games/live_demo`). Each is a folder with `template.toml`, `preview.webp` and a start level; see `docs/gameplay.md` | | |

Dependency rules:

- Bevy is declared only in `[workspace.dependencies]` at an exact version. The editor never links Bevy, directly or transitively. Crates marked "no" above must stay free of Bevy and GPUI.
- GPUI is used only by `oxide_editor`, at the exact version `gpui-component` requires.
- `PROTOCOL_VERSION` and `CONTROL_VERSION` are a fingerprint of `crates/oxide_protocol/src`, computed at build time: never bump them by hand.
- No backward compatibility during development: when a file format, the protocol or the control API changes, change it and update the files in the repository in the same commit. No migration code, no fields or branches kept only to read old files or talk to old builds.
- Shaders are WGSL/WESL only, never HLSL.
- The toolchain is pinned in `rust-toolchain.toml` (1.100.1, `x86_64-pc-windows-msvc`).

## Axes

**X forward, Y right, Z up, metres** (left-handed), everywhere a number is seen or written: levels, Rust and Tarsia code, Details, the control API. Read [docs/axes.md](docs/axes.md) before you touch transforms, cameras, meshes, shaders or an importer. In short:

- Never write `Vec3::Y` for up or `-Z` for forward: use `UP`, `FORWARD`, `RIGHT` and the functions of `oxide_runtime::axes` (`oxide_render::axes` inside the renderer, `oxide_axes` without Bevy). Heights are `.z`, the ground is `.xy`.
- **Bodies** (characters, props, models) have their front along local +X and their top along +Z: `axes::facing(direction)`, `axes::front(rotation)`. **Lookers** (cameras, lights, projectors, lasers) look along local -Z with +Y on top, as in Bevy: `axes::look`, `axes::look_angles`, `Transform::looking_at(target, UP)`.
- `Transform::right()` is the left of a camera's picture: use `axes::look_right(rotation)`.
- Meshes generated by Bevy are Y up: always `.z_up()` (`.from_y_up()` on a `Mesh`). Outside data (glTF, splats, vector fields) is converted once, when it is imported.
- Cameras mirror the picture: a `Material` that sets its own `cull_mode` goes through `axes::cull_mode_for`, and a shader must not assume that `clip_from_view[0][0]` is positive.

## Build and test

```powershell
cargo build --workspace
cargo test -p <crate>
.\target\debug\oxide_editor.exe
```

- Build and test the crates you touched (`-p`), not the whole workspace, unless the change crosses crates.
- Slow or stuck links: set `$env:_LINK_ = '-DEBUG:NONE'` (from Git Bash: `export _LINK_=-DEBUG:NONE`, with the dash). Linking everything with Bevy's debug info is very slow.
- `LNK1104` on proc-macro DLLs means another process holds the shared build dir: build with your own `CARGO_BUILD_BUILD_DIR` instead of killing processes.
- With several builds running at once, lower the job count (`-j5` or less). Bogus ICEs or "can't find crate" usually mean the machine ran out of memory; check the log for "memory allocation" before anything else.
- Every new Bevy system gets a test that runs `IntoSystem::into_system(system).initialize(&mut World::new())`, so access conflicts (panic B0002) show up in tests instead of at game start.
- Packaging: `cargo run -p oxide_build --bin oxide-package -- sandbox` (needs the Windows SDK for `rc.exe`).
- The editor builds the game with `cargo` (profile `development`) and passes your `CARGO_BUILD_BUILD_DIR` on: launch your test editor with your own build dir so its game builds do not wait on the user's.
- A template is just a folder: when you change `games/live_demo`, copy the change to `templates/live`. `oxide_devloop`'s tests check that every template is complete.

## Driving and testing the editor

Every editor feature must be reachable from the control API and the CLI, not only from the mouse: AI agents drive the editor through `oxide editor <method> …` (JSON output; `oxide editor help` and `oxide editor command.list` list what exists). Add the method to `oxide_protocol::editor_control` when you add a feature.

When you launch an editor to test something, the machine is shared with the user and with other agents:

- Set `OXIDE_EDITOR_CONFIG_DIR` to a folder of your own, so you never touch the user's layout, preferences and recent projects in `%APPDATA%\OxideEngine`.
- Set your own control port (`OXIDE_EDITOR_CONTROL_PORT`, or `--port` on `launch` and on every call, `editor.quit` included). Without it `oxide editor` talks to whichever editor started last.
- Never `taskkill /IM` on `oxide_editor.exe`, `sandbox.exe`, `oxide.exe` or a game: stop processes by PID or by the path of your own build.
- Start `oxide editor launch` detached with output to a file; reading it through a pipe hangs.
- After a change that rebuilds the game, run `oxide editor wait`: it returns when the game built from the current code shows the level (while compiling, the previous game stays connected). A first build of a new project takes 15 minutes or more.
- Use `oxide editor editor.screenshot` to see the UI; desktop screenshots show the GPUI window as plain gray.
- There is no way to press game keys from the CLI. During Play, drive the game through `oxide editor game.brp method=… params=…` (Bevy Remote Protocol: `world.query`, `world.get_components`, `world.mutate_components`), e.g. move an entity or write a component the controller reads.
- Create test projects under a folder of your own, outside the repository, and tell the user to delete it at the end.
- Before handing a change over, also start the editor the normal way: no `--project`, no `--nosplash`, pick the project in the Project Browser.

## Editor UX conventions

- Layout, commands and shortcuts are the ones people already know from professional 3D editors, and stay the same across all our panels.
- Each new feature gets a dedicated icon (`crates/oxide_editor/assets/icons`, registry in `src/icons.rs`, sources in `docs/brand/icons`) and a tooltip that shows its shortcut.
- Text speaks about the user's task, never about processes, ports or the protocol. With a project open the level is always there; never surface "game connected" style states.
- Anything drawn over the viewport must call `occlude()` (`workspace/overlays.rs`), so the native game window gets clipped under it.
- Every area that scrolls shows a scrollbar: `overflow_y_scrollbar()` / `overflow_x_scrollbar()` (gpui-component) or `ui::scroll_column` when you keep your own `ScrollHandle`, never GPUI's bare `overflow_*_scroll()`. The editor test `every_scroll_area_has_a_scrollbar` fails otherwise; the only exception is a line under a `// No scrollbar: <why>` comment (tab bars).

## Git and the shared folder

- Work happens on `dev`. `main` belongs to the user: never commit, merge or push to it.
- Other agents and sessions may be working in this same folder. Commit only your own files, by path; never `git add -A`, `git add crates` or `git commit -a`. No `git stash`, `reset` or `checkout` of files you did not change.
- Uncommitted changes here are compiled by everyone who builds the engine or opens a game. Do not leave the tree in a state where the editor or a game fails to build or crashes at start.
- `web-docs/` (the documentation site, oxideengine.org) and `web-site/` (the presentation site, oxideengine.com) are optional submodules; they are not needed to build the engine.
