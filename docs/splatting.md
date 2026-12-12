# Gaussian splatting

Clouds of 3D Gaussians (3DGS captures, scans, generated scenes) drawn in the
level next to meshes, Facet geometry and particles. Part of Live phase 6
(`docs/live.md`): size, opacity, colour and a few deformations are
destinations of the patch binds.

## Choice: our own system in `oxide_render`, not `bevy_gaussian_splatting`

Evaluated `bevy_gaussian_splatting` 9.0.1 (2026-11-28, the release for Bevy
0.20) against a system of our own in WESL, as was done with `bevy_hanabi` for
the particles (`docs/vfx.md`).

| | `bevy_gaussian_splatting` 9.0.1 | Our system |
|---|---|---|
| Bevy 0.20.1 | yes (`^0.20.0`) | yes (same code as the renderer) |
| Formats | `.ply`, its own `.gcloud` / `.gc4d`; **no `.spz`** (unchecked in its README) | `.ply` (binary and ASCII, any SH degree) and `.spz` v1–3, imported to one runtime format |
| Sorting | GPU radix or CPU, **one sorted list per cloud**: clouds that cross each other blend in the wrong order | **one sort per view for every cloud together**: crossing clouds blend right |
| Depth with Bevy and Facet | `Transparent3d` phase, depth test | after the transparent pass, depth test against Bevy's depth, which Facet resolves into before that pass |
| Cameras | a `GaussianCamera` marker on every camera that draws splats, with a warm-up | every 3D camera draws them (editor viewport, Play, outputs, thumbnails) |
| Patina lighting | no | optional: each splat reads Patina's radiance cache |
| Live parameters | per-cloud settings, mostly fixed at load | size, opacity, tint, intensity, lighting and deformations, read every frame (binds) |
| Dependencies | ~11 000 lines plus `bevy_interleave`, `bevy_args`, `clap`, `gltf`, wasm crates, a direct `wgpu` dependency and Bevy features we do not enable (`bevy_winit`, x11) | ~2 000 lines of ours; `flate2` and `half`, both already in the lockfile |

It does a lot more than we need (4D Gaussians, its own compression, wasm),
but none of what is particular to us: `.spz`, a global sort so the clouds of
a show blend right, Patina, the cameras the editor and the outputs create on
their own. Wrapping it would mean patching its camera and sorting code on
every Bevy release. The source was read (not built) from the crate archive;
the comparison holds for 9.0.1.

## Use

- **Import**: drop a `.ply` or `.spz` in `Content`. The import turns it into
  `<file>.oxsplat` (positions in float, rotation, scale and colour in half
  floats, spherical harmonics in bytes, Morton order). Import Settings, per
  asset: the up axis of the source, converted to Z up (Auto: Y down for `.ply`, the axes 3DGS
  training writes; Y up for `.spz`) and how many bands of spherical
  harmonics to keep (all, 2, 1, colour only).
- **In the level**: drag the asset into the viewport, *Add to Level* in the
  Content Browser menu (*Place in Level* in the asset document), *Add › Gaussian Splat* (then
  choose the file in Details), or `oxide editor content.spawn
  path=splats/flowers.spz`. The Content Browser has a *Splats* filter and
  draws thumbnails.
- **In code**: `GaussianSplat { splat: "splats/flowers.spz".into(), ..default() }`
  on an entity with `Transform`.
- **Control API**: `splat.list` (the splats of the level: file, load state,
  splat count, SH degree, bounds), `content.settings path=… axes=y_up
  max_sh_degree=1`, `entity.create kind=gaussian_splat`.

## The component

`GaussianSplat` (saved with the level, edited in Details):

| Field | What it does |
|---|---|
| `splat` | the source file in Content (`.ply` or `.spz`) |
| `size` | scale of every Gaussian, not of the cloud (the `Transform` scales the cloud) |
| `opacity` | multiplies every splat's opacity |
| `tint`, `intensity` | multiply the colour (HDR: intensity above 1 glows with bloom) |
| `lighting` | 0: the captured colour, as trained; 1: lit by Patina's radiance cache, where it has probes |
| `sh_degree` | spherical harmonic bands used when drawing (0–3, up to what was imported) |
| `deform.noise`, `noise_frequency`, `noise_speed` | moves the splats along a smooth animated field (metres) |
| `deform.explode` | pushes the splats away from the centre (metres) |
| `deform.twist` | turns the splats around the local Z axis, more the higher they are (radians per metre) |
| `deform.dissolve` | 0–1: hides a stable random share of the splats |

Every field is a bind destination: `bind Entity("Flowers").GaussianSplat.size
<- 0.6 + kick * 0.8`.

## Rendering

All in `oxide_render::splat` (`render.rs`, `splat.wesl`), per view:

1. **Project** (compute, one dispatch per cloud): deformation, culling
   (behind the camera, outside the screen, too faint or too small), the 2D
   covariance of the Gaussian (EWA, with the usual 0.3 px low-pass), the
   colour from the spherical harmonics toward the camera, the optional
   Patina light; the visible splats are appended to one list with a 16-bit
   key of their log depth.
2. **Sort** (compute): counting sort on the key, for all the clouds of the
   view together. One scan workgroup; the scatter dispatch is indirect.
3. **Draw**: one instanced draw of quads for the whole view, back to front,
   premultiplied alpha, depth test against the scene (no depth write), after
   Bevy's transparent pass.

Clouds are culled on the CPU by their bounds before step 1. The editor frames,
picks and outlines a cloud by the box of its bulk (the 2nd–98th percentile of
the splat centres), so stray floaters far away do not make the box huge.

The GPU timings are the profiler spans `splat_project`, `splat_sort` and
`splat_draw` (`oxide editor profiler.snapshot`).

`cargo run -p oxide_render --release --example splat_demo -- <file.ply|file.spz>`
shows a cloud with a Facet sphere crossing it; `--measure 1920x1080` prints
the average GPU time of the three passes, `--screenshot <png>` saves a frame,
and the component's fields have flags of their own (`--explode`, `--twist`,
`--noise`, `--dissolve`, `--lighting`, `--size`). The costs measured are in
`docs/live.md`, "Phase 6 decisions: Gaussian splatting".

## Limits

- 16-bit depth keys (30 octaves of depth from the near plane): two splats
  within about 0.03 % of each other's depth may swap order. A second sort
  pass would fix it if it shows.
- Splats are not in the depth buffer: no shadows from or onto them, no
  depth of field or SSAO on them, fog applies to the scene behind only.
- Patina lights a splat only where the radiance cache has probes (near
  visible opaque surfaces); elsewhere the captured colour stays.
- One cloud draws at most what fits a storage buffer binding of the GPU
  (about 4M splats at 128 MiB bindings, 16M at 512 MiB); bigger clouds are
  cut, with a warning.
- No compressed PLY (the "chunk" format of SuperSplat) and no `.splat`
  files: convert them to `.ply` or `.spz` first.
