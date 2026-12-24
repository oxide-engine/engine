# Shader Complexity

The viewport's **Visualize › Optimization › Shader Complexity** (Alt+8), like Unreal's Optimization Viewmodes: every pixel is
coloured by the estimated cost of the shaders that draw it, green (cheap) to yellow, red, pink and white (very expensive).
Translucent surfaces add their cost to what is behind them, so layers of glass, water or smoke show as overdraw.

![Shader Complexity on the Showcase template](shader-complexity/showcase.png)

## What the number is

wgpu gives no instruction counts of the compiled shaders, so the cost is **an estimate**: stable, comparable between materials,
not a measure of the GPU. It is counted on the compiled shader (`crates/oxide_render/src/shader_cost.rs`):

- naga (the WGSL parser of wgpu) reads the shader, and every operation of the fragment shader gets a weight: 1 for arithmetic,
  2 to 8 for square roots, transcendental functions and `pow`, 16 for a matrix inverse;
- a **texture sample weighs 8** and is also counted apart;
- calls count the body of the function; **loops count their body as many times as their bound** (`i < 16`, the upper end of a
  `clamp`, a constant argument of the call). An unknown bound (a parameter of the material) counts as 16 iterations: a Parallax
  Occlusion node with Max Steps 32 counts 32 samples, one whose steps come from a parameter counts 16;
- a branch counts its costlier side;
- every material pays its shading on top: Bevy's lighting for lit materials (150 instructions and 4 samples), almost nothing for
  unlit ones; blending adds a little.

**Graph materials** are measured on their generated WGSL, so the number follows the graph exactly: a node that is not
connected costs nothing, a static switch that turns a branch off removes its cost. **`StandardMaterial`** (glTF materials, code)
has a base cost that grows with the features it uses, with the same weights: each texture, the normal map, clearcoat,
anisotropy, transmission (screen-space refraction is expensive), the parallax layers of a depth map. Custom WESL materials
(`ShaderMaterial`) count as their base material, terrains as their layers.

The scale ends at **800**: that is white. A plain lit material is around 190 (dark green), a triplanar rock with normals
around 430 (yellow), fractal noise in loops goes above 1000.

| Example | Cost | Instructions | Samples |
|---|---|---|---|
| Lit graph with constant inputs | 187 | 155 | 4 |
| `stone.oxmat` (triplanar colour and normal) | 432 | 352 | 10 |
| `foliage.oxmat` | 587 | 555 | 4 |
| `water.oxmat` | 645 | 613 | 4 |
| `lava.oxmat` (fractal noise) | 1071 | 1039 | 4 |

## Where the numbers are

- **Viewport**: Visualize › Optimization › Shader Complexity, or Alt+8. The legend at the bottom left shows the scale.
- **Materia Editor and instance editor**: under the preview, *Shader cost: N (instructions, texture samples)* with the colour
  of the scale. It is the variant the game compiled (static switches of an instance included).
- **CLI**: `oxide material check <file>` prints `cost: …`; with `--json` there is a `cost` object (`total`, `instructions`,
  `texture_samples`, `scale`, `fraction`).
- **Control API**: `viewport.shader_complexity` (`{ "limit"?: n }`) lists the materials of the meshes in view, the most
  expensive first, so an agent can find what to optimise without reading the image:

```powershell
oxide editor viewport.shader_complexity limit=5
```

```json
{ "scale": 800, "texture_sample_weight": 8, "materials": [
  { "path": "materials/glass.oxmat", "name": "glass", "kind": "graph", "cost": 236, "instructions": 204,
    "texture_samples": 4, "fraction": 0.29, "coverage": "translucent", "meshes": 2, "facet": false, "entities": [4294966010, …] } ] }
```

`viewport.view_mode mode=optimization.shader_complexity` turns the view on; `editor.screenshot` shows it with the legend. The
game's BRP method is `oxide.view.shader_complexity`.

## How it is drawn

`crates/oxide_render/src/shader_complexity/`:

1. `MaterialCosts` keeps the cost of every material asset of the types that have an estimate (`ShaderComplexityAppExt::
   shader_complexity_cost`: `StandardMaterial`, graphs, `ShaderMaterial`, terrain). While the view is on, a
   `ComplexityMaterial` per cost (shared by equal costs) writes the cost into the red channel of the view: opaque, or additive
   for translucent materials. Opaque surfaces also write into green how much they face the camera, which darkens the colour
   a little at grazing angles, so shapes of equal cost stay readable. The terrain writes the same itself (`TERRAIN_COST` in
   `terrain.wesl`): the shape of its chunks is made by its own vertex shader.
2. The swap happens **only in the render world** (`RenderMaterialInstances`, right after Bevy extracts the materials): the level
   keeps its materials, so saving while in the view saves the real ones. Turning the view on or off touches every `Mesh3d`, so
   Bevy extracts and specializes the meshes again.
3. Facet draws its meshes with the cost of their material from the visibility buffer (`FacetDebugView::ShaderComplexity`, the
   cost is in the per-material buffer of the raster).
4. The atmosphere is not drawn for the view (its aerial perspective would tint the geometry); the pixels without geometry are
   cleared before the translucent pass; after it the costs are copied aside; after tonemapping they become the colours of the
   scale (`shader_complexity.wesl`, the same stops as `shader_cost::cost_color`, which the legend and the editor use).
5. Patina does not capture its surface cache while the view is on, and recaptures first the cards that were in flight when it
   came on.

Not measured: particles, Gaussian splats and the editor grid (drawn after the copy, or not materials). Decals and the Live
projectors' light volumes stay as they are (`skip_shader_complexity`). Masked materials show their whole triangles (the mask
is not applied in the view). Material types with no estimate get the cost of a plain lit material.

## Checks

On the Showcase template (Facet level and Patina level), started the normal way (Project Browser):

| Test | Result |
|---|---|
| Patina level: lava graph above the scale (pink), three glass panes add up (orange, pink, white), sky black, legend | ok |
| Facet level: the 83 boulders drawn by Facet coloured by their material's cost, with shading | ok |
| `viewport.shader_complexity`: lava 1073 (graph), glass 191 (translucent, 3 meshes), Facet `Material0/std` 188 (83 meshes) | ok |
| Back to Lit: the real materials, the sky and Patina come back | ok |
| Materia Editor: "Shader cost" line with the colour of the scale; `oxide material check` prints the cost | ok |
| Tests: `oxide_render` (249), `oxide_protocol`, `oxide_runtime` material, editor scrollbars, `oxide_devloop` templates | ok |

![Shader Complexity on Facet geometry](shader-complexity/facet.png)
