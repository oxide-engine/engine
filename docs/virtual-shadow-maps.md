# Virtual shadow maps for the sun

Design and state of the work for [issue #195](https://gitlab.altercode.dev/altercode/oxideengine/-/issues/195).
Related: #184 (the shadows of the sun over distance), #66 (a lighting pass of our own), #173.

Status: **in progress, behind `r.shadows.virtual` (off)**. What works is in [State](#state), at the end.

## Why

The sun has cascaded shadow maps: a few maps of 2048 texels, each several times as deep as the one before. A
shadow texel is as large as a screen pixel only at one distance in each cascade; everywhere else it is too large (blots,
then nothing: #184) or too small (triangles nobody sees). More cascades help and cost: every one of them draws its whole
slice of the world, seen or not.

A virtual shadow map gives every pixel of the screen a shadow texel of about its own size, and draws only the parts of
the shadow map that the screen looks at. another engine does this for all its lights; its source was read to understand
the problem (nothing of it is copied here).

## The idea in one paragraph

Around the camera there are 16 square shadow maps of the sun (**levels**), each twice as wide as the one before and each
16,384 texels wide, cut in **pages** of 128 texels. None of them exists whole: a frame marks the pages its pixels need,
and only those get memory, from one **pool** of physical pages, and are drawn. A page that was drawn stays valid until
something that casts into it moves, so most frames draw few pages or none. The lighting finds the page of a point
through a **page table**; where a page is missing it uses the next wider level.

## Numbers

| | Value | Why |
|---|---|---|
| Page | 128 x 128 texels | As another engine. Small enough that a page is mostly needed or mostly not |
| Level | 128 x 128 pages, 16,384 texels | As another engine |
| Levels | 16, numbered 6 to 21 | Texel of level `n`: `2^(n-11)` cm. Level 6: 0.31 mm, 5.1 m wide. Level 21: 10.2 m, 168 km wide |
| Level of a pixel | `floor(log2(footprint / texel of level 6) + bias)`, by the distance from the camera | The footprint is the world size of a screen pixel at that distance. With bias 0 a texel is between half a pixel and one pixel |
| `r.shadows.virtual_resolution_bias` | 0 | +1 halves the resolution (a quarter of the pages) |
| Pool | layers of the sun's shadow map size (2048: 256 pages each); `r.shadows.virtual_pool_pages` 2048 (128 MB) | another engine: 2048 at High, 4096 at Epic |
| Pages drawn in a frame | at most 1024 (`r.shadows.virtual_pages_per_frame`) | The rest waits a frame and shows the wider level meanwhile: no frame pays for a cut alone |
| Depth | 32-bit float, 1 towards the sun; each level `2^(n+11)` cm deep each way around the camera | Fixed while the camera stays within half of it, so that kept pages stay comparable |
| Bevy's meshes | windows of the sun's shadow map size (16 x 16 pages), as many a frame as Bevy has cascades | See [Bevy's meshes and the terrain](#bevys-meshes-and-the-terrain) |

A level does not move with the camera. Pages have absolute addresses (page `(x, y)` of level `n` is always the same
square of the world, as long as the sun does not turn) and the page table of a level is addressed around
(`address mod 128`): when the camera walks, pages enter and leave the window of 128 x 128 pages around it and nothing
is drawn again.

Positions are taken from an **anchor**, a point of the world in whole metres near the camera, and not from the origin:
level 6 has texels of a third of a millimetre, less than a 32-bit float can tell apart a kilometre away.

## A frame

After the depth of the frame is there (prepasses and Facet), before the lighting:

1. **Mark** (compute, a thread per pixel): the place of the pixel, its level, its page; a bit in the requests. A few
   coarse pages around the camera are always asked for, for what has no depth (fog, glass, water).
2. **Manage** (compute): pages that left their window, or whose level changed its depth, are freed; a requested page
   without memory takes a free physical page, or the one nobody asked for the longest; a requested page that is not
   valid gets one of the places of the frame, coarse levels first.
3. **Draw** what has a place:
   - Facet, one level at a time: its culling takes the level as a light view and throws away what touches no page to
     draw; the software raster writes the depth through the page table; large clusters go to the hardware raster in
     windows of 4 x 4 pages.
   - Bevy's meshes and the terrain: see below.
4. **Resolve**: the pages drawn go from the scratch texture into the pool, and the page table into its texels.
5. The **lighting** reads it.

Everything from 1 to 5 stays on the GPU, in the frame: a page asked for is there in the same frame (another engine does the
same). The CPU reads back counters, and which pages wait for Bevy's meshes.

## How the lighting reads it

Bevy's shaders have no free binding, and every shader that asks for the shadow of the sun (the deferred lighting,
forward and transparent materials, water, fog, the clouds, the light through leaves) does it through one function of
Bevy, `fetch_directional_shadow`, which reads one texture: the array of the cascades (`directional_shadow_textures`), in
which the spot lights have their maps too.

**Decision: in virtual mode that array is a texture of ours.** Its first layers are a copy of Bevy's (the spot lights
keep their index); the last ones are the pool. The page table and the few numbers the shader needs (anchor, axes of the
light, window and depth of each level) are written into reserved texels of the first layer of the pool, as numbers of
24 bits. `fetch_directional_shadow` is patched (`axes.rs`, where the other corrections to Bevy's shaders are) to go
there when the light says so (a negative `shadow_depth_bias`, set in the render world).

Why this and not the others:

- **A screen-space mask** needs a texture the lighting can read (there is no binding for it either) and covers only what
  has depth: transparent and forward materials, water and fog would still need the cascades.
- **A binding added to the vendored `bevy_pbr`** is a feature in a fork, which `docs/renderer-strategy.md` rules out, and
  the layout of the mesh views is part of every material pipeline.
- **A lighting pass of our own** (#66) is the clean way and is not decided; when it comes it gets its own bindings and
  this goes away. The transparent materials would still be Bevy's.

What it costs: 16 MB a layer for the copy of the spot maps (one copy of a layer a frame per map drawn), and a patch
that depends on the text of Bevy's shader, as the others do.

## Bevy's meshes and the terrain

The terrain is a grid moved by its own vertex shader, and Bevy's meshes have skins, masks and materials with vertex
stages of their own: only their own shadow pipelines draw them right, and those are driven by Bevy's light views. So in
virtual mode **the cascades of the sun become windows**: each is a square of 16 x 16 pages of one level, with the same
texels and the same depth, and Bevy draws its meshes into it as into any cascade. A pass of ours then merges the window
into the pages it covers.

Bevy's views are decided on the CPU a frame ahead, so this half has a delay: the pages waiting for Bevy's meshes are
read back (two or three frames), windows are placed over them, coarse levels first. A page that is valid for Facet and
still waits for its window is marked, and the lighting also looks at the wider level there, so the shadow of the ground
is blurred for those frames and never missing.

What moves among Bevy's meshes is the business of a later milestone (see below): it needs the static and the moving
content of a page kept apart.

## What is left out, and why

- **Point and spot lights** keep their shadow maps: they are few texels each and already drawn only when something
  moves (`light_shadows.rs`).
- **Cards without Facet's features** (64-bit atomics on textures) keep the cascades. So does everything while
  `r.shadows.virtual` is 0.
- **One camera.** The levels follow the first 3D camera; other views (split screen, captures) read the same pages and
  find coarse ones or none far from it. Later: a set of levels per camera in the same pool.
- **A second sun with shadows** has none in virtual mode for now.
- **Forward cameras without a depth prepass** have no depth when the pages are marked.

## Milestones

1. **Pages on screen**: this document; marking, pool and page table; Facet and the terrain into pages; the lighting
   reads them; pictures and times next to six cascades.
2. **What moves**: static and moving content of a page apart; pages invalidated by Facet instances that move
   (`ExtractedInstance::moving`) and by the wind near the camera; the sun that turns.
3. **Bevy's meshes that move**, masked graph materials of Facet, windows only for what changed.
4. **Soft shadows** as `sun_shadow.wesl` makes them (sharp at contact, wider with distance), at the cost the cascades have.
5. **Budget**: the pool when it is full (the bias follows the load), several cameras, quality levels, one culling for
   all the levels.

## State

Nothing is drawn yet: milestone 1 is being written.
