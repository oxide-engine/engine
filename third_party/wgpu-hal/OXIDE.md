# wgpu-hal, with two changes

`wgpu-hal` 30.0.2 as published on crates.io (MIT OR Apache-2.0, by the
[wgpu](https://github.com/gfx-rs/wgpu) developers), without its examples and
development dependencies. The engine and the project templates put it in the place of
the published one with `[patch.crates-io]`.

## Command buffers are given back

`src/vulkan/command.rs`, `mod.rs` and `device.rs`; every place is marked `Oxide:`.

A Vulkan command encoder never frees a command buffer, and wgpu gives the encoders of the
frames before to any recording of the next one. After a while each of them has as many
command buffers as the largest recording of a frame needs: with the 96 recordings of a
frame of the Landscape template, 80 buffers each on average and up to 160, where 15 are
used. The NVIDIA driver keeps the memory of what was recorded in each.

Now every 32 resets an encoder frees its command buffers and makes its pool anew. Private
memory of the game in the flyover (RTX 4080, driver 621.40, 2560x1338, private bytes at the
start and after 35 seconds):

| | Start | After 35 s | Frame |
|---|---|---|---|
| wgpu-hal as published | 6.7 GB | 7.9 GB, still growing | 12.4-12.5 ms |
| new pool every 64 resets | 6.5 GB | 6.5-6.8 GB | 12.6-12.8 ms |
| **every 32** | 6.0 GB | 6.1 GB | 12.9 ms |
| every 16 | 5.8 GB | 5.9 GB | 12.9 ms |
| every 4 | 5.4 GB | 5.4 GB | 14.4 ms |

**The command buffers must be freed before the pool is destroyed.** The specification says
that `vkDestroyCommandPool` frees them, but this driver then never gives back their memory:
7 KB for each and what was recorded in it. Without that call the game grew by 43 MB a second,
without end. A program that only records compute passes from twelve threads shows it too.
Freeing them without a new pool, and trimming the pool, give back little.

## When the driver has a submission

`AFTER_SUBMIT` in `src/vulkan/mod.rs`: a function called at the end of every submission, on its
thread. `wgpu` says that a frame was submitted only by returning from `Queue::submit`, after the
callbacks of the buffers that were mapped. The engine submits on a thread of its own
(`third_party/bevy_render/OXIDE.md`), and who writes a buffer meanwhile must wait for the
submission but not for those callbacks: one of them may want a lock that the waiting system
keeps.

## Until when

wgpu has two open proposals for it, [#10880](https://github.com/gfx-rs/wgpu/pull/10880)
and [#11517](https://github.com/gfx-rs/wgpu/pull/11517). They free the command buffers
that are not used and trim the pool, which was not enough here. When a version of wgpu with
a fix that works on this driver comes with Bevy, delete this folder and the
`[patch.crates-io]` sections.
