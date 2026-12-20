# Forest pack converters

The plants, rocks and dead wood of the Landscape template
(`templates/landscape/Content/foliage`) are converted from the forest content
pack of the `vk_forest_ray_tracing` sample
(<https://github.com/nvpro-samples/vk_forest_ray_tracing>, MIT, with CC0 parts
from Poly Haven). These scripts are how: run them again to change a model, or
to convert another plant of the pack. The pack itself is not in this repository.

```powershell
python trees.py   <pack folder> <output folder> [pine maple young_tree]
```

```powershell
python scatter.py <pack folder> <output folder> [grass fern shrub ...]
```

They need Python 3 with `numpy` and `Pillow`, and Blender (only to collapse
edges: `blender_decimate.py` runs inside it; its path is `BLENDER` in
`forest.py`). Simplified pieces are kept in `cache/` next to the scripts.

What they do, and why:

- **Trees** (`trees.py`) are described as a trunk, a few twig meshes and
  thousands of places where a twig goes. Every leaf is simplified on its own
  (never merged with its neighbours); the needles of the pine stay needles, one
  tapered triangle each: a share of them, wider and a little longer, because a
  model with all 1.7 million would not fit the template.
- **Ground cover and rocks** (`scatter.py`) come from the pack's glTF files; the
  meadow is a square metre composed from the fine tufts of one of its patches
  (`compose_tile`): every blade becomes a strip of its own vertices, and each
  tuft is copied many times at random places, sizes and turns. The broad-leaved
  tufts of the patch are left out: with them a meadow reads as weeds. The
  texture is used almost without colour, for the veins and the shading of a
  blade; every tuft takes its own tone from the vertex colors (fresh green,
  olive, straw, dry), in linear values chosen so that the albedo is that of
  real grass. A meadow of one green is a golf course.
- **Occlusion per vertex**: the leaf area of a plant is poured into a grid and
  every vertex looks at the sky through it (`forest.sky_visibility`). The result
  is the alpha of the vertex colors, which Facet reads as ambient occlusion
  (`docs/facet.md`): the inside of a crown and the foot of a tuft are darker.
- **Normals**: leaves lean away from the middle of the crown, and ground cover
  a little upwards, so a tree is lit as one rounded body and a meadow takes the
  light of the sky.
- **Leaves are matt** (roughness 0.86 and up): from where one looks at a tree
  every pixel is another leaf at another angle, and glossy ones mirror the sky
  as a grey sparkle all over a crown in the shade. Every twig also has its own
  tone, a little lighter or darker and towards yellow or blue-green.
- Embedded pictures are PNG at 1024 px: the engine reads the pictures inside a
  model with Bevy's glTF loader, which is built without JPEG.

The pack has no flowers: `flowers.py` generates two small ones (`python flowers.py
<output folder>`), a handful of stems with a head of petals, coloured by vertex.

`ground.py <pack zip> <output folder>` converts a ground layer of the pack (the scree
of the template) to the four pictures a terrain layer reads.

Coarser levels are not made here: Facet builds them at import, and keeps the
area of loose pieces while it does (`docs/facet.md`, "Loose pieces").
