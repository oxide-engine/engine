# Virtual shadow maps for the sun

Design and state of the work for issue #195.
Related: #184 (the shadows of the sun over distance), #66 (a lighting pass of our own), #173.

Status: **on by default** (`r.shadows.virtual`), but at the Low level of the shadows, where the cascades cost no more and
take far less memory. What it costs is in [Costs](#costs), what was tried in [Checked](#checked), what is missing in
[Missing](#missing).

## Why

The sun has cascaded shadow maps: a few maps of 2048 texels, each several times as deep as the one before. A
shadow texel is as large as a screen pixel only at one distance in each cascade; everywhere else it is too large (blots,
then nothing: #184) or too small (triangles nobody sees). More cascades help and cost: every one of them draws its whole
slice of the world, seen or not.

A virtual shadow map gives every pixel of the screen a shadow texel of about its own size, and draws only the parts of
the shadow map that the screen looks at. The source of another engine that does this was read to
understand the problem (nothing of it is copied here).

## The idea in one paragraph

Around the camera there are 16 square shadow maps of the sun (**levels**), each twice as wide as the one before and each
16,384 texels wide, cut in **pages** of 128 texels. None of them exists whole: a frame marks the pages its pixels need,
and only those get memory, from one **pool** of physical pages, and are drawn. A page that was drawn stays valid, and
is drawn again when what casts into it changes, so most frames draw few pages or none. The lighting finds the page of a
point through a **page table**; where a page is missing it uses the next wider level.

## Numbers

| | Value | Why |
|---|---|---|
| Page | 128 x 128 texels | Small enough that a page is mostly needed or mostly not |
| Level | 128 x 128 pages, 16,384 texels | A table of 16,384 pages for each level |
| Levels | 16, numbered 0 to 15 | Texel of level `n`: `0.3125 mm x 2^n`. Level 0: 5.1 m wide. Level 15: texels of 10.2 m, 168 km wide |
| Level of a pixel | `floor(log2(footprint / texel of level 0) + bias)`, by the distance from the camera | The footprint is the world size of a screen pixel at that distance. With bias 0 a texel is between half a pixel and one pixel |
| `r.shadows.virtual_resolution_bias` | 0 | +1 halves the resolution (a quarter of the pages) |
| Pool | layers of 2048 texels (256 pages each); `r.shadows.virtual_pool_pages` 2048 (128 MB) | 64 kB a page |
| Pages for what moves | at most 1024 a frame (`r.shadows.virtual_moving_pages`), in layers of their own after the pool: 64 MB | 470 in use on the ground of the Landscape at 1286 x 724 |
| Pages drawn in a frame | at most 512 (`r.shadows.virtual_pages_per_frame`), and as many as the culling has room for | See [Too much at once](#too-much-at-once) |
| Depth | 32-bit float, 1 towards the sun; each level 524,288 of its texels deep each way around the camera | Fixed while the camera stays within half of it, so that kept pages stay comparable |
| Bevy's meshes | six squares of 16 x 16 pages a frame | See [Bevy's meshes and the terrain](#bevys-meshes-and-the-terrain) |
| Facet's detail | an error of 1 texel in the shape of what casts, 3 for what moves (`r.shadows.virtual_moving_error`; 4 at Medium, 2 at Ultra) | The cascades allow 4 of their texels, which near the camera are far smaller than a pixel; here a texel is a pixel, and a coarser tree would shade the one on screen |
| Read off the surface | 1.5 texels along the normal and 1.5 towards the sun (`r.shadows.virtual_normal_offset`, `r.shadows.virtual_depth_offset`) | |
| Smallest thing drawn | a radius of 0.75 texels | Lower than the shadow is read at, it has none on what it stands on. In a forest the wide levels are full of such things |
| What moves is drawn for | a picture of 724 rows (`MOVING_ROWS`), however many more there are: its shapes, and how far away it sways | 1080 rows with upscaling. A penumbra is as wide on any screen and what sways far away as small, and with the pixels of a larger one what moves cost more than the cascades, at every frame |
| What the wind moves | drawn at every frame where a texel is up to 50 mm (`r.shadows.virtual_moving_texel`; less with more rows), some 50 to 70 m from the camera | Farther away a leaf that sways moves less than a texel |
| Finest texel of what moves | 5 mm (`r.shadows.virtual_moving_finest_texel`) | What the first cascade had. Finer than that the fill of the pages costs more than the cascades did, at every frame |

A level does not move with the camera. Pages have absolute addresses (page `(x, y)` of level `n` is always the same
square of the world, as long as the sun does not turn) and the page table of a level is addressed around
(`address mod 128`): when the camera walks, pages enter and leave the window of 128 x 128 pages around it and nothing
is drawn again.

Positions are taken from an **anchor**, a point of the world in whole metres near the camera, and not from the origin:
level 0 has texels of a third of a millimetre, less than a 32-bit float can tell apart a kilometre away.

## A frame

After the depth of the frame is there (prepasses and Facet), before the lighting (`virtual_shadow_pass`):

1. **Mark** (compute, a thread per pixel): the place of the pixel, its level, its page; a bit in the requests. Near the
   camera also the page of level 6 the pixel is in, for [the penumbra of what is high](#soft-shadows). A few wide pages
   around the camera are always asked for, for what has no depth (fog, particles, glass, water).
2. **Manage** (compute): pages that left their window, or whose level changed its depth, are freed; a requested page
   without memory takes a free physical page, or the one nobody asked for the longest; a requested page that is not
   valid gets one of the places of the frame, wide levels first; near the camera every page gets one for what moves.
3. **Draw** what has a place, into a scratch texture with a square for each place:
   - Facet, with one culling for all the levels: an instance goes down the hierarchy once for each level that has a
     page of it to draw, and what touches no such page is thrown away. The software raster writes the depth through
     the page table; large clusters go to the hardware raster, each into a square of 4 x 4 pages that begins at the
     first page it touches in which something is drawn. Graph materials with a mask or an offset have a raster of
     their own, as in the cascades.
   - Bevy's meshes and the terrain: see below.
4. **Resolve**: the pages drawn go from the scratch texture into the pool, and the page table into its texels.
5. The **lighting** reads it.

Everything from 1 to 5 stays on the GPU, in the frame: a page asked for is there in the same frame.
The CPU reads back counters and three bits for each page (`Report`): on screen, waiting for Bevy's meshes, old.

## How the lighting reads it

Bevy's shaders have no free binding, and every shader that asks for the shadow of the sun (the deferred lighting,
forward and transparent materials, water, the clouds, the light through leaves) does it through one function of
Bevy, `fetch_directional_shadow`, which reads one texture: the array of the cascades (`directional_shadow_textures`), in
which the spot lights have their maps too.

**Decision: in virtual mode that array is a texture of ours.** Its last layers are the pool. The page table and the few
numbers the shader needs (anchor, axes of the light, window and depth of each level) are written into reserved texels of
the first layer of the pool, as numbers of 24 bits, which a depth keeps whole. `fetch_directional_shadow` is patched
(`axes.rs`, where the other corrections to Bevy's shaders are) to go there when the light says so (a negative
`shadow_depth_bias`, set in the render world).

- Where there are spot lights with shadows or another sun its first layers are Bevy's: their maps keep their place, and are
  drawn into it when they were drawn themselves (a lamp with nothing moving in front of it is not). Bevy's texture may not
  be copied from. The first lamp makes the texture anew, with room for some more, and the pages are copied into it.
- **Only the views that see the virtual sun get it.** A preview of the editor has a light of its own on a layer of its
  own, and Bevy uses one texture for all the views in turn: with ours the window of an Actor had no shadow.

Why this and not the others:

- **A screen-space mask** needs a texture the lighting can read (there is no binding for it either) and covers only what
  has depth: transparent and forward materials, water and fog would still need the cascades.
- **A binding added to the vendored `bevy_pbr`** is a feature in a fork, which `docs/renderer-strategy.md` rules out, and
  the layout of the mesh views is part of every material pipeline.
- **A lighting pass of our own** (#66) is the clean way and is not decided; when it comes it gets its own bindings and
  this goes away. The transparent materials would still be Bevy's.

**The other readers** look at a point in the air, without a pixel of their own: the height fog, the particles and Bevy's
volumetric fog call one function, `vsm_point_shadow`, which reads one texel of a wide level (9 and up, texels of
16 cm), where the pages around the camera are always there, as far as three kilometres in the widest. They used to look
in the cascades by themselves. The height
fog asks along a ray (`vsm_ray_shadow`), and has no code of the cascades when the only sun is virtual.

**The code goes in when the option is on.** Behind a branch it slowed down every shader that had it, run or not: the
height fog from 0.49 to 0.73 ms, with the option off. So Bevy's `shadows.wesl` gets three functions that say no
(`none.wesl`), and `sample.wesl` in their place the first time the option is on (`read_pages`): the shaders with light in
them are compiled again then, and keep it. Who measures the cascades has to do it in a game in which the option was
never on.

## Bevy's meshes and the terrain

The terrain is a grid moved by its own vertex shader, and Bevy's meshes have skins, masks and materials with vertex
stages of their own: only their own shadow pipelines draw them right, and those are driven by Bevy's light views. So in
virtual mode **the cascades of the sun become squares**: each is a square of 16 x 16 pages of one level, with the same
texels and the same depth, and Bevy draws its meshes into it as into any cascade. A pass of ours then puts the square
into the pages it covers, where it is nearer to the sun than what is there. There are six a frame, however many cascades
the light has: Bevy makes a view for each bound of the cascades, and is lent six (`lend_engine_cascades`).

Bevy's views are decided on the CPU a frame ahead, so this half has a delay: the pages waiting for Bevy's meshes are
read back (two or three frames), squares are placed over them, wide levels first. A page that is valid for Facet and
still waits for its square is marked, and the lighting also looks at the wider level there, so the shadow of the ground
is blurred for those frames and never missing.

## What moves

A page is drawn once and kept, and that is where the time is saved; but leaves sway and objects go. So a page can have
a second one, **the page of what moves**, drawn again at every frame:

- The pages that stand still hold what stands still (the ground, rocks, buildings, a tree far away).
- A page of what moves is, in each texel, the nearer to the sun of what moved in this frame and what its page that
  stands still holds. It is made in the resolve, into layers of the pool of its own. The page table points the lighting
  to it, so **the lighting still reads one page** and costs the same.
- Which pages have one: near the camera (levels with texels up to `r.shadows.virtual_moving_texel`) every requested
  page, when there is something in the level that sways (a plant in the wind, a graph material that goes on moving the
  vertices or the holes); at every level the pages that an object which has moved falls on.
- Facet's culling sends each instance, level by level, to one set of pages or the other: what sways goes to the pages
  of what moves in the near levels and stands still in the far ones; an instance that has moved goes to them at every
  level.
- A page that should have one and has not (there was no room for it, or no pixel asked for the page and only a wide
  filter reaches into it) says that something is missing, and the lighting looks in the wider level too. Without this
  the ground under the trees was in full light as soon as the pages for what moves ran out, at 1440p without
  upscaling.

**What moves has a finest texel** (5 mm). Half of the pages on screen are of levels finer than that (the ground under
one's feet is at 2.5 mm), and a crown of leaves drawn into them at every frame cost more than all the cascades. So
those pages are not drawn for what moves: the resolve fills them from the page of the 5 mm level they are in (a page
is four pages of the level below), with the depth put 1.5 of those texels back so that a leaf does not shade itself.
What stands still is as fine as the screen either way.

**One level less** (`moving_drawn`). The level of 2 cm is drawn all around the camera, because the penumbra of what is
high above is looked for in it. So the one before, read between 9 and 17 m from the camera, takes what moves from there
like the finest ones, and is not drawn. Not at Ultra.

**How far a plant casts** (`r.shadows.plant_reach`, in times its height) is asked for every plant at every frame in the
cascades. A page is kept while the camera goes, so here its level says it: a plant is in the levels that are read from
nearer than its reach (`vsm_plant_texel` in `cull.wesl`), and its shadow ends where one of them does.

**An object that has moved is told apart until it has rested** (`ExtractedInstance::moved`, found by itself): it is
written at every frame and drawn into the pages of what moves. Putting it back into the pages that stand still means
drawing them again, and once more when it goes, so it waits (`Rest`): two seconds at 60 frames per second, and twice as
long each time it moves again soon after. What starts and stops every second stays among what moves. At most 64 a frame go
back, drawn over what the pages hold in the same frame as anything that appears. A place written again with another last
digit is the same place (`same_place`).

### Bevy's meshes that move

A page drawn once keeps what Bevy drew into its square then: a character would leave its shadow where it stood. So
Bevy's meshes are told apart as Facet's instances are (`virtual_shadows/movers.rs`, in the main world):

- A mesh **moves** when it has a skin, morph targets or a graph material that changes its outline by itself, or has
  moved and not rested since. It is told apart with a mark of the engine's own that no level is saved with (`Moves`). A
  game may put `MovesShadow` on a mesh whose vertices move in a shader of its own.
- A mesh that has **rested**, as long as Facet's instances have to, goes back among those that stand still. Bevy draws
  those pages in their turn and not at once, so meanwhile the mesh is in both kinds of squares, and its shadow is never
  missing nor darker. They go back in lots: what is near together is one box, a lot is 64 boxes at most, and the next
  waits until every page of the one before is drawn (`Settling`). A heap of a thousand crates is a few boxes. Only the
  pages on screen under those boxes count, from the first report that knew of them, whoever has them drawn again: with a
  sun that turns at every frame, or something that changes at every frame, the map as a whole is never done. A lot that is
  not drawn in 600 frames is left among what moves, and the next has its turn.
- A mesh **stands still** otherwise, and the place it was seen in is kept on it (`StandsAt`). When it appears, is
  hidden, goes away, changes, stops casting, or moves for the first time, the pages under its box are drawn again.
- `ShadowStandsStill` is for a mesh whose entity moves while what it draws does not: the patches of the terrain,
  handed from place to place as the camera goes. Nothing is told when they move. Who draws them says when the shape
  is another one (`StillShadowChanged`: the terrain does under the brush of the editor, and when all of it appears, is
  hidden, moved or taken away).

Which meshes a cascade draws is a list Bevy makes in the main world, for each cascade of each light
(`CascadesVisibleEntities`). After Bevy has made it, `sort_casters` takes the meshes that move out of the squares of
the pages that stand still, and everything else out of the **squares of what moves**.

Those are up to three of the squares of a frame, at every frame (`squares_of_movers`). The nearest meshes have squares
around their own boxes, each at the level of the pixels that see it, not finer than the finest texel of what moves; when
there are more groups than squares the last square is a wide one that holds all the others: the far ones of a level
full of things that move have coarser shadows, the one in front of the camera has its own, and none is missing.

A square of what moves is of one level, and the pages its meshes fall on are of every level. The resolve fills the
pages of what moves from it whatever their level (`moved_meshes` in `resolve.wesl`): a finer page takes the texel that
covers its own, a wider one the nearest to the light of the texels it covers (up to four by four of them).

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
  times its distance from the camera). Beyond 6 texels it is of no use and is drawn as a new page; long before that
  it is [old](#what-stands-still-and-changes) and is drawn again in its turn, faster the faster the sun goes (`pace`).
- **A jump** (more than two pixels in a frame: the slider of the time of day, a cut) throws everything away.

What it costs in the Landscape template, standing at cam4 (GPU, virtual shadows + Bevy's shadow passes, against
2.9 + 0.0 ms with the sun still, measured at milestone 2): a day of 24 hours 3.0 + 0.1 ms; 24 minutes 3.3 + 0.3;
10 minutes 3.7 + 0.5; 5 minutes 3.9 + 0.6; 2 minutes 4.7 + 0.8.

The sky does not move its sun at every frame but in steps of about a fiftieth of a degree, nearly a pixel: `sky.rs`
changes the rotation of the light when `angle_between` says it differs, and in single precision that angle is not told
below 0.0003 radians. The limits above are set so that a step is not a jump. With a sun that moved at every frame the
shadows would move more smoothly, here and with the cascades.

## What stands still and changes

**A page on screen is never thrown away because something changed.** A new page is drawn by Facet at once, but the
ground comes some frames later: throwing pages away makes the shadows of the ground go and come back. In a large world,
where a cell loads every second, that was all the time.

- **Something appears** (`ShadowChanges::appeared`): Facet draws it over what the pages hold, in the same frame. A
  shadow can only gain by something more.
- **Something goes away or is another thing**, and whoever drew it knows where: the pages on screen it fell on are
  next in line to be drawn again (`Changed` in `windows.rs`), those nobody looks at are freed, and so are those that
  leave the screen before their turn comes (`Stale`).
- **It changed and nobody can say where**: the foliage around a camera that moves is made again batch by batch, with
  more or less detail and here and there a plant that was not there; finer detail of a model has streamed in; a shader
  has just been compiled; more than 256 things changed at once. Then the pages are **old**: each knows the frame it was
  drawn in, and each level the last frame in which something of this kind happened (`Ages`).

- **Nobody says that it changed**: a mask whose texture arrives after its leaf was drawn, a mesh that Bevy leaves out
  until its material has loaded, whatever nobody thought of. A second after the last change all the pages are old once,
  and every fifteen seconds in any case (`Late`): a page is wrong for as long as it is kept. The shadow maps of the lamps
  have the same (`light_shadows.rs`).

When the main world starts over (a level without a sun, the shadows of the sun switched off and on) it has not followed
what changed meanwhile, and nothing drawn before is kept.

Old pages, and those that drifted with the sun, are drawn again in **rounds**: the main world lays squares over the old
pages on screen, Bevy draws its meshes into the squares of a frame and Facet draws the same pages in the same frame, so
that a page is never without its ground. One square a frame, more when the sun goes fast.

A wide level ages more slowly: where the camera goes, each plant shows up at a distance of its own, and the pages are
old after a stride of a tenth of how far away the pixels are that read the level, two metres at least; anything else
that changes counts there every two seconds. Its pages hold a forest each and the change is one more tree.

### Too much at once

Facet's culling has lists of a fixed size (a million nodes, groups and clusters). A frame that wants every page at once,
the first one or one in which the sun jumps, can ask for more in a forest: shapes went missing from pages that were then
kept. So the culling's counters come to the pages on the GPU, a frame that did not fit is thrown away (the pages keep
what they held), and the next ones draw half as many pages, then an eighth more at a time (`most_pages` in
`pages.wesl`).

### Too few pages

The pages a picture needs follow how many pixels it has. When it asks for more than eight tenths of the pool, or for
more pages for what moves than there are, all the texels get coarser by a fraction of a level (`Pressure`), instead of a
part of the picture without its page. The quality levels (`sg.shadows`) set how many there are:

| | Low | Medium | High | Ultra |
|---|---|---|---|---|
| Pool, pages | 1024 | 1536 | 2048 | 4096 |
| For what moves | 512 | 768 | 1024 | 2048 |
| Resolution bias | 1 | 0.5 | 0 | 0 |
| Finest texel of what moves | 20 mm | 10 mm | 5 mm | 5 mm |

High is sharp for some two million pixels drawn (1080p, or 1440p with upscaling), Ultra for 1440p without.

## Several views

The levels are around the camera that draws the most pixels. The other cameras that see the sun (split screen, a second
view) mark the pages they need into requests of their own, which go into the next frame of the first one; where a level
is too narrow to reach what they look at, a wider one is taken. A camera without a depth prepass, or one of several
samples a pixel, does not know its pixels before the lighting: if it is the first, the sun keeps its cascades.

## Soft shadows

The sun is a disc: what is far above a point leaves a soft shadow, what touches it a sharp one. The filter is that of
the cascades (`shaders/sun_shadow.wesl`: sixteen texels to find how high what hides the sun is, then thirty-two over a
penumbra as wide as that makes it, at most 16 texels), read through the page table.

**Near the camera one level is not enough.** The texels there are so fine that 16 of them are two or four centimetres,
and the penumbra of a crown fifteen metres up is ten: the spots of sun under the trees had sharp edges. So a pixel of a
level finer than 6 (texels of 2 cm) asks level 6 first how high what hides the sun is. In the shade of a wood that is
the whole answer. A penumbra that does not fit the level of the pixel is made in level 4 or 6, whichever it fits.
(Reading what is low apart, grass under the trees, in the level of the pixel took a quarter more time and was no closer
to the truth.)

**Against the truth.** The mean of 48 pictures with sharp shadows, each with the sun at another point of its disc, is
what the filter should give. The sharp pictures are drawn twice, with the pages a level
finer and with short cascades of 8192 texels, so that neither technique is judged by itself alone. Mean difference in
codes of 255, from the truth drawn with the pages / with the cascades:

| | Cascades | Virtual |
|---|---|---|
| A rock in the open, the shadow of trees on it, 14 m away | 3.1 / 3.1 | 1.7 / 1.7 |
| In the wood (cam4) | 4.5 / 4.3 | 4.2 / 4.0 |

(The two truths differ from each other by 0.5 and by 1.4.) In the open the pages are clearly closer: the leaves of a
shadow are leaves, and the cascades melt them into blots. In the wood they are about the same.

**A page that is not there is not light.** The filter reads up to 16 texels around a point; the pages are asked for 6
texels around the pixels. Where the pixels change level, the page next to theirs in their own level is nobody's. Its
samples used to count as lit: on a rock the sun grazes, in the shadow of trees, that drew thin lines of light metres
long. They are left out of the count, and the wider level is read too.

The light through leaves (`foliage_light.wesl`) asks for the shadow only where some of it comes through, with sixteen
texels and no search: nobody sees how soft the edge of a shadow is inside a leaf.

## What is left out, and why

- **Point and spot lights** keep their shadow maps: they are few texels each and already drawn only when something
  moves (`light_shadows.rs`).
- **Cards without Facet's features** (64-bit atomics on textures) keep the cascades, as they would be without the option.
  So does everything while `r.shadows.virtual` is 0.
- **A second sun with shadows** keeps its cascades: the brightest one is virtual.

## Order of the systems

The sets of Bevy's render schedules are in *weak* order in our copy of `bevy_render`: two systems of different sets run
in that order only when the scheduler sees them touch the same data. Places where that was not so, each found as a
wrong picture:

- `prepare` reads the shadow texture and the light views that `prepare_lights` gives a camera through commands: it
  says `.after(prepare_lights)`.
- the pass reads what Bevy's shadow passes drew into the squares: it says `.after(per_view_shadow_pass)`.
- Facet's `prepare_shadow_bind_groups` returned before it took its bind groups off a camera whose cascades are now
  squares, and went on drawing the trees of the old cascades into them.

## Costs

Milliseconds of GPU for the whole frame and, in parentheses, for the passes that draw the shadows; medians. RTX 4080,
development build, 2026-12-31, on a machine that did nothing else, the templates with the grass that casts and the models
as they are converted since #194. Each kind of shadow in games of its own, two of each, in turn: once the option has
been on, the code that reads the pages is in every shader, and the cascades are slower than they are for who never
switches it on. In motion the camera is moved by camera rails.

| Landscape | Cascades | Virtual | Virtual, nothing redrawn |
|---|---|---|---|
| 1920 x 1080 at 67 %, a slope and the valley (cam1) | 9.2 (3.9) | 6.3 (1.2) | 5.8 (0.6) |
| 1920 x 1080 at 67 %, in the wood (cam4) | 9.7 (4.6) | 7.3 (2.3) | 5.8 (0.6) |
| 1920 x 1080 at 67 %, among near trees (cam6) | 10.6 (5.2) | 8.5 (3.1) | 5.6 (0.5) |
| 1920 x 1080 at 67 %, an open meadow | 10.1 (4.3) | 8.4 (2.6) | 6.4 (0.6) |
| 2560 x 1440 at 67 %, a slope and the valley (cam1) | 11.8 (4.2) | 9.2 (1.3) |  |
| 2560 x 1440 at 67 %, in the wood (cam4) | 12.7 (5.0) | 10.8 (2.9) |  |
| 2560 x 1440 at 67 %, among near trees (cam6) | 14.4 (6.4) | 11.2 (3.0) |  |
| 2560 x 1440 at 67 %, an open meadow | 13.5 (4.8) | 12.0 (2.8) |  |
| 2560 x 1440 at 100 %, a slope and the valley (cam1) | 16.9 (4.4) | 15.9 (2.3) |  |
| 2560 x 1440 at 100 %, in the wood (cam4) | 17.9 (5.3) | 16.8 (3.3) |  |
| 2560 x 1440 at 100 %, among near trees (cam6) | 20.7 (7.2) | 18.9 (4.4) |  |
| 2560 x 1440 at 100 %, an open meadow | 20.0 (4.6) | 19.9 (3.4) |  |
| walking on the trail, 5 m/s | 10.8 (4.6) | 9.0 (2.8) | 8.7 (2.5) |
| flying low, 40 m/s | 9.3 (4.2) | 5.8 (0.9) | 5.9 (0.8) |
| the flight of the template | 7.5 (3.0) | 5.1 (0.6) | 5.2 (0.6) |

| Large World, 1920 x 1080 at 67 % | Cascades | Virtual | Virtual, nothing redrawn |
|---|---|---|---|
| standing | 8.9 (3.7) | 6.5 (1.4) | 5.7 (0.6) |
| walking, 5 m/s | 10.1 (4.0) | 9.6 (3.2) | 9.2 (3.0) |
| running, 15 m/s | 10.1 (4.2) | 9.7 (3.0) | 9.6 (3.6) |
| flying low, 40 m/s | 9.3 (4.2) | 6.5 (1.4) | 6.1 (1.0) |
| flying high, 120 m/s | 6.9 (2.8) | 4.8 (0.7) | 4.8 (0.7) |

| Landscape, 1920 x 1080 at 67 % | Cascades | Virtual |
|---|---|---|
| Medium, a slope and the valley (cam1) | 6.8 (1.9) | 6.1 (0.9) |
| Medium, in the wood (cam4) | 7.0 (2.2) | 6.7 (1.3) |
| Medium, among near trees (cam6) | 7.4 (2.4) | 7.4 (2.1) |
| Medium, an open meadow | 7.5 (2.1) | 7.1 (1.3) |
| High, a slope and the valley (cam1) | 8.9 (3.8) | 6.4 (1.2) |
| High, in the wood (cam4) | 9.6 (4.4) | 7.6 (2.1) |
| High, among near trees (cam6) | 10.1 (4.9) | 8.6 (3.1) |
| High, an open meadow | 9.9 (4.1) | 8.7 (2.6) |
| Ultra, a slope and the valley (cam1) | 9.5 (4.4) | 6.7 (1.6) |
| Ultra, in the wood (cam4) | 10.5 (5.5) | 8.5 (3.1) |
| Ultra, among near trees (cam6) | 10.8 (5.5) | 9.4 (3.8) |
| Ultra, an open meadow | 11.1 (5.2) | 10.2 (4.1) |

(At Low the sun has its cascades either way.) "Nothing redrawn" is `r.shadows.virtual_moving_texel 0`: the floor, with the
shadows of the plants standing still. What reads the shadow is in the whole frame: with the pages the lighting takes 0.1
to 0.2 ms more, the pass of the clouds as much, and at 2560 x 1440 without upscaling half a millisecond in all.

So, with upscaling: in the Landscape a tenth to a third less than with the cascades for the whole frame, in the Large World
half a millisecond less on foot and more than two standing or in flight. Without upscaling at 2560 x 1440 a tenth at
most: the filter runs on every pixel, and what is saved on the shadow maps goes into it. The least is where the screen
is all grass that sways.

**Compare with the same models.** Those converted since #194 keep more blades and leaves for the same error; the meadow with
the cascades takes 1.5 ms more with them. A project opened in the editor after an update is converted again, a copy of
it is not: for some hours the pages were measured on the new models and the cascades on the old ones.

**The first start** takes 0.6 s more in the Landscape: 24 shaders more to prepare. From the second on there is no difference.

**Video memory**, at High: the pages take 201 MB, what they are drawn into 105 and their records 6. The cascades have
some 150 MB of their own, the maps of the far ones among them. In the Landscape the card has 130 to 180 MB more
allocated with the pages, of 3.2 GB. With spot lights that cast there are 67 MB more, for four of them.

What the pages cost where little is on screen: the passes that mark, manage and resolve take 0.35 ms whether there is
something to draw or not, 0.45 at 2560 x 1440 without upscaling, and the filter runs on every pixel. Third Person, a floor
and some shapes: 2.7 ms of GPU against 2.5 with the cascades at 1920 x 1080 with upscaling, 6.2 against 5.5 at 2560 x 1440
without.

What made a difference among the trees, where the pages used to be no faster than the cascades (the numbers are of when each
was done, before the grass cast):

- **A square of pages for each cluster.** The hardware raster drew a cluster once for each of the fixed squares of 4 x 4
  pages it touched, 2.3 times on average for leaves near the camera, all of its vertices each time. With squares of
  32 x 32 pages once, and slower still: the triangles filled the pages around the drawn ones. A square that begins at
  the first drawn page of each cluster does neither.
- **The pages of a filter are looked up once**, before its samples, not as the samples come to them (deferred lighting
  at cam4: 0.45 to 0.30 ms).
- **A page is found with shifts**, not with divisions by a number the shader does not know: the height fog looks up pages
  all along its rays (0.83 to 0.68 ms at cam1).
- **What is turned away from the sun looks up no shadow**, in the lighting and in the pass of the clouds: there is no
  light to take from it.
- **What moves costs the same on a larger screen** (`MOVING_ROWS`). With the detail of the pixels cam6 took 28.4 ms at
  2560 x 1440 without upscaling, against 21.7 of the cascades.
- **The layers of the pool change state in one go**: left to each pass, the card stopped before every one of twelve
  (0.30 to 0.20 ms, at every frame).
- **A coarser shape for what moves, and one level less** (`r.shadows.virtual_moving_error` at 3, `moving_drawn`). Models
  converted since #194 keep more blades and leaves for the same error, and an open meadow drew 18.6 million triangles
  into the pages at every frame. The mean of four places went from 10.4 to 9.1 ms of GPU (11.4 with the cascades); the
  picture is 2.2 codes of 255 away from the one with exact shapes, that of the cascades 4.3.
- **Where each page is drawn is written down once** (`vsm_place_code`). Every texel divided twice by a number the shader
  does not know, and a triangle of a few texels asked for its page at every one of them: small triangles take 35 to 40 %
  less for it.

What was tried and does not help: the software raster for larger clusters (it costs more than the hardware saves); the
parameters of the lighting in a uniform (the thirty texels they are read from cost nothing: read twice, no pass takes
longer, at 2560 x 1440 either); a mask of the levels with something to draw for the culling of the instances. What is
left to try: the wide levels of what moves at every other frame; a depth buffer for the hardware raster in place of the
atomics (30 % of its time).

## Checked

Each next to the cascades, at the same moment:

| Where | What | |
|---|---|---|
| Landscape | three viewpoints on the ground, 300 to 1000 m from above | same shadows; from 400 m each tree has its own instead of a blot |
| Landscape | objects of Facet and of Bevy that move, stop, appear, go away, or go away while the camera turns or the shadows are off | nothing is left behind |
| Landscape | grass that casts, in a meadow and under the trees | same shadows, and no line where they end |
| Landscape | the terrain sculpted in the editor and undone; hidden, shown again, moved | the shadow is that of the ground as it is |
| Large World | walking, running, flying, cells that stream in | pages kept for 12 s of flight are the same as pages drawn anew |
| Third Person | the player and the walker (skins), platforms that move | as with the cascades |
| Third Person | a flag and a cut-out panel, of Facet and of Bevy, with graph materials | the shadow waves with the flag |
| Third Person | a spot light with shadows; a second sun | as with the cascades (it crashed before) |
| Third Person | three spot lights, of which one and then two are hidden and come back | as with the cascades (the others read the wrong map before) |
| Co-op | split screen, the players together and 25 m apart | both halves as with the cascades |
| Editor | the viewport: moving, creating, undoing, Play, low quality, no antialiasing | as with the cascades; a saved level has nothing of the pages in it |
| Editor | the window of an Actor, with a light of its own | has its shadow (it had none) |
| All four templates | the option on from the start, then off and on while they run, with the validation of the driver | no message that a build without the pages does not have |
| Landscape | packaged (`oxide package`), from its archive | runs, with the pages in use |
| Landscape | the option off, against a build without any of this | the same passes, times and pictures, nothing of the pages allocated |

## Missing

- What sways stands still in the shadows from some 50 m on, as it was when its page was drawn.
- A penumbra is as wide as the average height of what hides the sun makes it: where grass and leaves hide it together
  both have the same edge, as in the cascades.
- Without upscaling at 2560 x 1440 they save little (in an open meadow nothing), and a scene with almost nothing in it costs
  half a millisecond more than with the cascades: the filter runs on every pixel.
- Switched on in a running game, the shaders with light in them are compiled again: a moment without what they draw.
- Far from the origin (kilometres) the finest levels of Bevy's meshes lose precision: their vertex shaders work from
  the origin, not from the anchor.
- A second camera sees the shadows of another sun, or of its own cascades, as the first camera drew them.
- Cards other than the RTX 4080 were not tried.

## To look inside

In the editor, **Visualize > Virtual Shadow Map** (`virtual_shadows/visualize.rs`), with what the colours mean in a corner
of the view. From the command line `oxide editor viewport.view_mode mode=virtual_shadow.cache`, or `--oxide-view
virtual_shadow.cache` for a game:

| View | Id | Shows |
|---|---|---|
| Shadow Mask | `virtual_shadow.mask` | the shadow of the sun by itself, as the lighting reads it |
| Clipmap Level | `virtual_shadow.levels` | the level each pixel reads; white stripes where a wider one stands in |
| Virtual Pages | `virtual_shadow.pages` | a colour for each page, and their borders |
| Cached Pages | `virtual_shadow.cache` | green: kept; orange: drawn a moment ago; blue: kept, with what moves drawn over it at every frame; red: not ready, a wider page stands in |
| Physical Pages | `virtual_shadow.physical_pages` | the memory: every page there is, with what is in it as a relief; grey: kept, out of sight |

What to expect: standing still, all green and blue. Walking, orange where pages come into view. A turning sun, a square of
orange at a time. Orange everywhere at every frame: something says that it changes and does not.

- `r.shadows.virtual_stats 1`: in the log every two seconds, how many pages are asked for, kept, drawn, waiting, old, how
  much coarser the texels are for want of pages, and what the culling went through.
- Changing `r.shadows.virtual_moving_pages` and back draws every page anew: what the picture should be, next to what the
  kept pages make of it.
- The profiler has `virtual_shadows` with its parts: `pages`, `facet_virtual_shadows` (culling, small and large
  triangles), `resolve`.

## Mistakes worth remembering

- **Numbers of 24 bits through a depth come back whole, without rounding.** Adding a half before cutting them made every
  odd one the next: from 2^23 on a float has no halves. One level in two read the page beside its own, on one side of the
  world only. It showed as a house whose roof had the shadow of the house, and as a paler rectangle in a wood seen from
  600 m that was first put down to something else.
- **Code that never runs costs time in a shader.** The pages were compared for days with cascades that had the code of the
  pages next to them, and were slower for it than anybody's.
- **A page is wrong for as long as it is kept.** What was missing in one frame (a list that overflows, a shader not
  compiled yet, detail not streamed yet) used to pass unseen in the next; here it stays. Whatever can be late has to say
  when it has come.
