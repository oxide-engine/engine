# Virtual textures

A virtual texture is larger than the memory it takes: it is cut into pages of 128 texels, and
only the pages that are seen, at the resolution they are seen at, are on the GPU. Oxide has
two kinds of them:

| | what the pages are | who makes them |
|---|---|---|
| **Runtime Virtual Texture** (RVT) | the look of the ground: the layers of a landscape with the decals and the roads on them | the GPU, when a page is first seen or when the ground changes |
| **Streaming Virtual Texture** (SVT) | the tiles of a very large texture | the import, which cuts them; the game reads the ones it needs from the disk |

Both live in `oxide_render::virtual_texture` and share the page table with its budget
(`cache.rs`) and the requests that come back from the GPU without blocking it
(`requests.rs`).

- A page has a border of 4 texels, so the bilinear and the anisotropic filter (up to 8× for the
  textures, 4× for the ground) never read its neighbour in the atlas. Two levels are blended, as
  in an ordinary texture.
- The shaders write down the page each pixel would like, on a pixel out of 64 that changes at
  every frame. The list is read a few frames later.
- A page that is not there yet is seen through the coarser one behind it: blur for a few
  frames, never a hole. When it comes it appears in 8 frames, so nothing pops.
- What is farthest from the resolution it is wanted at comes first: after a jump of the camera
  the whole picture gets sharp together.
- When the atlas is full the pages nobody asked for since the longest time go first. When what
  is in view does not fit, everything gives up a part of a level, evenly, and gets it back
  when there is room.

## Runtime Virtual Texture: the ground

The pixels of a landscape mix up to eight layers, with their textures, their height blend and
their noise. With its RVT a landscape draws that mix **once**, in the pages around the camera,
and then reads three textures. Where a page is not there yet, or a steep rock is so near that
its texels are wider than a pixel, the pixel mixes the layers as before: the ground is never
blurred by its pages. What is drawn in the pages is seen by everybody who reads the
ground: a rock that blends with it takes the colour of the path it stands on.

**Setup.** Landscape panel, *Manage*, **Runtime Virtual Texture**: it is on in new landscapes.

| setting | |
|---|---|
| Enabled | the landscape reads its look from the pages |
| Texel Size | how fine the finest page is. Nearer than that the pixels go back to the layers, which are sharper |
| Memory | video memory of the pages. *Auto* is `r.terrain.virtual_texture_mib`, which follows the quality |
| Only A Part | the pages cover a rectangle of the landscape instead of all of it |

The panel says why when a landscape does not use its pages. The usual reason is a layer whose
material changes by itself, with the time or with where the camera is: its look cannot be kept.
The wetness and the snow of the weather are not in the pages: they come over them, in every
frame.

**What draws in the pages**, over the layers, in the order each one says:

- **Ground Decal** (*Add → Ground Decal*): a `Decal` of the kind *Ground*. It follows the shape
  of the ground and costs nothing once it is drawn, however many there are.
- **Landscape Path** (*Add → Landscape Path*): a `LandscapeSpline` along a spline, with textures
  or a material of its own, a width at each point, ragged or clean borders.
- **Draw In Virtual Texture**, a component of any mesh: seen from above, it is drawn in the
  ground too.
- The **Runtime Virtual Texture Output** node of a material says what goes in the pages when it
  must not be what the material shows elsewhere.

They need the pages: with *Enabled* off, and outside the rectangle of *Only A Part*, there are
no ground decals and no paths.

**What reads the pages:**

- the landscape;
- the plants and the rocks with a **Ground Blend**, and what stands on a layer with a
  Displacement;
- materials, with the nodes **Runtime Virtual Texture Sample** (colour, normal, roughness,
  occlusion, metallic, height of the ground under a point) and **Blend with Ground** (the
  ready-made mix: how high it goes, how soft it is).

**Changes.** Sculpting, painting, moving a decal or a path, changing a layer: only the pages
under the change are drawn again, a few per frame, and the old ones stay until then.

**What it is made of.** Colour and metallic in BC7 sRGB, normal and height detail in BC5,
roughness and occlusion in BC7; the GPU compresses each page right after drawing it
(`compress.wesl`). `r.terrain.virtual_texture_compression 0` keeps the pages as they are drawn,
for comparison.

**Decisions.** One set of pages for each landscape, for the camera of the game: what covers a
part of it is a rectangle of the same pages, not another texture. Patina does not read them:
its surface cache keeps the colour of the ground at 1–2 texels per metre, which it takes from
the layers once, and the pages exist only around the camera.

## Streaming Virtual Textures

An ordinary texture of the models keeps on the GPU the mips that are seen
([texture streaming](rendering.md#texture-streaming)), whole: a wall of 8192 texels looked at
from near takes 85 MB even if a hundredth of it is in view. A virtual one keeps the tiles that
are seen, whatever its size.

**Which textures.** *Virtual Texture* in the Import Settings of a texture (and in the Import
dialog): *Auto*, *On*, *Off*. With *Auto* a texture is virtual when a model or a graph material
uses it and it has at least the pixels of a square whose side is **Virtual Texture Size** in the
Project Settings (8192; `[import] virtual_texture_size` in the project file, 0 for never).

```powershell
oxide editor content.settings path="textures/wall.png" virtual_texture=true
```

**UDIM.** Pictures named `skin.1001.png`, `skin.1002.png`, `skin.1011.png`… in the same folder
are one virtual texture, called as the first one: who uses `skin.1001.png` gets the whole set.
The pictures may be missing, but all of them have the same size.

**Files.** The import compresses the texture as usual, then cuts the levels above 512 texels
into tiles, block by block: a tile has the same bytes as the ordinary texture would have. The
`.ktx2` keeps the small levels; the tiles are next to it, in a `.vt` (`texture_files::tiles`),
each compressed on its own and read alone, from the blob in the project or from the entry of
the `.oxpak`.

**Who reads the tiles:**

- the materials of the models: Facet, and the ordinary meshes;
- the graph materials, for the textures they sample with *Texture Sample*, *Normal Map* and
  the two *Triplanar*.

A material may mix virtual and ordinary textures. Whoever does something else with a texture
(a parallax, a World Position Offset, the UI, a decal, a layer of a landscape, a script) gets it
**whole**, at its full resolution, with the memory it takes. Patina and the ray tracing read
the small levels.

**The memory** is `r.vt.pool_mib` for all of them together (it follows the quality of the
textures): an atlas for colours and data in BC7, one for normals in BC5, that grow only as much
as the textures in the level need.

## Seeing what happens

- View modes, group **Virtual Texture**: *Pages* (a colour for each page or tile, with its
  border), *Levels* (a colour for each level), *Missing* (green where the picture is as sharp
  as it should be, red where a page is on its way or does not fit).
- **Profiler**, *Virtual Textures*: for each atlas its memory, the pages in use, the ones that
  are wanted and missing, the ones drawn or copied in the last frame, and by how many levels
  the picture is coarser because the memory is not enough.
- `r.vt.list` in the console: the same figures, and the largest streaming virtual textures.

```powershell
oxide editor viewport.view_mode mode=virtual_texture.pages
oxide editor game.brp method=oxide.command.run params='{"line": "r.vt.list"}'
```

| cvar | |
|---|---|
| `r.vt.pool_mib` | memory of the tiles of the streaming virtual textures |
| `r.vt.upload_tiles` | tiles copied to the GPU in a frame at most |
| `r.terrain.virtual_texture` | 0: no landscape reads its pages, for comparison |
| `r.terrain.virtual_texture_mib` | memory of the pages of a landscape that does not say |
| `r.terrain.virtual_texture_pages` | pages of the ground drawn in a frame at most |
| `r.terrain.virtual_texture_compression` | 0: the pages of the ground are not compressed |

## Measurements

RTX 4080, 2560×1440, quality High, one run after the other, with no compilation running. Two
numbers are two runs: their distance is the noise.

**The ground of the Landscape template**, before (the pixels mix the layers) and now (they read
the pages). *Terrain* is the pass that writes the ground, in milliseconds of the GPU:

| where | terrain, before | terrain, now | whole frame, before | whole frame, now |
|---|---|---|---|---|
| lake | 1.37 / 1.37 | 0.64 / 0.67 | 10.26 / 10.43 | 9.71 / 9.78 |
| wood | 1.41 / 1.47 | 0.73 / 0.77 | 10.01 / 10.24 | 9.58 / 9.68 |
| cliff | 1.58 / 1.83 | 0.90 / 1.00 | 9.61 / 10.05 | 9.08 / 9.26 |
| top, the whole valley in view | 3.82 / 3.86 | 1.43 / 1.46 | 8.14 / 8.23 | 5.59 / 5.62 |
| foot, among the trees | 0.43 / 0.42 | 0.31 / 0.30 | 10.80 / 11.34 | 11.23 / 11.32 |
| flying over the lake | – | – | 11.03 / 11.20 | 10.88 / 10.95 |
| flying over the wood | – | – | 10.02 / 10.29 | 9.65 / 9.68 |
| flying along the cliff | – | – | 8.97 / 9.10 | 8.91 / 9.26 |

The gain is where a lot of ground is in view. Where plants cover it, very near a steep rock (the
pixels mix the layers as before) and in flight (new pages come into view all the time) the frame
takes about the same time as before. Drawing the pages takes up to 0.13 ms, compressing them up to
0.05, writing down the requests 0.02. The pages take 156 MiB of video memory (2925 of them).

**Compressed pages or not**, with the same 160 MiB: 2925 pages against 1125. Without
compression the ground is 1 to 1.5 levels coarser than it should be; with it, half a level at
most, and nothing at all with 256 MiB (`r.terrain.virtual_texture_mib`, what *Ultra* has). The
time of the frame is the same within the noise.

**Streaming virtual textures.** Sponza with its 4K textures, all of them virtual (*Virtual
Texture Size* 4096), against whole mips:

| | whole | virtual |
|---|---|---|
| textures in video memory | 1541 MiB | 283 MiB (29 of small levels, 254 of tiles) |
| video memory of the game | 2915 / 2920 MiB | 1658 / 1662 MiB |
| time of the GPU, six places | 6.3–9.3 ms | 6.2–8.5 ms |
| time of the frame, six places | 6.7–9.7 ms | 6.6–8.9 ms |
| loading of the level | 0.54 s | 0.54 s |

A room with 18 textures of 8192 texels, 1727 MiB if they were whole, runs in 254 MiB of tiles
with nothing missing, and in 16 MiB (`r.vt.pool_mib 16`) with a picture that is hard to tell
from the other. Right after a jump of the camera the picture is a little blurred. The same room
from an `.oxpak` behaves in the same way.
