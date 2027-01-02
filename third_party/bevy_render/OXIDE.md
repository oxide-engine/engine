# bevy_render, with a shorter frame and pipelines made ahead

`bevy_render` 0.20.1 as published on crates.io (MIT or Apache-2.0, by the
[Bevy](https://bevy.org) contributors), without its development dependencies. The engine and
the project templates put it in the place of the published one with `[patch.crates-io]`;
opening a project in the editor adds the line where it is missing.

Every change is marked `Oxide:`. The figures are of the courtyard of a first person game
(3 200 meshes, 2560×1440, Ryzen 9 5950X).

## One encoder for many systems

`src/renderer/render_context.rs`. Each system that draws had an encoder, and so a command
buffer, of its own: about fifty in a frame. On the CPU each of them costs some 50 µs when it is
submitted, however little there is in it, and turning them into the commands of Vulkan
(`finish`) began only at the end of the frame, when nothing else could be done meanwhile.

- `PendingCommandBuffers::set_in_order(true)` says that the systems with a `RenderContext` run
  one at a time. From there on a system goes on in the encoder of the one before, until 60 µs of
  recording are in it.
- An encoder that is closed is finished at once, by one of three threads of its own
  (`submission::encoding`), while the systems after it record. The order of the submission is
  the same.

Without `set_in_order` everything is as in Bevy. `oxide_render/src/frame_commands.rs` turns it
on, with the schedules of the render graph on one thread. From 47 command buffers to 15, and the
drawing of a frame from 5.2 ms of CPU to 3.8.

## The submission on a thread of its own

`src/renderer/submission.rs`. `PendingCommandBuffers::submit_aside` hands the frame to the thread
"Submission", with the present after it, and the render world goes on. Who needs the frame to be
with the driver waits for it:

- `RenderQueue` is ours: every use of the queue waits until the driver has the frame
  (`wait_for_the_driver`), and no longer. `that_never_waits` is for the main world.
- `BufferSlice::map_async`, a new surface and the end of a measured frame wait for all of it.

The callbacks of a submission can want a lock that somebody holds while writing with the queue.
That is why the queue does not wait for the callbacks: `wgpu-hal` says when the driver has the
frame (`AFTER_SUBMIT`). Only with Vulkan; elsewhere the frame is submitted as in Bevy.

There is also no empty submission any more: the copy for screenshots and readbacks is submitted
only when there is one to do.

## A submission and a compaction take turns

`src/renderer/turns.rs`. In wgpu-core 30.0.2 `Queue::submit` takes `Device::command_indices` and then
`Queue::pending_writes`, and `Queue::compact_blas` takes them the other way round. While a level
loads, textures are streamed from one thread and the ray tracing structures of its meshes are
compacted in another: one lock in each, and the game stops for good (#189).

- `RenderQueue` has `submit`, `present`, `on_submitted_work_done` and `compact_blas` of its own,
  which are found before those of `wgpu::Queue` also by who has a `Res<RenderQueue>` (Solari).
  `BufferSlice::map_async` and `RenderDevice::map_buffer` take a turn too. They are all the places
  that take both locks: in wgpu-core `allocate_submission` has four callers, and only the
  compaction goes the other way.
- Submissions go together, a compaction is alone. A compaction that waits does not stop the
  submissions that come after it: one in progress may be in a callback that wants a lock, and
  who keeps that lock may be about to submit.
- `RenderQueue::into_inner` and `wgpu::Queue` or `wgpu::Buffer` used directly go around it.

wgpu has corrected it in [#10118](https://github.com/gfx-rs/wgpu/pull/10118): with the version of
wgpu that has it, delete `turns.rs` and the four methods.

## Pipelines made ahead

`src/render_resource/pipeline_cache.rs`, `pipeline_record.rs`, `shader_cache.rs`; what the engine
does with them is in `docs/shader-preparation.md`.

- `RecordedPipeline` is a pipeline that can be written in a file: its shaders are by name.
  `PipelineCache::recorded` gives those that were asked for, `prepare` makes them before
  anybody asks. One that is impossible on this machine is an error, not the end of the game.
- Pipelines that are the same are made once.
- The cache of the shaders is a copy of the one of `bevy_shader` 0.20.1 that puts several of
  them together at once: Bevy's did it one at a time, under a lock. The composed text can be
  kept from a run to the next (`ComposedShaders`).
- `hurry` compiles with half the threads of the machine, for a loading screen. So do pipelines
  asked for during play when more than four are waiting: Bevy leaves them to the threads of
  the long tasks, which are two, and a level that opens came up one object at a time.

## The depth test before a shader that writes

`src/render_resource/pipeline_cache.rs`. A fragment shader that writes in a buffer runs before the
depth test, also where it is hidden, unless it says `@early_depth_test(force)`. Naga knows it and
the parser of WESL does not: a shader says `@early_depth_test()`, and the rest is added to the
composed text. The virtual textures ask for their tiles this way.

## Bindings that all the materials of a slab share

`src/material_bind_groups.rs`. The materials that Bevy draws together ("bindless") are in one bind
group, where each kind of resource is an array and each material has its places in it. A resource
that is the same for all of them, as an atlas or a buffer the shader writes in, had no way to be
there. Now a material gives it with a binding number beyond the last index of its descriptor
(`split_shared_bindings`), and the bind group has it once. Without it each material with virtual
textures was a draw of its own in every pass.

## Textures of who draws in turns

`src/texture/texture_cache.rs`. A texture that nobody asks for is let go after three frames. A view
that draws in one frame out of twenty, as the captures of the surface cache do, made its depth and
its prepass textures anew at every turn: ten milliseconds, in a frame that had the turn. A kind of
texture that is let go and asked for again within 240 frames is now kept that long, up to 128 MiB
in all: a window that is being resized asks for many sizes, and may come back to each of them.

## A graphics card that is lost

`src/error_handler.rs`. Bevy closes the game when the device is lost, without a word, from the
extraction of a frame. If a system waits for the card, or for who waits for it, that place is never
reached and the window stays there, still (#172).

`ON_DEVICE_LOST` has two functions. `tell` is called at once, on a thread of its own, as soon as
wgpu says that the device is lost; until it comes back the game does not close. `end` is called five
seconds later, if the game has not closed by itself. Nothing of it happens when the program lets go
of the device (`DeviceLostReason::Destroyed`), or when nobody filled it. `oxide_runtime` does, in
`diagnostics.rs`: a report and a message for the player. `device_was_lost` is for who would close
the program for an error that comes from the loss: it waits for the player to have read.

## An error that closes the game

An error that is not a loss (something wgpu does not accept, no memory left) closes the game too, and
all there was of it was a line in the log (#232).

- `ON_RENDER_ERROR` (`src/error_handler.rs`) has two functions. `found` is called as soon as there is
  an error, on the thread it comes from: where that is, is known only there. `closes` is called by the
  default `RenderErrorHandler`, once, before the game closes, which waits for it. `oxide_runtime`
  fills it: the same report and the same message as for a panic.
- `apply_extracted` (`src/lib.rs`). After an error nothing is drawn any more, and the extraction goes
  on. Its commands are applied by `Render`, which did not run: they piled up, and when the game closed
  there were hundreds of "CommandQueue has un-applied commands being dropped". They are now applied
  all the same, and what lives for a frame goes away.
- `WindowSurface` (`src/view/window/mod.rs`). The image of a window goes back to its surface when it
  is let go, and wgpu panics if the surface is gone. The world of the renderer is dropped in no
  order that says so: the window keeps the surface together with the image, and a surface waits for
  the frame that is being submitted aside before it goes.

## Running the tests

Those that make resources need the `noop` backend of wgpu, which the engine does not ask for. This
crate is not a member of the workspace, and its features can only be named from its own folder:

```
cd third_party/bevy_render
cp ../../Cargo.lock .
cargo --config "patch.crates-io.wgpu-hal.path='../wgpu-hal'" test --offline --lib --features wgpu/noop,multi_threaded,morph
```

`Cargo.lock` is only to have the versions of the engine: do not commit it.

## A texture that is loaded again

`src/texture/gpu_image.rs`. An image that changes and keeps its size and format is written in the
texture it has. Bevy writes the first mip alone: a texture imported again with the editor open
showed the new picture from near and the old one from far away. Now every mip and every layer is
written, in the order of the file (`texture_parts`).

## In a browser

A browser gives the program one thread, that cannot wait, and WebGPU in the place of Vulkan.

- The submission there is `src/renderer/submission_web.rs`: everything is done at once, and who
  waits finds it done. The commands are finished one after the other (`finish_sequential`, of
  Bevy), and the systems still share their encoders.
- `AFTER_SUBMIT` is named only where wgpu has Vulkan.
- The clock is the one of `bevy_platform`: the one of the standard library panics there.
- The pipelines are made aside (`src/render_resource/pipeline_web.rs`): the browser compiles them
  on threads of its own, several at once, and goes on drawing. As Bevy asks for them, each one
  stops every page for as long as it takes, two or three seconds for a PBR material that the
  browser has never seen. `block_on_render_pipeline` does not wait.

## Until when

When the engine moves to another version of Bevy, look at `RenderContext`, `PipelineCache` and
`ShaderCache` there. What is still missing goes on the new version.
