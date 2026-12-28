# Portability

The runtime of a game runs on Windows and compiles for Linux. It compiles for a browser too
(`wasm32-unknown-unknown`, WebGPU only) without `net` and `live`: nobody has played there yet, and what is
missing is below. The editor is on Windows only. What is decided and what
is still to do is in the issues #10 (Linux), #64 (browser) and #49 (Materia Editor).

## `oxide_platform`

What changes from a system to another is in this crate, without Bevy and without GPUI. The crates of the
runtime ask it, never the standard library, for:

| | Desktop | Browser |
|---|---|---|
| `time::{Instant, SystemTime}` | the standard ones, the same types | `performance.now()`, `Date.now()`; the standard ones panic |
| `time::LocalTime` | the clock on the wall | the one of Greenwich |
| `background::Workers` | some threads that read a queue of jobs | the jobs between a frame and the next, 4 ms at a time |
| `background::Pool` | a pool of rayon of its own | the same; `par_iter` runs on the only thread there is |
| `background::spawn` | a thread | the same |
| `folders::local_data` | `%LOCALAPPDATA%`; on Linux `$XDG_DATA_HOME` or `~/.local/share` | none |
| `process_id` | the one of the process | 0; the standard one panics |

Tasks of Bevy (`AsyncComputeTaskPool`) work everywhere: in a browser each one goes on until it waits for
something, on the thread that draws.

## In a browser

- **Nobody waits.** One thread cannot wait for another: no `recv()`, `join()`, `Mutex` that somebody else
  must let go, `block_on` of something that is not ready. Look every frame whether it is done
  (`Pending::poll`, `Workers::done`, `poll_once`). `Pending::wait` does the work itself.
- **Long work stops the page.** Give it in small jobs, or let the page have its turns in the middle with
  `background::breathe().await`, as the noise of the clouds does.
- **A shader takes seconds.** A PBR one is a second or more, and made in the usual way it stops every page of the
  browser. Our copy of `bevy_render` asks for it with `createRenderPipelineAsync` (`pipeline_web.rs`): until it is
  ready the mesh is not drawn. So the first image is as late as the shaders it needs: the studio of the Materia
  Editor (`MaterialStudioPlugin`) keeps them few.
- **No files**: `std::fs` answers with an error. Whoever reads has to do without, or to be given the bytes.
- **No libraries in C or C++.** Zstandard is `zstd` on the desktop and `ruzstd` in a browser
  (`oxide_platform::zstandard`); the builder of Facet's DAG needs meshoptimizer, so `dag::build` is not
  there. A file made elsewhere can still be read.
- **rayon's global pool**: never `build_global()`. It fails, and after that every `par_iter` panics.

What is different there: Facet asks for features that WebGPU does not have and turns itself off, as on an
old graphics card; long clips are decoded whole when they are loaded, because nobody decodes them while they
play; the editor has nobody to talk to (`oxide_remote` does not listen).

### What a game still misses in a browser

It compiles, and that is all that was tried.

- **Files that arrive in a while.** The pages of Facet and of the virtual textures, the package of a game
  (`oxide_project::pack`), levels and terrains are read on the spot from the disk. From the network they have
  to be waited for without stopping.
- **A place for saves, settings and caches**: `folders::local_data` is `None`.
- **`net`**: renet2 is there over UDP, and `oxide_net/src/online/browse.rs` has a thread. A browser needs
  WebTransport or WebSocket, and a server that speaks it.
- **`live`**: MIDI, OSC, Art-Net and windows on other screens. It is not meant for a browser.
- **Threads that do not start there**: the line-in (it says so in the log) and the writing of the thumbnails
  (only the editor asks for them).
- **Textures `r16float` that a shader writes** (`global_sdf_compose.wesl`, `flow.wesl`): WebGPU has them only
  with an optional feature.

## Checks

```powershell
# The runtime and the games, for Linux, from Windows: zig compiles what is in C, and the libraries
# for sound cards and gamepads are not looked for.
cargo-zigbuild check --target x86_64-unknown-linux-gnu.2.28 `
  --config "target.x86_64-unknown-linux-gnu.alsa.rustc-link-lib=['asound']" `
  --config "target.x86_64-unknown-linux-gnu.libudev.rustc-link-lib=['udev']" `
  -p oxide_runtime --features oxide_runtime/live `
  -p sandbox -p facet_test -p gameplay_demo -p live_demo -p patina_test -p sponza -p terrain_demo
# The renderer, for a browser.
cargo check -p oxide_render --features bevy --target wasm32-unknown-unknown
# The runtime, for a browser: everything but `net` and `live`.
cargo check -p oxide_runtime --no-default-features `
  --features physics,gameplay,render,audio,ui,animation,tarsia,terrain,water --target wasm32-unknown-unknown
# What the browser does with the work in the background, run by node.
$env:CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER = 'wasm-bindgen-test-runner'
cargo test -p oxide_platform --target wasm32-unknown-unknown
```

The job `portability` of `.gitlab-ci.yml` makes the first three, in the image of Rust, when something changes
in the code: on Linux it needs `libasound2-dev`, `libudev-dev` and `pkg-config`.

`zig` and `cargo-zigbuild` are the ones of the dedicated server (docs/multiplayer.md).
`wasm-bindgen-test-runner` comes with `cargo install wasm-bindgen-cli`, at the version of `wasm-bindgen` in
`Cargo.lock`.
