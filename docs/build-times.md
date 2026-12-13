# Build times of games

Where the time goes when the editor builds a game, measured on 2026-12-13, and what could make it shorter.
Nothing on this page has been changed in the engine yet: it is a list of proposals.

## Measurements

Machine: 32 logical cores, 64 GB of memory, NVMe disks. Build 0.1.0 (build 2026121220) unpacked from the portable zip, a
new project from the Blank template, profile `development` (the one the editor uses), the default MSVC linker. Other
builds were running on the machine at the same time, so single numbers vary by a few seconds.

| What | Time | Notes |
|---|---|---|
| Engine libraries, first time (Bevy, the engine crates) | 7 min 35 s | What "Prepare the build cache" in the setup does. The build folder ends at 7.7 GB. |
| First build of a new project, libraries ready | 28 s | Compiles the game crate and links the executable. |
| Rebuild after a one-line change in the game | 15–17 s | Almost all of it is linking: the executable is 157 MB, its PDB 735 MB. |
| The same, without debug symbols (`/DEBUG:NONE`) | 11–12 s | No PDB: no call stacks with line numbers in crash reports, no debugger. |
| The same, linked with `rust-lld` | 9–16 s | Noisy measurements; changing the linker also rebuilt `oxide_runtime` once (5 min 45 s). |
| A change in a Tarsia script | under 1 s | No compiler: the game reloads the script while it runs. |

## Where the time goes

- **The first build** of a machine compiles about 470 crates. That is the price of building games from source; the
  shared build folder (`Engine\.cargo\config.toml`, `build-dir`) means it is paid once per machine, not per project.
- **After an engine update** the engine's own crates (`oxide_runtime`, `oxide_render`, …) compile again, because their
  sources changed; Bevy and the other libraries are kept as long as `Cargo.lock` and the toolchain are the same. Count a
  few minutes.
- **Every change to the game's Rust code** compiles the game crate (a few seconds with incremental compilation) and then
  links one large executable with everything in it. Linking is the larger part, and it grows with the debug information.
- Anything that changes the compiler flags (`RUSTFLAGS`, the linker, features, the profile) makes cargo rebuild the
  libraries.

So it is not a limit of Rust as such: the first build is long because everything is compiled from source with
optimizations, and the edit-and-run loop is dominated by the linker.

## Proposals

In order of gain for the effort:

1. **Gameplay in Tarsia, not Rust, for what changes often.** Already there: saving a script applies it to the running
   game in under a second. Rust stays for systems and heavy code.
2. **Dynamic linking for the Development profile.** Build Bevy and the engine as one DLL (`bevy/dynamic_linking` and an
   engine `dylib`), so a change to the game links only the game's small DLL or executable. Bevy's own figures and
   common experience put the link at well under a second. Costs: the DLL must ship next to the game during development
   (the devloop already adds `deps` to `PATH`), a separate build of the libraries the first time, and packaging keeps
   static linking. The largest gain for Rust gameplay; worth a spike.
3. **Hot-patching** (`dx serve --hot-patch`, the `hotpatching` feature the templates already declare): changes to a
   system's body apply without restarting. Not wired into the editor yet; it needs the Dioxus CLI.
4. **Lighter debug information in Development.** `debug = "line-tables-only"` already; `split-debuginfo` or
   `/DEBUG:FASTLINK` could save a few seconds per link while keeping call stacks. Measure before choosing.
5. **`rust-lld` as linker.** Faster than `link.exe` on large binaries in general, but these measurements did not show a
   clear gain, and switching rebuilds the libraries once. Worth measuring again on a quiet machine before deciding.
6. **Prebuilt libraries in the setup.** Ship the compiled build folder for the exact toolchain, so the first build drops
   to the 28 seconds of a new project. It adds gigabytes to the download and must match the user's toolchain and paths
   exactly; probably not worth it while the warm-up exists.
7. **Nightly-only options** (the Cranelift backend, the parallel front end) are fast but need a nightly toolchain; not
   while the engine is pinned to stable.

## How to measure again

```powershell
oxide new A:\measure --template blank --name Measure
cd A:\measure
$env:CARGO_BUILD_BUILD_DIR = '<a warm build folder>'
cargo build --profile development          # first build of the project
Add-Content src\main.rs '// touch'; cargo build --profile development   # one-line change
```
