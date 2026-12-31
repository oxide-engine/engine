# Renderer strategy: Bevy and wgpu, forks, or a renderer of our own

Analysis for [issue #59](https://gitlab.altercode.dev/altercode/oxideengine/-/issues/59), 2026-12-23, on `dev` at
`4853555`. Status: **decided on 2026-12-23**. The line below holds until 1.0, or until one of the conditions at the end
is met.

Each statement about cost says where it comes from: **measured** (run or counted for this page), **reported** (written in
a document, a commit or by another session, not repeated here) or **estimate**.

## Decision

**Bevy and wgpu are the base. Where they are not enough we put a pass of our own in the place of one of Bevy's. Under wgpu
we go straight to Vulkan, only for extras. No renderer from zero, and no second graphics API.**

### The four levels

Always the first one that is enough:

| | What | When | Example |
|---|---|---|---|
| 1 | Bevy's pass as it is | It does what we need | Bloom, tone mapping |
| 2 | **A pass of ours in the place of Bevy's**, on wgpu | The normal way to have something different. It stays portable | `temporal_upscale` instead of `taa`; perhaps the lighting (#66) |
| 3 | Vulkan under wgpu (`wgpu_hal`, `ash`), on the device that wgpu opened | wgpu does not offer it | A second queue (#62), the upscalers of the makers (#39), acceleration structures of clusters |
| 4 | A small fork | Only to correct a defect that cannot be avoided from outside | `third_party/wgpu-hal`, `third_party/bevy_render`, `third_party/bevy_pbr` (one constant: the cascades of a sun), `third_party/bevy_rapier3d` (physics) |

Rules for level 3:

- the gain is measured before it stays, and a console variable turns it off;
- it is off where it is not supported, and the picture is right without it;
- it lives in a module of its own, with shaders in WGSL like all the others;
- it goes away when wgpu offers the same thing.

A fork (level 4) has a written condition for its end, and holds no features.

**Why Vulkan and not DX12 too.** The game runs on one API at a time, and on Windows it is Vulkan. Everything at level 3
would have to be written and tried twice. Vulkan is also what Linux uses. On DX12 we would lose the ray tracing pipelines
(not there in wgpu 31) and Bevy's DLSS, which asks for Vulkan. We think about it again for something important that exists
only there, such as acceleration structures of clusters for every vendor, now in preview.

### Why

1. **What hurts today is in `bevy_pbr`, not in wgpu.** Six of the eleven limits below are in Bevy's lighting, sky and
   shadow code. A new graphics API would fix none of them. A pass of our own fixes them without a fork, and we have
   already done it: `temporal_upscale` takes the place of Bevy's `taa` (`a6403f3`).
2. **The strongest reasons of the issue for leaving wgpu are going away.** wgpu 31.0.0 came out on 2026-12-04 with ray
   tracing pipelines in its public API, and with the handle that lets our own code record NVIDIA's cluster commands.
   Bevy's main branch already uses wgpu 31, so both arrive with the next Bevy.
3. **The most expensive work of a frame is our own.** The shadows and the trees of the Landscape template are Facet's
   compute and raster, in our WGSL. They cost the same on any API that runs the same shaders.
4. **Linux, macOS and the web may be needed in a while.** wgpu is the only one of the choices below that covers all three
   together with Windows, with one set of shaders.

What would change this answer is in [Conditions](#conditions-that-would-change-the-answer).

## What the code says today

Counted for this page on `4853555` (**measured**). The issue has the numbers of 21 December.

| | Issue #59 | Now |
|---|---|---|
| Rust in `oxide_render` | 114 files, 48,300 lines | 125 files, 54,803 lines |
| Shaders in `oxide_render` | 53 files, 10,200 lines | 54 files, 11,349 lines |
| `core/` modules without Bevy | 32 files, 12,900 lines (27%) | 31 files, 12,948 lines (24%) |
| Shaders that import Bevy | 35 of 53 | 35 of 54, and 3 more in `oxide_terrain` and `oxide_live` |
| Rust files that name Bevy's renderer or wgpu | – | 70 in `oxide_render` (33,158 lines), 22 in six other crates |

The part without Bevy has stood still while the rest grew by 6,500 lines: the rule "algorithms in `core`" is not being
followed by itself.

For comparison, the crates of Bevy that a renderer of our own would replace or keep (`bevy_render`, `bevy_pbr`,
`bevy_core_pipeline`, `bevy_light`, `bevy_post_process`, `bevy_anti_alias`, `bevy_solari`) are 101,804 lines of Rust and
about 23,900 of shaders. The game UI (`oxide_ui`, on `bevy_ui`) and the gizmos are drawn through them too.

### Corrections to the issue

- **"No ray generation pipeline in wgpu"** is true only of the version we use. In wgpu 30.0.2 the compiler and the Vulkan
  layer have it but the public API does not; in 31.0.0 it is public (`Device::create_ray_tracing_pipeline`,
  `trace_rays`, `trace_rays_indirect`, shader reordering). It is experimental and only on Vulkan: on DX12 31.0.1 still
  says "not yet implemented".
- **FSR and XeSS do not need another API.** AMD's FSR SDK 2.4.0 (2026-10-28) supports Vulkan, Ray Regeneration excluded;
  XeSS has Vulkan since version 2 (press reports, not checked in the SDK). Like DLSS, they can be called on wgpu's Vulkan
  device through `as_hal`. AMD's license allows most of its SDK
  to be passed on only as binaries: those files must stay out of this repository.
- **Leaving wgpu does not mean leaving WGSL.** naga is a separate library and writes SPIR-V, HLSL and MSL. Slang or HLSL
  would be needed only for functions naga does not have.
- **Hardware ray queries are not Vulkan only**, as #10 says: `wgpu-hal` 30.0.2 offers them on DX12 and Metal too. Whether
  `bevy_solari` and Patina run there has not been tried.

## Where the stack really limits us

| # | Limit | Evidence | Layer | Way out |
|---|---|---|---|---|
| 1 | Solved without a lighting pass of ours: on a view with Patina Bevy's deferred lighting runs without its environment map, and Patina's rays bring the sky back where nothing hides it. Left: translucent materials, lit by the whole map | `docs/patina.md` (the light of the sky), `patina/gather.rs` (`light_without_environment`) | Bevy | Limit 3 |
| 2 | A setting that needs another variant of the lighting takes 1–2 s to compile, over 7 for the worst, with no light meanwhile (reported) | `docs/patina.md`, `patina/gather.rs:147`, `36b9737` | Bevy | Our lighting pass, or variants compiled ahead |
| 3 | Transparent materials do not receive Patina's light | `docs/patina.md`, "What is missing" | Bevy | Our include in their shader, or a small fork |
| 4 | The pass of the sky is private: we find it by its place in the graph | `clouds.rs:119`; same on Bevy main | Bevy | One word upstream (`pub`) |
| 5 | Switching the shadows of the sun on closed the game | `sun_shadows.rs`, `a2815f3`; the `unwrap` is still on Bevy main (`light.rs:1927`) | Bevy | Fix upstream; ours stays until then |
| 6 | Z up and the mirrored view: 22 text corrections in 11 shader files, and the culling of the prepass | `axes.rs`, `PATCHES`, `invert_prepass_culling` | Bevy | Keep; it costs little, see below |
| 7 | Vulkan command buffers are never freed: gigabytes in a game | `third_party/wgpu-hal`, `8c6a172` | wgpu | Our copy, then the fix upstream |
| 8 | No lighting at the hit point of a ray | `patina/hardware_rt.rs:20` | wgpu 30 | wgpu 31, with the next Bevy |
| 9 | No cluster or partitioned acceleration structures | `docs/mega-geometry.md` | Drivers and APIs | See [Ray tracing of clusters](#ray-tracing-of-clusters) |
| 10 | One queue: no asynchronous compute | `docs/patina-plan.md:67` | wgpu | Being designed (wgpu #8844), no date |
| 11 | Mesh shaders are experimental, and Bevy's pipelines have no stage for them | `docs/material-graph.md` | Both | Not needed: Facet rasters in compute and vertex shaders |

### Where it does not limit us

- **Facet's visibility buffer.** The 64-bit atomics on textures it needs exist in wgpu on Vulkan, DX12 and Metal.
- **The heavy parts of the forest.** The other session reports about 3 ms for the shadows of the sun and 4.5 ms for the
  trees on foot (RTX 4080). I could not confirm those two numbers: the captures I found are from before the last
  optimizations (in flight, means of 2.6 ms for `facet_shadows` and 1.4 for `facet`). In both cases it is Facet's work,
  and the last big gains there came from the algorithm: one dispatch instead of one per cell took a meadow from 18.1 to
  10.8 ms (`10961e7`).
- **Upscaling.** Ours works on every GPU (`a6403f3`: 20.5 to 14.0 ms on foot at 67%), and Bevy has DLSS behind a feature.

### The open question: the CPU in flight

In the captures of 22 December (17:04, in the editor) the flight took 24.2 ms a frame with the GPU at 8.2: 13.5 ms were
Bevy's render graph and 7.2 the preparation of the frame. That evening `fdfb6c8` brought the views from 16 to 5 and the
command buffers from 260 to 96 (reported). After that:

- on foot the GPU decides: 12.2 of 14.0 ms (reported);
- in flight it was **not proven**: 12.9 ms a frame (`third_party/wgpu-hal/OXIDE.md`) and 9.0 of GPU in the packaged game,
  from different runs.

This matters because the CPU cost of recording is the one thing a graphics API of our own could really lower. So it was
measured.

**Measured on 24 December 2026** (`5180b86`, flyover of the Landscape template, development build, 2560×1440 with the
picture drawn at 67%, RTX 4080, Ryzen 9 5950X): **the GPU decides in flight too, and wgpu does not reach the threshold.**

| | Mean | p99 | GPU |
|---|---|---|---|
| Standing | 14.0 ms | 16.8 ms | 13.3 ms |
| In flight, over the lake | 12.8 ms | 16.7 ms | 12.2 ms |
| In flight, over the wood | 11.5 ms | 16.1 ms | 11.0 ms |
| In flight, along the cliff | 10.8 ms | 14.0 ms | 9.9 ms |
| The same three in a window of 640×360, where the GPU waits | 10.3 to 11.3 ms | 12.4 to 12.6 ms | 4.9 to 6.5 ms |

About 40 command buffers a frame. Who spends the processor (173 samples of the stacks of all the threads over the wood,
so about ±10% on the larger figures), in milliseconds per frame:

| | Bevy | Engine | wgpu | Driver, asked by us |
|---|---|---|---|---|
| Render thread | 2.1 | 0 | **0.7** | 1.0 |
| Main thread | 2.9 | 0.3 | 0 | 0.1 |
| All the threads together (24 and more) | 19.2 | 4.3 | **6.1** | 4.1 |

The driver has threads of its own for another 2.2 ms. The buffers are closed by all the threads at once: the render thread
waits about 1.7 ms for them (Tracy), of which wgpu is about two thirds. So on the way that can hold a frame back wgpu is
about **1.9 ms** (an estimate from the two measures together), under the 3 ms of the condition; summed over all the threads
it is 6.1, which would matter on a processor with few cores.

What it says about the next steps: processor and GPU are almost even (10.3 to 11.3 against 10 to 13 ms), so a faster GPU
alone would not go much beyond 95 frames a second in this scene. The largest part to lower is Bevy's, not wgpu's.
The long frames of the flight were none of this: two faults of the engine, found with Tracy and corrected (`5180b86`).

## The copy of wgpu-hal

**What it corrects** (read in the source, **measured** as a diff): a Vulkan command encoder puts its command buffers back
in a list and never frees them. The change is about fifty lines in three files: every 32 resets the encoder frees them and
makes its pool anew. The same code is in wgpu 31.0.1 and in its trunk, so **the next Bevy does not solve it by itself**.

**Does it work?** I ran the small program of the other session that imitates the recordings of the game (22 seconds, one
run each, RTX 4080, driver 621.40):

| | Private memory at the end | Trend |
|---|---|---|
| wgpu-hal as published | 5.2 GB | slowing down |
| new pool, without freeing first | 4.6 GB | still growing |
| free and trim every 32 resets, like the proposals open in wgpu | 3.2 GB | flat after 15 s |
| **our change** | 2.7 GB | nearly flat |

So the saving is confirmed. "Without end" is not: in 22 seconds the published version was already slowing down. And
freeing with a trim does more here than `OXIDE.md` says. That is a synthetic test: it has to be repeated in the game.

**What it costs**

- About 0.4 ms a frame (reported, `OXIDE.md`: 12.4–12.5 to 12.9 ms).
- 2.2 MB of source to carry, and the change to redo at each version of wgpu until it is accepted. The lines around it are
  the same in 31.0.1.
- **`[patch.crates-io]` does not travel with a dependency.** It is in the workspace and in the six templates, and the
  editor adds it to a project that lacks it when it opens it. This is the real price of any fork, and one of Bevy would pay it too.

**Can it go upstream?** Yes, by joining what is there. [#10880](https://github.com/gfx-rs/wgpu/pull/10880) frees and trims
every 64 resets, with an option for the number, and one reviewer has approved it.
[#11517](https://github.com/gfx-rs/wgpu/pull/11517) was asked to compare itself with it. Useful from us:

1. a comment on #10880 with the numbers on NVIDIA (those I read there are from Intel, Adreno and Mali), and the program
   that shows them;
2. a very small proposal of its own: free the command buffers before the pool is destroyed.

If #10880 is enough in the game, our copy can go away with it.

**"A fork of Bevy was not needed."** Right for the memory: the cause is in `wgpu-hal`. For the time of a frame it holds on
foot; in flight it depends on the measurement above.

## The options

| | A. Bevy and wgpu, as now | B. Small forks | C. Bevy's ECS, our renderer on wgpu | D. Another graphics API |
|---|---|---|---|---|
| **Unlocks** | Limits 8 and part of 9 with the next Bevy; 1 and 2 by replacing the pass | 3, 4, 5, 6 cleanly; 7 | 1 to 6 all together; nothing in wgpu | 7 to 11 on our own schedule |
| **Does not unlock** | 10 | 8 to 11 | 7 to 11 | 1 to 6, unless the renderer is rewritten too |
| **Initial cost** | None | Small: tens to hundreds of lines | Very large: the part we use of 125,700 lines of Bevy, and our 33,158 lines that talk to it | All of C, and the memory, barriers, swapchain and drivers that wgpu handles |
| **At each Bevy release** | See below: small in the shaders, unknown in the Rust | The same, and the fork to realign | Only ECS and assets | As C, and the graphics API to keep up |
| **Main risk** | A change in Bevy's internals | The fork grows and stops being realigned | Months without new features to get back to where we are | The same, and bugs of each driver become ours |
| **Windows today** | No change | Patch in every project | Regressions everywhere at first | As C |
| **Linux** | Same Vulkan path (#7, #10) | Same | Same | Vulkan: same |
| **macOS** | Metal through wgpu | Same | Same | Lost with Vulkan alone |
| **Web** | WebGPU through wgpu | Same | Same | Lost: none of those below has WebGPU |
| **Consoles** (not a goal) | No public support found in Bevy or wgpu | Same | Same, but less code to adapt | Only with an API that covers them |

The issue estimates 6–12 months or more for D. I found nothing to base a number of months on, so this page gives sizes.

### A. Stay, and replace passes one at a time

The render graph of Bevy 0.20 is a schedule of systems: a pass of ours can take the place of one of Bevy's with the rest
untouched. Facet, Patina, clouds, fog, water and the temporal upscaling already live there. The natural next one is
`deferred_lighting`: it is where limits 1 and 2 meet, and Bevy has a component to leave its own out
(`SkipDeferredLighting`). Whether it pays is being discussed in #66. If this goes on, we end up near C by steps, and each step ships.

**What an update costs.** Bevy published 0.19 on 18 June and 0.20 on 8 October; at that pace 0.21 comes around the end of
January or February (**estimate**; its milestone has 31 issues open and 59 closed). I compared our shaders with Bevy's
main branch of 22 December (**measured**):

- 20 of the 22 corrections in `axes.rs` still apply; the two in Bevy's `transmission.wesl` do not;
- 76 of the 77 shader symbols we import still exist (`sample_transmittance_lut` is missing). Some bindings changed number,
  which does not matter to whoever imports them by name;
- `bevy_pbr` changed by 1,847 lines added and 847 removed since 0.20.1. Between 0.19.1 and 0.20.1 they were 7,448 and
  8,049: this update looks much lighter, so far.

Not measured: how much of our Rust still compiles, and how the picture changes.

### B. Small forks

A fork of Bevy is allowed, and it is not needed today: each of limits 4, 5 and 6 has a workaround with a test. It becomes
the right choice when a workaround costs more than the patch in every project. Rules to keep it healthy:

- one change per commit, each with its proposal upstream or the reason why there is none;
- a file like `OXIDE.md` that says what changes, the numbers, and when to delete it;
- no features in the fork: they go in `oxide_render`.

### C. Bevy's ECS with a renderer of our own on wgpu

All at once, it pays the price of the rewrite and keeps the limits of wgpu. I agree with the issue: no. By steps it is
option A.

### D. Another graphics API

| | Backends | State | For us |
|---|---|---|---|
| `ash` | Vulkan | 0.38.0, April 2024, Vulkan 1.3.281 | No bindings for the cluster extensions or `VK_EXT_descriptor_heap`: ours to write |
| `blade-graphics` | Vulkan, Metal, GLES, WebGL2 | 0.9.0, September 2026 | Rust and WGSL; no DX12 |
| NVRHI | DX12, Vulkan | MIT, active | C++; several queues, ray tracing and mesh shaders; no Metal, no consoles |
| Diligent Engine | not checked again | Apache-2.0, active | C++ |
| The Forge | DX12, Vulkan, Metal, consoles | Apache-2.0, active; commercial license for consoles | C++; the only one here with consoles |

NVRHI is a separate project under MIT. The code of RTXMG, which uses it, is proprietary and must never be copied here.

**Vulkan through `ash` is the wrong move for consoles**: Xbox uses D3D12 and PlayStation has its own API (#10). It would
bring NVIDIA's extensions earlier, and lose DX12 and Metal.

### Ray tracing of clusters

The state changed since `docs/mega-geometry.md` (19 December), but its conclusion holds:

- wgpu 31 adds `AccelerationStructure::raw_handle`, made for recording commands such as those of
  `VK_NV_cluster_acceleration_structure` ourselves, into a structure that wgpu made. That page had found no way to give
  wgpu a structure built outside it. Not tried.
- The Vulkan registry still has no version for all vendors: only the two `VK_NV_*` and a provisional one by AMD. Opacity
  micromaps, instead, are now a ratified `VK_KHR_opacity_micromap`; wgpu does not have them yet.
- On DirectX, Shader Model 6.10 left the preview on 2 December; clusters and partitioned TLAS did not.

**The forest does not use any of this.** It is drawn by Facet, whose clusters go through our own culling and raster and
need no ray tracing. No acceleration structure of clusters exists in the code. Patina lights it with distance fields, or
with ordinary ray queries where a level asks for them, and neither is tied to a vendor. It would be an improvement for
ray traced shadows and reflections of dense geometry, later.

## Linux, macOS and the web

Read in the sources, nothing built or run there. I found no measurement on AMD or Intel in our documents either, and
those cards come before any new system.

| | Windows and Linux (Vulkan) | macOS (Metal) | Web (WebGPU) |
|---|---|---|---|
| **Facet** | Yes, if the driver has 64-bit atomics on textures | Metal 3.1 and a chip with 64-bit atomics | **No, as it is**: six of its eight features are native only in wgpu 30 |
| **Patina, distance fields** | Yes | Expected | To try: it asks for no special feature, but some of the texture formats it writes may be optional in WebGPU |
| **Patina, ray queries** | Yes | wgpu offers them; `bevy_solari` not tried | No, only a proposal in WebGPU |
| **Ray tracing pipelines** (wgpu 31) | Yes | No | No |
| **DLSS, FSR 4, XeSS** | Per vendor | No | No |
| **Temporal upscaling of ours** | Yes | Expected | Expected |

**Without Facet, normal meshes** (#63; tried with `OXIDE_DISABLE_FACET_FEATURES=1`). The main world knows from the first
frame whether the card can run Facet (`FacetSupport`), and everybody who would hand something to Facet asks `FacetUse`.
Models keep their meshes and materials. Plants use the light version that every imported model has in its `.facet` file
(about 1/16 of the triangles), and all together stay under 40,000 pieces and 20 million triangles, the nearest first
(`too_many` in `oxide_terrain/src/foliage.rs`): the Landscape template runs at 146 FPS, where all its plants as whole
meshes ran at one and stopped the game after a minute. Far woods are bare: levels of detail for plants without Facet are
the next step, needed on Linux, macOS and the web more than on Windows.

**Facet on the web is not excluded for ever.** Chrome's notes of 15 December 2026 describe `atomic-vec2u-min-max`, 64-bit
minimum and maximum on storage buffers, meant for the visibility buffer of a software raster. Facet would need its
visibility buffer in a buffer instead of a texture, and masks without arrays of textures. Not checked: whether wgpu has
it, and the other browsers.

**The rest of the web is not graphics.** The renderer compiles for a browser (`docs/portability.md`), where nothing was
drawn yet. What a game needs besides it is in #64: files that arrive one at a time from the network, where today they are
read and waited for, and a place for saves and settings. Bevy itself calls its WebGPU support experimental. The part
about Linux is in #10, and so is the hard point of the editor, the viewport.

**What follows for the renderer**

- A feature that exists only on Vulkan, or only on one vendor, is an extra. The picture has to hold without it: Patina with
  distance fields is the base, ray tracing the option. This goes for hit lighting too.
- New passes ask for native-only features only when there is no other way, and say what happens without them.
- A project for the web is a separate target with its own look, not the Landscape template in a browser.

## Conditions that would change the answer

| If this happens | Then |
|---|---|
| In flight, after the fixes, wgpu itself (not Bevy's systems) takes over 3 ms of CPU a frame with about 100 command buffers | Record the worst passes through `wgpu_hal`, as `bevy_solari` does for its TLAS; if that is not enough, reopen D |
| A prototype shows that asynchronous compute would save over 2 ms, and wgpu still has one queue two Bevy releases from now | Help with wgpu #8844, or a fork of wgpu |
| The update to the next Bevy breaks more than a third of the corrections, or the same internal has to be patched for the third time | Fork `bevy_pbr` and `bevy_render` |
| Clusters come out of preview on DirectX, or Vulkan gets an extension for all vendors | Prototype through `wgpu_hal`; it is not a reason to leave wgpu |
| Consoles become a goal, with a game, an approval and a development kit | Reopen D for that console, in a private repository |
| Bevy or wgpu stop publishing for a year | Reopen C |

The thresholds are a first guess, to correct when there are numbers.

## First steps

Small, each on its own, each easy to undo.

1. (Done on 24 December 2026, see "The open question".) **Measure the CPU in flight**, with Tracy, on `dev` as it is: how much is Bevy's systems, how much wgpu, how much the
   driver. It decides the first condition. No code to keep. With the work on the forest.
2. **Rehearse the update to Bevy 0.21** (#65): a throwaway branch with Bevy's main, compile `oxide_render` alone, count the
   errors, delete the branch. It replaces the largest unknown of this page with a number.
3. **Models that stay on screen without Facet** (#63): the replacement asks the GPU first, with a switch to try it on a
   card that has the features.
4. **Keep the door open for Linux and the web** (#10, #64): `windows` only under `cfg(windows)`, and a check in CI that the
   runtime compiles for Linux, then for the web. Until it exists every new feature can close the door unseen.
5. **Analyse a lighting pass of our own** (#66), before writing any of it.
6. **Try the approach of wgpu's #10880 in the game** in place of our change, and write the result in `OXIDE.md`. At the
   latest with the update, when the change has to be made again. Nothing is published upstream for now.
7. **Guard the boundary with a test**: outside `oxide_render`, 22 files name Bevy's renderer or wgpu; the test lists them
   and fails when one is added.
8. **After the update, hit lighting** with ray tracing pipelines, on Vulkan, as an option of Patina Ultra.

To propose upstream when we decide to: the numbers for #10880, the public sky pass, the culling of the prepass and the
`unwrap` on the cascades. Each one accepted removes a workaround.

## What was decided

By the user, on 2026-12-23:

- **The four levels above, until 1.0.** Vulkan for the extras, DX12 not as a second way.
- **We update to Bevy 0.21 when it comes out** (#65).
- **Ray tracing of clusters waits for a version for every vendor.** With Linux, macOS and the web in sight, effort spent on
  one vendor would be the first to be thrown away.
- **Nothing is proposed upstream for now**, neither to wgpu nor to Bevy.
- **Consoles are not a goal.** Linux and macOS may become necessary in a while, and packages for the web too.
- **A lighting pass of our own is only under discussion** (#66).

## Sources

Read on 2026-12-23.

- wgpu: [changelog](https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md) (30.0.2, 31.0.0, 31.0.1), the sources of
  30.0.2, [ray tracing #6762](https://github.com/gfx-rs/wgpu/issues/6762),
  [several queues #8844](https://github.com/gfx-rs/wgpu/issues/8844), [#10880](https://github.com/gfx-rs/wgpu/pull/10880),
  [#11517](https://github.com/gfx-rs/wgpu/pull/11517)
- Bevy: the sources of 0.19.1, 0.20.1 and main (`640b444`), [releases](https://github.com/bevyengine/bevy/releases)
- Vulkan: the [registry](https://github.com/KhronosGroup/Vulkan-Docs)
- DirectX: [clusters and partitioned TLAS, preview](https://devblogs.microsoft.com/directx/clas-ptlas-preview/),
  [Agility SDK](https://devblogs.microsoft.com/directx/directx12agility) (through search results)
- WebGPU: [Chrome 157–160](https://developer.chrome.com/blog/new-in-webgpu-157-160), the
  [working group](https://www.w3.org/groups/wg/gpu/activity/2026/) (through search results)
- [AMD FSR SDK](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK),
  [Intel XeSS](https://github.com/intel/xess)
- [ash](https://crates.io/crates/ash), [blade](https://github.com/kvark/blade),
  [NVRHI](https://github.com/NVIDIA-RTX/NVRHI), [The Forge](https://github.com/ConfettiFX/The-Forge),
  [Diligent Engine](https://github.com/DiligentGraphics/DiligentEngine)
