# Profiler

Oxide measures the game at three levels:

1. the editor's **Profiler panel**, always on while the game runs in the
   editor;
2. the **statistics overlay** in the viewport (like the usual `stat unit`, `stat unitgraph` and
   `stat gpu`);
3. **Tracy**, to see every system and every frame phase on a timeline.

The first two ask nothing of the game: they are provided by
`oxide_runtime::profiler` (CPU, history, capture, overlay) and
`oxide_render::profiler` (GPU, render phases, VRAM). Tracy requires
recompiling the game.

## Profiler panel

Open it from the Window menu, from the *Open Profiler* entry of the **Stats**
menu in the viewport toolbar, or with `oxide editor panel.show panel=profiler`.
In the default layout it is a tab next to the Content Browser.

The panel reads the game four times a second, and only while it is visible.

- **FPS and frame**: average over the last half second (30 frames). The graph
  shows the last frames:
  - one bar per frame, green up to 16.7 ms, yellow up to 33.3, red beyond;
  - light blue mark: game CPU;
  - orange mark: GPU.
- **CPU · game thread**: the time of each schedule of the main world
  (`First`, `PreUpdate`, `StateTransition`, `RunFixedMainLoop`, `Update`,
  `SpawnScene`, `PostUpdate`, `Last`), with average and maximum. The frame
  minus the sum of the schedules is the wait (vsync, presentation, render
  extract).
- **CPU · render world**: the phases of the render world, which runs in
  parallel with the game on another thread:
  - extract commands and views;
  - queue;
  - prepare;
  - render graph (recording and submitting commands);
  - cleanup.
- **GPU · passes**: each pass with its time on the GPU (timestamp query)
  and the time to record it on the CPU, most expensive first.
  - Bevy's passes (shadows, opaque, deferred, transparent,
    post-processing) are already measured.
  - Facet adds `facet` (culling, raster, resolve, HZB) and `facet_shadows`.
  - Patina adds `patina_radiance_cache`, `patina_final_gather`,
    `patina_reflections` and `patina_translucency_volume`.
  - VFX adds `vfx_simulate`, `vfx_sort` (Alpha emitters only) and `vfx_draw`.
  - Without timestamp queries on the GPU, only the CPU time remains.
  - The GPU time of the frame is measured from its first command to its last, not
    summed from the passes: the difference is work that no pass declares, and the
    waits between them.
- **Memory**:
  - process RAM (working set and private);
  - VRAM allocated and reserved according to the wgpu allocator, split by group
    based on the allocation label (Facet, Patina, VFX, meshes, shadows,
    textures and targets, buffers);
  - loaded textures and their size estimate in bytes.

  If the backend does not report allocations, VRAM is "not available".
- **Virtual Textures**: for each atlas (the ground, the textures, the normal maps) its memory,
  the pages in use, wanted and missing, the ones that arrived in the last frame, and how much
  coarser the picture is because the memory is not enough ([virtual-textures.md](virtual-textures.md)).
- **Counts**:
  - entities;
  - meshes;
  - Facet meshes and clusters drawn by Facet in the last frame read;
  - lights (and how many with shadows);
  - particle effects;
  - game cameras;
  - views drawn (the camera, and the ones Patina photographs the objects with) and
    command buffers handed to the GPU: each costs the CPU, whatever is in it.

Commands at the top:

- **Pause / Resume** stops the updates: graph and tables stay still so you can
  read them at leisure.
- **Capture N frames** (120, 300 or 1000) records the next N frames, each with
  all the times per schedule, phase and pass. At the end the panel writes the
  average and the worst frame.
- **Export CSV** writes the capture to `Saved/Profiling/capture-<date>.csv` of
  the project: one row per frame, one column per time in milliseconds
  (`frame_ms`, `game_cpu_ms`, `render_cpu_ms`, `gpu_ms`), `views` and `command_buffers`, then `cpu:<schedule>` and
  `gpu:<pass>`. The path ends up in the Output Log.
- **Viewport stats Off / Unit / GPU**: the overlay in the viewport.

If the game is slow to respond, the panel keeps the last state and shows
"Waiting for the game…". A game compiled before the profiler says so: just
recompile it (Restart).

## Overlay in the viewport

The **Stats** menu in the viewport toolbar, the panel buttons, or
`oxide editor profiler.overlay mode=unit|unitgraph|gpu|off`.

- **Unit**: frame (with FPS), game CPU, render CPU, GPU; each name in the colour of its line in the graph, each number green under the 60 FPS budget, yellow over it and red over 30 FPS's.
- **Unit Graph**: the same four times, each in its colour, with a graph of the last 300 frames that scrolls in real time (newest on the right) and dashed lines at the 60 and 30 FPS budgets; the scale grows when a frame does not fit. A number turns yellow over the 60 FPS budget and red over 30. Like the usual `stat unitgraph` (`crates/oxide_runtime/src/unit_graph.rs`: an image drawn on the CPU every frame).
- **GPU**: the 14 most expensive passes.

The overlay is a `bevy_ui` node in a corner (top right by default), updated four times a
second (the graph every frame). It keeps its size whatever `UiScale` the game sets for its own interface. Its corner is the preference `viewport.stats_position`, the graph's `viewport.stats_graph_position` (`with_values` or a corner; a corner of its own gives the graph its own box), also as `corner` and `graph_corner` of `profiler.overlay`. It does not enter the saved scene and does not appear in the Outliner.

Outside the editor: `--oxide-stat unit` (or `unitgraph`, `gpu`) when starting the game.

## Outside the editor

The profiler turns itself on when the game runs in the editor. A game
launched on its own turns it on with:

- `--oxide-profiler`: times, history and capture via BRP, without the overlay. The game also runs at full speed when another window has the focus (otherwise Bevy holds it at 60 frames a second);
- `--oxide-stat unit|unitgraph|gpu`: also the overlay;
- `--oxide-timing`: also the diagnostics in the log, once a second (it was
  Patina's option, now it applies to all passes).

## Control API

| Method | Parameters | What it does |
|---|---|---|
| `profiler.snapshot` | | Times, memory and counts (`ProfilerSnapshot`) |
| `profiler.history` | `since`? | The frames after `since` (up to 1200) |
| `profiler.capture` | `frames`, `path`? | Captures N frames, waits, writes the CSV (without `path`, in `Saved/Profiling`) and replies with averages and columns |
| `profiler.overlay` | `mode` | `off`, `unit`, `gpu` |
| `game.tracy` | `enabled`? | Tracy on or off (rebuilds and restarts the game) |

```powershell
oxide editor profiler.capture frames=300 --port 17801
```

On the game side the same data goes through BRP (`oxide.profiler.snapshot`,
`.history`, `.capture`, `.capture_result`, `.overlay`): the types live in
`oxide_protocol::profiler`.

## Tracy

[Tracy](https://github.com/wolfpld/tracy) shows every Bevy system, every
render phase and the frame times on a timeline, with per-zone
statistics.

1. Turn it on:
   - in **Editor Preferences › Game › Enable Tracy**;
   - or with `oxide editor game.tracy enabled=true`.

   The editor rebuilds the game with the `oxide_runtime/tracy` feature (that is,
   `bevy/trace_tracy`) and restarts it; the Output Log says when Tracy is active. The first time it recompiles all of Bevy with
   tracing, like a new configuration: about 10 minutes and 25 GB in the
   build dir.
2. Open the **Tracy profiler**. The setup installs it (the task *Install Oxide Profiler
   (Tracy)*): type "oxide" in the Start menu and choose **Oxide Profiler (Tracy)**, or start
   `Tracy\tracy-profiler.exe` in the folder of the engine. Who works from the repository gets
   the same programs with

   ```powershell
   pwsh tools/tracy/tracy.ps1 -Out <folder>
   ```

3. Press **Connect** on `127.0.0.1`. The game streams from startup: the first client that
   connects also receives the data of the previous seconds.

**The version** must be the one of the client that games link: the protocol changes between minor
versions, and Tracy refuses a game with another one. The engine pins the client (`tracy-client` and
`tracy-client-sys` in the root `Cargo.toml`), so every project has the same. `tools/tracy/tracy.json` says which
program goes with which client. When Bevy brings another client a test of `oxide_devloop` fails, and
the top of `tools/tracy/tracy.ps1` says how to bring the file up to date.

A game outside the editor is built with Tracy like this:

```powershell
cargo run -p gameplay_demo --profile development --features oxide_runtime/tracy
```

**From the command line**, without the window: `tracy-capture` records and `tracy-csvexport` turns a recording into a
table (both are next to `tracy-profiler`). Start the game, bring it where it is slow (`oxide game run`,
`oxide.camera_rail.control`…), then

```powershell
tracy-capture.exe -f -o flight.tracy -a 127.0.0.1 -s 5
```

```powershell
tracy-csvexport.exe -u -f finish_command_buffer flight.tracy
```

- `-s` is in seconds from when it connects; the recording also holds everything since the game started, so look at the
  last seconds only. Without `-u` the table has one line per zone (total, mean, longest; `-e` for the time of the zone
  alone), with `-u` one per event, with its start and its thread.
- What wgpu costs the CPU is in `finish_command_buffer{system=…}`, one per command buffer with the system that recorded
  it (they run on several threads at once), and in `queue_submit`. `camera_schedule{camera=…}` is what each view costs the
  render thread: a view that nobody looks at costs as much as the one on the screen.

Notes:

- Tracy adds a zone for every system: the frame costs a little more.
  For absolute measurements use the panel without Tracy.
- With Tracy the client keeps the data in memory until someone connects.
- `trace_tracy_memory` (allocations) is not enabled: it slows things down a lot.
