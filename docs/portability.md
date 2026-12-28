# Portability

The runtime of a game runs on Windows, compiles for Linux, and its renderer (`oxide_render`) compiles for
a browser (`wasm32-unknown-unknown`, WebGPU only). The editor is on Windows only. What is decided and what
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
- **No files**: `std::fs` answers with an error. Whoever reads has to do without, or to be given the bytes.
- **No libraries in C or C++.** Zstandard is `zstd` on the desktop and `ruzstd` in a browser
  (`oxide_platform::zstandard`); the builder of Facet's DAG needs meshoptimizer, so `dag::build` is not
  there. A file made elsewhere can still be read.
- **rayon's global pool**: never `build_global()`. It fails, and after that every `par_iter` panics.

Facet asks for features that WebGPU does not have and turns itself off, as on an old graphics card.

## Checks

```powershell
# The renderer, for a browser.
cargo check -p oxide_render --features bevy --target wasm32-unknown-unknown
# What the browser does with the work in the background, run by node.
$env:CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER = 'wasm-bindgen-test-runner'
cargo test -p oxide_platform --target wasm32-unknown-unknown
```

`wasm-bindgen-test-runner` comes with `cargo install wasm-bindgen-cli`, at the version of `wasm-bindgen` in
`Cargo.lock`.
