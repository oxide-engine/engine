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
| Bevy's meshes | squares of the sun's shadow map size (16 x 16 pages), as many a frame as the sun has cascades | See [Bevy's meshes and the terrain](#bevys-meshes-and-the-terrain) |
| Facet's detail | an error of 1 texel in the shape of what casts | The cascades allow 4 of their texels, which near the camera are far smaller than a pixel; here a texel is a pixel, and a coarser tree would shade the one on screen |
| Read off the surface | 1.5 texels along the normal and 1.5 towards the sun (`r.shadows.virtual_normal_offset`, `r.shadows.virtual_depth_offset`) | |
| What the wind moves | drawn at every frame where a texel is up to 5 cm (`r.shadows.virtual_moving_texel`), some 25 m from the camera | Farther away a leaf that sways moves less than a texel |
| Finest texel of what moves | 5 mm (`r.shadows.virtual_moving_finest_texel`) | What the first cascade had. Finer than that the fill of the pages costs more than the cascades did, at every frame |
| Pages for what moves | at most 1024 a frame (`r.shadows.virtual_moving_pages`), in layers of their own after the pool: 64 MB | 450 to 480 in use on the ground of the Landscape at 1286 x 724 |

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
   - Facet, with one culling for all the levels: an instance goes down the hierarchy once for each level that has a
     page of it to draw, and what touches no such page is thrown away; the software raster writes the depth through
     the page table; large clusters go to the hardware raster in blocks of 4 x 4 pages. (A culling for each level,
     the first version, cost 10 ms of CPU and 3 of GPU a frame with nothing to draw.)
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
virtual mode **the cascades of the sun become squares**: each is a square of 16 x 16 pages of one level, with the same
texels and the same depth, and Bevy draws its meshes into it as into any cascade. A pass of ours then puts the square
into the pages it covers, where it is nearer to the sun than what is there.

Bevy's views are decided on the CPU a frame ahead, so this half has a delay: the pages waiting for Bevy's meshes are
read back (two or three frames), squares are placed over them, coarse levels first. A page that is valid for Facet and
still waits for its window is marked, and the lighting also looks at the wider level there, so the shadow of the ground
is blurred for those frames and never missing.

What moves among Bevy's meshes has squares of its own: see [Bevy's meshes that move](#bevys-meshes-that-move).

## What moves

A page is drawn once and kept, and that is where the time is saved; but leaves sway and objects go. So a page can have
a second one, **the page of what moves**, drawn again at every frame:

- The pages that stand still hold what stands still (the ground, rocks, buildings, a tree far away). They are as before.
- A page of what moves is, in each texel, the nearer to the sun of what moved in this frame and what its page that
  stands still holds. It is made in the resolve, into layers of the pool of its own. The page table points the lighting
  to it, so **the lighting still reads one page** and costs the same.
- Which pages have one: near the camera (levels with texels up to `r.shadows.virtual_moving_texel`) every requested
  page, for the plants in the wind; at every level the pages that an object which has moved falls on.
- Facet's culling sends each instance, level by level, to one set of pages or the other: an instance with wind goes to
  the pages of what moves in the near levels and stands still in the far ones; an instance that has moved goes to
  them at every level.

**What moves has a finest texel** (5 mm). Half of the pages on screen are of levels finer than that (the ground under
one's feet is at 2.5 mm), and a crown of leaves drawn into them at every frame cost more than all the cascades. So
those pages are not drawn for what moves: the resolve fills them from the page of the 5 mm level they are in (a page
is four pages of the level below), with the depth put 1.5 of those texels back so that a leaf does not shade itself.
What stands still is as fine as the screen either way.

**An object that has moved once is told apart for good** (`ExtractedInstance::moved`, the "movable" of another engine, found
by itself): it is written at every frame and drawn into the pages of what moves, at rest too. Putting it back into the
pages that stand still when it rests would mean drawing them again, and with them the terrain, which comes some
frames later (see above): a shadow that blinks every time a crate comes to rest.

**What stands still and changes** (an instance or a batch of foliage that appears, goes away, changes mesh or
material, or moves for the first time) makes the pages it fell on stale: Facet says where, as boxes of the world, as it
writes its instances (`ShadowChanges`); the pages are found on the CPU (`Levels::pages_of`) and freed on the GPU, and
drawn again as any new page. More than 64 boxes in a frame, or meshes that load, and everything is drawn again. For
those few frames the shadow of the terrain there comes from a wider level.

**The batches of foliage count only while the camera stands still.** While it moves they are made again by the
hundred at every frame, with more or less detail for the distance: the same plants, and taking each for a change drew
every page again at every frame of a flight. Standing still, a batch that changes was painted, erased, shown, hidden,
or has just loaded. What this leaves out: a plant that first appears near a camera that moves, over a page drawn
before it was there, has no shadow in that page until the page is drawn again.

Not done: the instances a batch hides for its far copies say nothing; the streaming of Facet's own detail does not
refresh a page drawn while it was coarse.

### Bevy's meshes that move

A page drawn once keeps what Bevy drew into its square then: a character would leave its shadow where it stood. So
Bevy's meshes are told apart as Facet's instances are (`virtual_shadows/movers.rs`, in the main world):

- A mesh **moves** (`MovesShadow`) when it has a skin or morph targets, or has moved since it was first seen. It is
  told apart for good. A game may put the component on a mesh whose material moves its vertices.
- A mesh **stands still** otherwise, and the place it was seen in is kept on it (`StandsAt`). When it appears, is
  hidden, goes away, changes, or moves for the first time, the pages under its box are drawn again, through the same
  `ShadowChanges` as Facet's.
- `ShadowStandsStill` is for a mesh whose entity moves while what it draws does not: the patches of the terrain,
  handed from place to place as the camera goes. Nothing is told when they move. (Sculpting the terrain does not
  refresh its shadow yet.)

Which meshes a cascade draws is a list Bevy makes in the main world, for each cascade of each light
(`CascadesVisibleEntities`). After Bevy has made it, `sort_casters` takes the meshes that move out of the squares of
the pages that stand still, and everything else out of the **squares of what moves**.

Those are up to two of the squares of a frame, at every frame, placed around the boxes of the meshes that move
(`squares_of_movers`): each at the level of the pixels that see the mesh, not finer than the finest texel of what
moves, and wide enough to hold it. When there are more groups of them than squares, all go a level wider, and wider
again, until they fit: the shadows of a crowd spread over a field are coarser, never missing.

A square of what moves is of one level, and the pages its meshes fall on are of every level. The resolve fills the
pages of what moves from it whatever their level (`moved_meshes` in `resolve.wesl`): a finer page takes the texel that
covers its own, a wider one the nearest to the light of the texels it covers (up to four by four of them; a square
more than eight levels finer than the page is left out, there is less than a texel of it). The pages under the boxes
have a page of what moves at every level, as for Facet's instances that have moved.

Checked in the Landscape template with two blocks that are Bevy's meshes: the shadow of the one moved by hand follows
it and leaves nothing behind, the first move of the one that stood still takes its old shadow away, and the picture
is that of the cascades (`C:\oxide-vsm\shots\sheet_bw1.jpg`).

Not done: a mesh with a skin is given a box half as large again as its pose at rest, and an arm that reaches farther
casts nothing there; no skin was tried (the template has none). With `r.shadows.virtual_moving_pages` at 0 the meshes
that move cast no shadow at all.

### A sun that turns

A sun that goes with the time of day changes direction at every frame. Throwing every page away each time would keep
nothing, and the terrain, which comes late, would never be there.

Turning the light by a small angle moves what a page holds by `distance from the pivot x angle`. With the camera as the
pivot that is the same share of a texel at every level, because the texels of a level are as large as the pixels that
read it: about `angle / size of a pixel`. So:

- **The light turns around the camera and the pages stay** (`Clipmap`): the place of the anchor along the axes of the
  light is kept and corrected at every turn, not computed again from the axes, so the camera and the addresses of the
  pages stay where they were. The lighting follows the sun at every frame.
- **A light is its direction.** The axes across it are carried from one frame to the next with the least turn that
  follows the direction (`Axes::carried`). The transform of a sun spins around its own direction faster than it
  crosses the sky, and that is nothing to a shadow.
- **Every page counts how far what it holds has drifted**, in texels (`keep` in `pages.wesl`: the angle of the frame
  times its distance from the camera). Beyond 6 texels it is of no use and is drawn as a new page.
- **The pages on screen are drawn again in turn** long before that: the main world lays squares over them
  (`squares_over`, by the pages the renderer says were asked for) and goes through them, round after round, while the
  sun turns and once more when it stops. A square of a round is drawn by Bevy with its meshes, and Facet draws the
  same pages in the same frame, so a page is never without its terrain. How many squares a frame follows from how fast
  the sun goes (`pace`), one at least, as many as the light has cascades at most; the round comes before the pages
  that wait for their terrain, which it also serves.
- **A jump** (more than two pixels in a frame: the slider of the time of day, a cut) throws everything away, as before.

What it does in the Landscape template, standing at cam4 (GPU, virtual shadows + Bevy's shadow passes; 2.9 + 0.0 ms
with the sun still): a day of 24 hours 3.0 + 0.1 ms; 24 minutes 3.3 + 0.3; 10 minutes 3.7 + 0.5; 5 minutes 3.9 + 0.6;
2 minutes 4.7 + 0.8. In all of them the pages are kept and none waits for its terrain. The same picture with the sun
going, just stopped, and with the cascades at that hour: `C:\oxide-vsm\shots\sheet_sunab.jpg`.

The sky does not move its sun at every frame but in steps of about a fiftieth of a degree, nearly a pixel: `sky.rs`
changes the rotation of the light when `angle_between` says it differs, and in single precision that angle is not told
below 0.0003 radians. The limits above are set so that a step is not a jump. With a sun that moved at every frame the
shadows would move more smoothly, here and with the cascades.

Not done: what is far above a point (a ridge) moves its shadow fast, and a page drawn again every few frames shows it
in steps; the pages nobody asks for while the sun turns are thrown away when they have drifted, not drawn again.

## What is left out, and why

- **Point and spot lights** keep their shadow maps: they are few texels each and already drawn only when something
  moves (`light_shadows.rs`).
- **Cards without Facet's features** (64-bit atomics on textures) keep the cascades. So does everything while
  `r.shadows.virtual` is 0.
- **One camera.** The levels follow the first 3D camera; other views (split screen, captures) read the same pages and
  find coarse ones or none far from it. Later: a set of levels per camera in the same pool.
- **A second sun with shadows** has none in virtual mode for now.
- **Forward cameras without a depth prepass** have no depth when the pages are marked.

## Soft shadows

(What it costs, and the lines of light it drew where the pixels change level, are at the end of this section.)

The sun is a disc: what is far above a point leaves a soft shadow, what touches it a sharp one. The filter is that of
the cascades (`shaders/sun_shadow.wesl`: sixteen texels to find how high what hides the sun is, then thirty-two over a
penumbra as wide as that makes it, at most 16 texels and 21 cm), read through the page table. Where the texels of a
level are larger than the penumbra (from about 6 cm, some 50 m from the camera) sixteen texels weighted as the point
sits among them.

It matters more here than in the cascades: with texels as small as pixels every needle and leaf is in the shadow map,
and without a penumbra each counted as a wall. A wood came out visibly darker than with the cascades.

**A page that is not there is not light.** The filter reads up to 16 texels around a point; the pages are asked for 6
texels around the pixels (`AROUND` in `pages.wesl`). Where the pixels change level, the page next to theirs in their
own level is nobody's, and is not there. Its samples used to count as lit: on a rock the sun grazes, in the shadow of
trees, that drew thin lines of light metres long, which the cascades do not have (`C:\oxide-vsm\shots\streaks6.jpg`:
before, after, the cascades). They are left out of the count now, and a page with a neighbour missing says that it
does not know everything, so the wider level is read too. `r.shadows.virtual_debug 4` draws the borders of the pages.

**What the filter costs.** In the cascades only the first two or three have texels small enough for the penumbra to be
searched; in the pages every pixel up to some 40 m has, so the search (16 texels) and the penumbra (32) run on most of
the screen, each texel through the page table. At a viewpoint on the ground that was 2.0 ms of the frame against 0.3
for the cascades. Two things brought it to 1.4: the pages a point reads from are remembered four at a time, two by
two (with one, a point near the border of a page looked its pages up again at every texel), and a point with something
high enough all around is in full shadow without the 32. It is still the largest thing the pages add to a frame after
the leaves; what is left to try is fewer texels where the level is fine, and the light through leaves
(`foliage_subsurface`), which asks for the whole filter and needs one texel.

## Order of the systems

The sets of Bevy's render schedules are in *weak* order in our copy of `bevy_render`: two systems of different sets run
in that order only when the scheduler sees them touch the same data. Three places where that was not so, each found as
a wrong picture:

- `prepare` reads the shadow texture and the light views that `prepare_lights` gives a camera through commands: it
  says `.after(prepare_lights)`.
- the pass reads what Bevy's shadow passes drew into the squares: it says `.after(per_view_shadow_pass)`.
- Facet's `prepare_shadow_bind_groups` returned before it took its bind groups off a camera whose cascades are now
  squares, and went on drawing the trees of the old cascades into them.

## Milestones

1. **Pages on screen** (done): this document; marking, pool and page table; Facet and the terrain into pages; the
   lighting reads them, with the soft sun; pictures and times next to the cascades.
2. **What moves** (done): pages of what moves for the wind near the camera and for Facet's instances that move;
   pages drawn again where what stands still changes; the sun that turns.
3. **Bevy's meshes that move** (done). Left for later: masked graph materials of Facet.
4. **The other readers**: the height fog, the particles and Bevy's volumetric fog read the cascades by themselves, not
   through `fetch_directional_shadow`; forward cameras; a second sun.
5. **Budget**: the pool when it is full (the bias follows the load), several cameras, quality levels.

## State

2026-12-30, milestone 3, after the merge of `dev` (the sharper temporal filter). Landscape template, window of
1920 x 1080 (drawn at 67 %), development build, RTX 4080, next to the six cascades the engine gives that sun
(`sun_shadows.rs`), in the same run, after a first round of the same path. Frame / GPU, in milliseconds; in brackets
the shadows alone on the GPU.

| | Six cascades | Virtual, what moves redrawn | Virtual, nothing redrawn |
|---|---|---|---|
| Standing, cam1 | 9.9 / 8.6 (3.5) | 9.0 / 7.0 (1.5) | 10.1 / 6.0 (0.6) |
| Standing, cam4 | 9.9 / 9.3 (4.1) | 9.8 / 9.2 (3.5) | 9.3 / 6.0 (0.6) |
| Standing, cam6 | 10.5 / 9.9 (4.6) | 10.8 / 10.4 (4.2) | 8.7 / 6.1 (0.6) |
| Walking, 5 m/s | 10.3 / 9.1 (3.6) | 10.0 / 8.7 (2.4) | 9.8 / 8.0 (1.1) |
| Flying low, 40 m/s | 10.9 / 9.0 (4.0) | 9.9 / 6.7 (1.6) | 10.0 / 6.2 (0.8) |
| Flying high, 120 m/s | 10.2 / 7.3 (3.0) | 9.4 / 5.0 (0.6) | 9.6 / 5.1 (0.6) |

The frame times are those of the processor, which the script that moves the camera and reads the profiler keeps busy.

**Standing among trees the pages are not faster than the cascades**: even at cam4, 0.5 ms slower at cam6, the kind of
view a player stands in most. Two things take what the pages save there:

- drawing the leaves near the camera again at every frame (cam6: 4.2 ms, of which 2.8 the large triangles through the
  hardware raster, 0.5 the small ones, 0.5 the culling, 0.3 the resolve). It grows in a session, by a third at cam4
  (2.9 to 3.8 ms), as Facet loads finer detail of the trees around the places one has been to: the cascades draw
  coarser trees and do not grow;
- the soft filter of the sun, which runs on more of the screen than with the cascades (see
  [Soft shadows](#soft-shadows)): 1.4 ms of the frame at cam4 against 0.3.

What was tried: a finest texel for what moves (3.7 to 2.8 ms at cam4); asking whether a texel can change anything
before reading the mask of a material (4.1 to 3.7); the memory of four pages and the full shadow without the penumbra
in the filter (2.0 to 1.4). What is left to try: a real depth buffer for the hardware raster, so that the hardware
throws away what is behind (the leaves of a crown are twenty deep, and each texel is written through an atomic); clip
distances, so that a cluster is cut to the pages that are drawn and not to its block of sixteen; a coarser tree for
what moves than for what stands still; fewer texels in the filter where the level is fine.

From 400 m on the six cascades have the shade of the trees as soft blots; the pages have the shadow of each tree.

Pictures: a pole of Facet and a block of Bevy moved by hand keep their shadows and leave none behind
(`C:\oxide-vsm\shots\sheet_mv2.jpg`, `sheet_bw1.jpg`); the shadows on the ground follow the wind
(`sheet_w1_wind.jpg`); two viewpoints next to the cascades after the merge (`sheet_m3_views.jpg`).

What is wrong or missing:

- From 600 m, in one picture, a rectangle of the wood a few hundred metres wide had lighter shadows than what is
  around it. It is not in the same picture taken again after the pages that are not there stopped counting as light
  (`sheet_m3d_600.jpg`); that it was the same thing is likely, not shown.
- A tree seen against the sun is darker than with the cascades, also with cascades of 8192 texels: the pages hold more
  of its own crown between it and the sun. Which of the two is right is not settled.
- The height fog, the particles and Bevy's volumetric fog read the cascades directly and find none.
- Masked graph materials of Facet cast no shadow into the pages.
- A mesh with a skin was not tried: the template has none.
- When the pages for what moves run out, the pages left without have no shadow of what moves: nothing follows the load.
- One camera; a second sun with shadows has none; forward cameras without a depth prepass are not marked.
- Far from the origin (kilometres) the finest levels of Bevy's meshes lose precision: their vertex shaders work from
  the origin, not from the anchor.
- The copy of Bevy's layers for the spot lights is made at every frame, whether they were drawn or not.
- Not tried: the Large World template (meshes that load while playing throw every page away), the editor, a level
  with spot lights, cards other than the RTX 4080, 2560 x 1440 (twice the pages).
