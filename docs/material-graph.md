# Material graphs

A material is drawn as a graph of nodes. The editor of materials, the **Materia Editor**, saves it in an `.oxmat` file, and the game compiles it into a WESL shader and hooks it into the `StandardMaterial` passes. The graph exists only for materials: gameplay stays code.

| File | What it is |
|---|---|
| `.oxmat` | a material: nodes, links, comments, settings |
| `.oxmatfn` | a material function: a reusable sub-graph with inputs and outputs |
| `.oxmatinst` | an instance: a parent (`.oxmat` or another instance) plus the parameters that change |

All of them are RON, so they are versionable and readable. The graph itself is the crate `oxide_material`, with no Bevy and no C libraries, so it runs in a browser too; what draws it is in `crates/oxide_render/src/material_graph`:

| Part | File | Bevy |
|---|---|---|
| Pin types, values, conversions | `oxide_material`: `types.rs` | no |
| Model and format, version, migration | `graph.rs` | no |
| Node library | `nodes.rs`, `wgsl_lib.rs` | no |
| Validation and code generation | `codegen.rs`, `wesl.rs` | no |
| Instances | `instance.rs` | no |
| Textures used by a graph (for the import) | `usage.rs` | no |
| Template examples | `examples.rs` | no |
| Asset, `GraphMaterial` component, Bevy material | `oxide_render`: `runtime.rs` | yes |
| Preview for the editor, and its requests | `preview.rs`, `preview_desk.rs` | yes |
| The graph materials without the rest of the renderer | `studio.rs` | yes |

The game, the import, the CLI and the editor all use `oxide_material`; inside the renderer its name is `material_graph::core`.

## Using it

1. In the Content Browser: **Create** opens the choice of what to create (a material, a function or an instance), with name and folder. Then its document opens (a tab next to the scene). For an instance, you can also right-click the material and choose **Create Material Instance**.
2. In the graph: right-click on empty space (or Tab) opens the node search. Drag a wire from one pin to another. If you drop it in empty space, the search shows only the nodes compatible with that type and connects the one you pick. A texture dragged from the Content Browser onto the graph becomes a **Texture Sample** reading it, where you drop it (a material function becomes a call to it; anything else is refused with a message).
3. Assign the material to a mesh by dragging it from the Content Browser onto the viewport (onto the mesh under the cursor) or onto the **Material** row of the Details panel, or use **Apply to Selection** in the document toolbar.
   A model placed in the level (an `AssetInstance`) has **material slots** instead, one per glTF material (`GltfMaterialName`, or the label of the handle): the Details panel shows a **Materials** section, and a drop on the model in the viewport goes to the slot of the mesh under the cursor. The choice is the `ModelMaterials` component on the instance (saved with the level: the meshes of a glTF are not), which `apply_model_materials` turns into `GraphMaterial` on the meshes. Removing a graph material gives the mesh back the material it had (`OriginalMaterial`). A slot with no material chosen shows the material imported with the model, as "*Name* (imported)" with its base color (and a texture mark when a texture paints it), since that is what the meshes show; a slot with a chosen material has the yellow arrow **Reset to the imported material**.
4. **Save** (Ctrl+S) writes the file: the import copies it and the game hot-reloads it. With **Live** on, the meshes in the scene follow your changes even before you save.

From game code:

```rust
use oxide_runtime::renderer::material_graph::GraphMaterial;

commands.spawn((Name::new("Rock"), Shape::Sphere { radius: 0.5 }, GraphMaterial::new("materials/stone.oxmat")));

// A parameter changed at runtime, for this entity only:
fn glow(mut materials: Query<&mut GraphMaterial>) {
    for mut material in &mut materials {
        material.set("Intensity", Vec4::splat(12.0));
    }
}
```

`GraphMaterial` is a data component and is saved in the scene. `material` is the Content path of an `.oxmat` or an `.oxmatinst`. `parameters` and `textures` are overrides for that entity alone (on top of those of the instance). When the component is removed, the mesh goes back to a default `StandardMaterial`.

## The format

```ron
(
    version: 1,
    kind: Material,
    settings: (blend: Opaque, shading: Lit, two_sided: false, opacity_mask_threshold: 0.333, max_wpo_displacement: 0.5,
               displacement_magnitude: 0.1, displacement_center: 0.5, tessellation_edge: 0.05),
    nodes: [
        (id: 1, kind: "material_output", pos: (0.0, 0.0), inputs: {"roughness": Float(0.8)}),
        (id: 2, kind: "color_parameter", pos: (-300.0, 20.0), props: {"name": Text("Tint"), "default": Color((0.2, 0.4, 0.6, 1.0))}),
    ],
    links: [(from: (node: 2, pin: "rgb"), to: (node: 1, pin: "base_color"))],
    comments: [(id: 3, title: "Base", pos: (-340.0, -20.0), size: (300.0, 200.0), color: (0.25, 0.35, 0.5))],
    next_id: 4,
)
```

- **Nodes**: `kind` is the name in the library. `props` are the properties (parameter name, mask, mode). `inputs` are the values of unconnected pins, when different from the default. `note` is a text above the node.
- **Links**: from an output to an input. An input has only one link.
- **Comments**: boxes with a title. Dragging the title moves the nodes they contain.
- **Exposed parameters**: parameter nodes declare them. Two nodes with the same name are the same parameter (they must have the same type).
- **Version**: `version` is the version of the format. A file newer than the editor is rejected with a message. An older one is brought to the current version by `graph::migrate`, which renames nodes and pins according to two tables (`RENAMED_KINDS`, `RENAMED_PINS`). Today the format is at 1 and the tables are empty: when a node changes name, `FORMAT_VERSION` goes up and a row is added. New fields with a default do not require a new version.

### Types and conversions

Pin types: `Float`, `Vector 2`, `Vector 3`, `Vector 4`, `Color` (linear RGBA), `Bool`, `Texture 2D`, `Sampler`.

| From → to | What happens |
|---|---|
| scalar → vector or color | repeated on all components |
| vector → shorter vector, or scalar | the first components (an implicit swizzle) |
| `Vector 3` → `Vector 4` / `Color` | alpha 1 |
| `Vector 4` ↔ `Color` | the same value |
| `Bool` ↔ number | 1 or 0; true above 0.5 |
| `Vector 2` → `Vector 3` or more | **error**: an Append node is needed |
| texture, sampler | only towards pins of the same type |

Many math nodes have *dynamic* pins: they work in the widest type among their inputs (a scalar added to a `Vector 3` gives a `Vector 3`).

### Validation

`core::validate` checks the whole graph, including nodes not connected to the output, and reports every problem **on the node (and pin) that causes it**:

- cycles: the error appears on all the nodes of the cycle;
- incompatible types, on the receiving node;
- required pins that are not connected;
- links to nodes or pins that no longer exist;
- parameters with the same name and different types;
- nodes that use per-pixel data (Screen Position, Scene Depth, Triplanar, Parallax, Parallax Occlusion, Normal From Height) in the World Position Offset or Displacement branch, which run in the vertex shader;
- missing or duplicate Material Output; function inputs and outputs in a material, and the reverse;
- too many textures (8) or too many parameters (64).

The editor already refuses, at the source, links that would create a cycle or an incompatible type, and says why.

## Code generation

`core::compile` starts from the Material Output pins and follows the links upwards:

- **Dead code**: a node enters the shader only if something reads one of its outputs. Unconnected nodes cost nothing, not even their parameters and textures.
- **Static switches**: Static Switch Parameter evaluates only one branch. The other one does not enter the shader. An instance that changes it has its own variant.
- **Material functions**: they are expanded in place. Errors inside a function appear on the node that calls it.
- **Three functions**: `oxmat_surface` (all the surface properties), `oxmat_opacity` (opacity or mask only, for the depth prepass and the shadows) and `oxmat_wpo` (World Position Offset plus Displacement, in the vertex shader). With Displacement there are two more: `oxmat_height` (the Displacement pin per pixel) and `oxmat_displaced`, which gives `oxmat_surface` the normal of the displaced surface (see "Displacement").
- **Cache**: the shader is identified by the hash of the WESL. Parameter defaults live in the uniform, not in the code. Two materials that differ only in their values, and all the instances of a material, use the same `Shader` and the same pipeline. Changing a value only rewrites the uniform.
- **In the editor** (the game runs inside it) every number written in the graph goes into the uniform too: constants, the values of unconnected inputs and their defaults, the pins of Material Output, the arguments of a function call. Writing a value for the first time, or Reset to Default, does not change the code, so the master material reacts like an instance (up to 120 such values; beyond them the values stay in the code). The built game keeps them as literals.
- **New shader, old image**: when the code does change (a new node or link), Bevy needs a few seconds to compile the pipelines and would not draw the mesh meanwhile. The mesh keeps its previous shader until the new one is ready: a hidden twin of the mesh with the new material makes Bevy compile it, then the two swap. A mesh out of view swaps after a second, and after 30 seconds the swap happens anyway. Facet meshes swap at once.
- **Errors**: graph errors arrive with the node. If the generated WESL does not compile in Bevy (it should not happen: every node is tested with naga), the game notices it from the pipeline, shows the magenta error material and reports the compiler message in the log and in the Problems panel.

You can read the WESL of a material with `oxide material wesl <file>` (`--body` for the graph WGSL only).

### Hooking into Bevy

The material is an `ExtendedMaterial<StandardMaterial, GraphShader>`. The generated module replaces the `StandardMaterial` shader in every pass:

| Pass | What the graph shader does |
|---|---|
| forward | fills the `PbrInput`, then Bevy lighting and post-processing |
| deferred G-buffer | `deferred_output`: from there on, deferred lighting and **Patina** apply |
| normal and motion vector prepass | graph normal, motion vector |
| depth and **shadows** | discards the pixels below the mask (Masked materials) |
| vertex of all passes | only with World Position Offset or Displacement: Bevy's vertex plus the offset. With Displacement the depth-only prepass and the shadows read the vertex normal too (Bevy leaves it out there) |

So the rendering settings (`RenderSettings`), the deferred path, the shadows and TAA all apply. With World Position Offset, the motion vectors follow the object but not the animation of the displacement (the position of the previous frame receives the same offset).

Blend, shading and two-sided become fields of the base material: `Opaque`, `Masked` (`AlphaMode::Mask` with the threshold), `Translucent` (`Blend`), `Additive` (`Add`); `Unlit`; `double_sided` without culling.

Bindings of the material group: the parameter uniform (110, 128 `vec4` slots), eight textures (111–118) and two shared samplers (120 repeated, 122 clamped to the edge). There are two samplers and not one per texture, to stay under the per-stage sampler limit, which `StandardMaterial` and the view already use up for the most part.

## Instances

```ron
(version: 1, parent: "materials/stone.oxmat", overrides: {"Tint": Color((0.5, 0.72, 0.38, 1.0)), "Roughness": Float(0.95)})
```

An instance uses the shader of its parent and changes only uniforms and textures. The parent can be another instance: the closest override wins. The instance editor lists the parameters of the graph at the top of the chain, each with an **override** checkbox. Without the check, you see the inherited value. The yellow Reset to Default arrow on an overridden parameter removes the override. Static switches (⚑) give the instance its own variant of the shader.

## Node library

101 nodes. `oxide material nodes` gives the complete list, with pins and properties (`--json` for agents, `--markdown` for this table).

### Constants

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Constant | `constant` |  | out | A scalar value. |
| Constant 2 | `constant2` |  | out | A two-component vector. |
| Constant 3 | `constant3` |  | out | A three-component vector. |
| Constant 4 | `constant4` |  | out | A four-component vector. |
| Color | `color` |  | rgba, rgb, a | A constant color (linear RGBA). |
| Bool | `bool_constant` |  | out | A constant true/false. |
| Texture Object | `texture_object` |  | texture | A texture of the Content, to feed samplers and material functions. |
| Sampler | `sampler` |  | sampler | How a texture is read outside 0..1: repeated or clamped to the edge. |

### Parameters

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Scalar Parameter | `scalar_parameter` |  | out | An exposed scalar: material instances can override it and the game can change it at runtime. |
| Vector 2 Parameter | `vector2_parameter` |  | out | An exposed two-component vector. |
| Vector 3 Parameter | `vector3_parameter` |  | out | An exposed three-component vector. |
| Vector Parameter | `vector_parameter` |  | out | An exposed four-component vector. |
| Color Parameter | `color_parameter` |  | rgba, rgb, a | An exposed color (linear RGBA). |
| Bool Parameter | `bool_parameter` |  | out | An exposed true/false that can change at runtime (both branches stay in the shader). |
| Texture Parameter | `texture_parameter` |  | texture | An exposed texture: connect it to a Texture Sample. |
| Static Switch Parameter | `static_switch_parameter` | true, false | out | Chooses one of two branches when the shader is compiled: the other one costs nothing. Instances that flip it get their own shader. |

### Math

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Add | `add` | a, b | out | A + B. |
| Subtract | `subtract` | a, b | out | A − B. |
| Multiply | `multiply` | a, b | out | A × B. |
| Divide | `divide` | a, b | out | A ÷ B. |
| Lerp | `lerp` | a, b, alpha | out | Linear interpolation: A at Alpha 0, B at Alpha 1. |
| Clamp | `clamp` | value, min, max | out | Limits Value between Min and Max. |
| Saturate | `saturate` | value | out | Clamps between 0 and 1. |
| Power | `power` | base, exponent | out | Base raised to Exponent (the base is clamped to zero). |
| Abs | `abs` | value | out | Absolute value. |
| Sign | `sign` | value | out | −1, 0 or 1. |
| Floor | `floor` | value | out | Rounds down. |
| Ceil | `ceil` | value | out | Rounds up. |
| Round | `round` | value | out | Rounds to the nearest integer. |
| Frac | `frac` | value | out | The fractional part. |
| Square Root | `sqrt` | value | out | Square root (negative values give 0). |
| Exp | `exp` | value | out | e raised to Value. |
| Log | `log` | value | out | Natural logarithm. |
| Sine | `sine` | value | out | Sine (radians). |
| Cosine | `cosine` | value | out | Cosine (radians). |
| Tan | `tangent_fn` | value | out | Tangent (radians). |
| Negate | `negate` | value | out | −Value. |
| One Minus | `one_minus` | value | out | 1 − Value. |
| Min | `min` | a, b | out | The smaller of A and B. |
| Max | `max` | a, b | out | The larger of A and B. |
| Modulo | `modulo` | a, b | out | The remainder of A ÷ B (always positive for a positive B). |
| Step | `step` | edge, value | out | 0 below Edge, 1 from Edge up. |
| Smooth Ramp | `smooth_ramp` | value | color, alpha, gray | A colour ramp as in Blender: Value (0..1) picks a colour along the gradient. The stops (position and colour, at least one) are edited on the node's bar and in Details; Interpolation is Ease (smooth step between two stops), Linear or Constant. The search finds it as Smooth Step too. |
| Remap | `remap` | value, in_min, in_max, out_min, out_max | out | Maps Value from one range to another. |
| Dot | `dot` | a, b | out | Dot product. |
| Cross | `cross` | a, b | out | Cross product. |
| Normalize | `normalize` | value | out | The vector with length 1. |
| Length | `length` | value | out | The length of the vector. |
| Distance | `distance` | a, b | out | The distance between two points. |
| Reflect | `reflect` | direction, normal | out | Reflects Direction around Normal. |
| Desaturate | `desaturate` | color, amount | out | Fades a color towards its luminance. |

### Vector

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Split | `split` | value | x, y, z, w | The components of a vector (missing ones are 0). |
| Combine | `combine` | x, y, z, w | xyzw, xyz, xy | Builds a vector from scalars. |
| Swizzle | `swizzle` | value | out | Reorders or repeats components: the mask is up to four of x y z w (or r g b a). |
| Append | `append` | a, b | out | Joins two values into a wider vector (A's components, then B's). |
| Component Mask | `component_mask` | value | out | Keeps only the chosen channels. |

### Coordinates

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Texture Coordinate | `tex_coord` | tiling, offset | uv | The UVs of the mesh, with tiling and offset. |
| World Position | `world_position` |  | out | The position of the surface in the world. |
| Object Position | `object_position` |  | out | The origin of the mesh in the world. |
| Local Position | `local_position` |  | out | The position of the surface in the space of the mesh. |
| View Position | `view_position` |  | out | The position of the surface in the space of the camera. |
| Camera Position | `camera_position` |  | out | The position of the camera in the world. |
| Camera Vector | `camera_vector` |  | out | The direction from the surface to the camera. |
| Vertex Normal | `vertex_normal` |  | out | The normal of the mesh in the world (before normal mapping). |
| Vertex Tangent | `vertex_tangent` |  | out | The tangent of the mesh in the world (zero when the mesh has none). |
| Vertex Color | `vertex_color` |  | rgba, rgb, r, g, b, a | The color of the vertices: the paint of the object ([vertex-paint.md](vertex-paint.md)), or the colors of the mesh (white when it has none). |
| Screen Position | `screen_position` |  | uv, pixel | Where the pixel is on screen: 0..1 UVs and pixel coordinates. |
| Pixel Depth | `pixel_depth` |  | out | The distance of the surface from the camera plane, in meters. |
| Scene Depth | `scene_depth` |  | out | The depth of the opaque scene behind the pixel, in meters (translucent materials; needs the depth prepass). |
| Depth Fade | `depth_fade` | distance | out | 0 where the surface touches the opaque scene, 1 at Distance from it: soft edges for water and glass. |
| Transform Vector | `transform_vector` | value | out | Moves a direction from one space to another. |

### Texture

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Texture Sample | `texture_sample` | texture, uv, sampler | rgba, rgb, r, g, b, a | Reads a texture at the given UVs. |
| Normal Map | `normal_map` | texture, uv, strength | normal | Reads a normal map and gives the tangent-space normal for Material Output. |
| Triplanar | `triplanar` | texture, position, normal, scale, sharpness | rgba, rgb, r, a | Projects a texture along the three world axes: no UVs needed. |
| Triplanar Normal | `triplanar_normal` | texture, position, normal, scale, sharpness, strength | normal | A normal map projected along the three world axes, as a tangent-space normal. |
| Panner | `panner` | uv, speed, time | uv | Scrolls UVs over time. |
| Rotator | `rotator` | uv, center, speed, time | uv | Rotates UVs around a center over time (Speed in radians per second). |
| Flipbook | `flipbook` | uv, columns, rows, fps, time | uv | The UVs of one frame of a sprite sheet, advancing over time. |
| Parallax | `parallax` | uv, height, scale | uv | Shifts UVs along the view by a height (0..1) to fake depth: one step, cheap. |
| Parallax Occlusion | `parallax_occlusion` | texture, uv, height_scale, reference_plane, min_steps, max_steps, relief_steps | uv, height, depth_offset | Marches the view ray through a height texture and gives the UVs it really hits (see below). |
| Runtime Virtual Texture Sample | `runtime_virtual_texture_sample` |  | base_color, roughness, metallic, normal, ambient_occlusion, height_above, mask | The landscape under this point, with its decals and paths. Height Above is how far the point is from the ground, in metres; Mask is 0 where there is no ground to read. |
| Runtime Virtual Texture Output | `runtime_virtual_texture_output` | base_color, metallic, roughness, normal, ambient_occlusion, opacity |  | What the material writes in the ground when it is on a landscape layer, a path or a mesh drawn in it, if it is not what Material Output says. |

The textures of *Texture Sample*, *Normal Map* and the *Triplanar* nodes may be [streaming virtual textures](virtual-textures.md#streaming-virtual-textures): nothing changes in the graph. The other nodes that read one (Parallax Occlusion, World Position Offset) load it whole.

**Parallax Occlusion** is Bevy's relief mapping (`parallax_mapping.wesl` of `StandardMaterial`) as a node, the same idea. The ray enters at the top of the heights and goes down one layer at a time until it is below them (steep parallax); then **Occlusion** blends the last two layers (one more read, can swim a little) or **Relief** refines them with a binary search (Relief Steps reads, sharper). The layers go from Min Steps, looking straight at the surface, to Max Steps at grazing angles (at most 256).
- **Height**: the Height Texture (property, or a Texture Object / Texture Parameter on the pin) in the chosen Channel, white high. In the loop it is read with `textureSampleLevel` at the mip the original UVs would use (no derivatives inside a loop). A procedural texture (Brick, Noise…) plugged into the pin works too: its pattern is computed at every step.
- **Height Scale** is the depth of the relief in UV units (0.05: a twentieth of the texture); **Reference Plane** is the height that sits on the mesh: 1 (the default) digs everything in, 0 raises everything out (the edges of the mesh then cut the relief).
- **Outputs**: UV (plug it into the Texture Samples of the material: albedo, normal map, roughness), Height (0..1 at the hit point, a good occlusion mask) and Depth Offset, how far behind the mesh the hit point is along the view, in metres (the size of a UV on the surface comes from the screen derivatives). There is no Pixel Depth Offset pin on Material Output: Bevy's passes and Facet's visibility buffer write the depth of the mesh, so contact shadows and intersections see the flat surface.
- Height Scale, Reference Plane and the steps are values: dragging them does not recompile. The silhouette stays flat: for geometry that really moves, use Displacement.

### Procedural

Patterns computed in the shader, without a texture asset. Each has a **Texture** output that plugs into the texture pin of a Texture Sample (the pattern is then computed at the UVs of the sample, so a Panner on the sample moves it), plus **Color** (Color A to Color B by the pattern) and **Value** (0..1) to use directly. UV takes a 2D point (by default the mesh UVs) or a 3D one (World Position, for patterns without seams); Scale is how many repetitions per unit. Seed changes the random pattern of Noise, Voronoi and Grunge. Triplanar does not take them: connect World Position to their UV instead. A procedural texture cannot enter or leave a material function.

| Node | `kind` | Settings | Outputs | |
|---|---|---|---|---|
| Noise Texture | `noise_texture` | Noise (Perlin, Simplex, Value), Detail (octaves, also fractional), Roughness, Lacunarity, Distortion, Seed | texture, color, value | Fractal noise (fBm): clouds, rock, lava. |
| Voronoi Texture | `voronoi_texture` | Feature (Distance, Edges, Cells), Randomness, Distortion, Seed | texture, color, value, cell | Cells: distance to the nearest point, distance to the edges, or a random value per cell. |
| Brick Texture | `brick_texture` | Mortar, Smoothness, Offset, Height, Seed, Mortar Color | texture, color, value, cell | Rows of bricks with mortar; each brick a slightly different colour, Value 0 in the mortar. |
| Checker Texture | `checker_texture` | — | texture, color, value | A checkerboard. |
| Stripes Texture | `stripes_texture` | Angle, Width, Softness, Distortion | texture, color, value | Parallel stripes, straight or wavy. |
| Grunge Texture | `grunge_texture` | Coverage, Sharpness, Detail, Scratches, Seed | texture, color, value | Stains, specks and scratches for weathering. |

### Time

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Time | `time` | scale | out | Seconds since the game started, times Scale. |
| Sine Time | `sine_time` | speed | out | A 0..1 wave over time: Speed in cycles per second. |

Panner, Rotator and Flipbook read this time when their Time input is not connected. In the built game and in Play it is the game's time, which stops with the game. In the editor outside Play the game is paused, but the materials keep a clock of their own running (`MaterialClock`), so Panner, Time and the material preview move while you edit.

### Noise

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Value Noise | `noise_value` | position, scale | out | Blocky smooth noise, 0..1. |
| Gradient Noise | `noise_gradient` | position, scale | out | Perlin-style noise, 0..1. |
| Voronoi | `noise_voronoi` | position, scale | distance, cell | Cellular noise: distance to the nearest point and a random value per cell. |
| FBM Noise | `noise_fbm` | position, scale, lacunarity, gain | out | Several octaves of gradient noise summed, 0..1: clouds, lava, rock. |

### Surface

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Fresnel | `fresnel` | exponent, base, normal | out | Grows towards grazing angles: rims, glass, water. |
| Blend Normals | `blend_normals` | a, b | normal | Combines two tangent-space normals (detail over base). |
| Normal Strength | `normal_strength` | normal, strength | normal | Makes a tangent-space normal flatter or stronger. |
| Normal From Height | `normal_from_height` | height, strength | normal | A tangent-space normal from a height value (from noise or a texture). Strength is the height of the bumps in meters: start small (0.05). |
| Blend with Ground | `blend_with_ground` | base_color, roughness, metallic, normal, ambient_occlusion, height, softness, offset | base_color, roughness, metallic, normal, ambient_occlusion, amount | The surface takes the look of the landscape where it stands on it: all of it at the ground, none of it Height metres above. Noise in Offset makes the edge ragged ([virtual-textures.md](virtual-textures.md#runtime-virtual-texture-the-ground)). |
| Simple Wind | `simple_wind` | position, direction, strength, speed, frequency, mask, time | offset | A swaying offset for World Position Offset: grass and leaves. *Wind*: its own, or the Weather's (direction and force). |

### Weather

The weather of the Sky, for materials that answer it themselves ([weather.md](weather.md)).

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Weather | `weather` |  | rain, snow, dust, wetness, puddles, snow_cover, dust_cover, open_sky | The weather of this moment, 0..1. Open Sky is 1 outdoors and 0 under a roof. |
| Wind | `wind` |  | direction, velocity, speed, gust | The wind of the weather: direction, speed in metres per second, and the gust (1 is the steady wind). |
| Wet Surface | `wet_surface` | base_color, roughness, metallic, normal, height, porosity, amount | base_color, roughness, normal | What the rain does to a surface. Height (0 in the joints, 1 on the stones) says where the water gathers. |
| Snow Surface | `snow_surface` | base_color, roughness, metallic, normal, amount | base_color, roughness, metallic, normal, coverage | Snow on what faces up, as it builds up. |
| Dust Surface | `dust_surface` | base_color, roughness, normal, amount | base_color, roughness | The film of sand and dust a dust storm leaves. |

### Logic

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Compare | `compare` | a, b | out | Compares two scalars. |
| Select | `select` | condition, true, false | out | True when Condition holds, otherwise False (both sides are evaluated). |
| And | `and` | a, b | out | True when both are true. |
| Or | `or` | a, b | out | True when at least one is true. |
| Not | `not` | value | out | Inverts a bool. |

### Functions

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Function Input | `function_input` |  | out | An input of the material function. Unconnected callers get the default. |
| Function Output | `function_output` | value |  | An output of the material function. |
| Material Function | `function_call` |  |  | Calls a material function (.oxmatfn): its inputs and outputs become the pins of this node. |

### Utility

| Node | `kind` | Inputs | Outputs | |
|---|---|---|---|---|
| Reroute | `reroute` | in | out | A pass-through point to tidy up wires. |

### Material Output

| Pin | Type | When unconnected | Notes |
|---|---|---|---|
| Base Color | Vector 3 | 0.8 | |
| Metallic | Float | 0 | |
| Roughness | Float | 0.5 | |
| Specular | Float | 0.5 | Bevy's reflectance |
| Emissive | Vector 3 | 0 | |
| Normal | Vector 3 | mesh normal | in tangent space; without tangents in the mesh, the basis is derived from the derivatives |
| Ambient Occlusion | Float | 1 | |
| Opacity | Float | 1 | Translucent and Additive |
| Opacity Mask | Float | 1 | Masked: below the threshold the pixel is discarded |
| Subsurface | Float | 0 | Two-sided light transmission (sun and sky) through thin foliage (0..1); off by default at zero cost |
| World Position Offset | Vector 3 | 0 | in the vertex shader, in meters |
| Displacement | Float | none | a height 0..1 (clamped): the vertices move along their normal, see "Displacement" |

Settings (in the Details panel with no node selected, or on Material Output): Blend Mode, Shading (Lit / Unlit), Two Sided, Weather (opaque and masked: Automatic, None = always dry and clean, Custom = the Weather nodes do it; [weather.md](weather.md)), Mask Threshold, Max WPO Displacement when World Position Offset is connected, and Displacement Magnitude, Displacement Center and Tessellation Edge when Displacement is connected. With Unlit you see Emissive (plus Base Color, if connected).

**Max WPO Displacement** (`max_wpo_displacement`, meters, 0.5 by default) is how far the displacement can move a vertex from its position. Facet widens the cluster bounds by that amount in culling. With a value that is too low, displaced parts outside the bounds vanish at the screen edges or behind an occluder. With a value that is too high, clusters that are not needed get drawn.

### Displacement

Displacement is a height that really moves the surface, silhouette and shadows included. WGSL and wgpu have no tessellation stage, so the engine does it in three parts:

1. **Vertex**: the height is evaluated in the vertex shader (the World Position Offset path, `oxmat_wpo`: textures at mip 0) and each vertex moves along its normal by `(saturate(height) − Center) × Magnitude` metres. **Magnitude** (`displacement_magnitude`, 0.1 m) is how far a height of 1 goes; **Center** (`displacement_center`, 0.5) is the height that stays where the mesh is: 0 raises everything out of the surface, 1 digs everything in. It adds up with World Position Offset. Every pass moves the same way: forward, G-buffer, prepasses and shadows (the depth-only prepass gets the vertex normal for it, see the table above). In the editor Magnitude and Center are live values: dragging them does not recompile.
2. **Fragment**: the normal follows the displaced surface. `oxmat_displaced` reads the height per pixel at the pixel and one pixel to the right and below (the three taps of the usual high-quality bump, so no 2×2 blocks, with mips), and Mikkelsen's surface gradient tilts the mesh normal by that slope. Everything after it sees the new normal: the tangent basis, the Normal pin (a normal map adds its detail on top), Fresnel and the G-buffer. A height that depends on the position (noise on World Position) is read back where the vertex read it, one step back along the normal.
3. **Density**: a height needs vertices to move.
   - **Meshes without Facet** (shapes, glTF meshes, the material preview): the entity gets a subdivided copy of its mesh, until no edge is longer than **Tessellation Edge** (`tessellation_edge`, 0.05 m, in metres of the mesh; 0 keeps the mesh). The edges are cut in half, longest first, and every triangle that shares an edge is cut there too: the mesh stays closed, UV seams included. The copy is shared by the entities with the same mesh and edge, has bounds grown by how far the vertices can move (so it is not culled at the edges of the view), stops at 2 million triangles, and is made again when the mesh changes (a Shape resized). It is made in the background. The edge of the material is the shortest: it doubles, up to 64 times, where it would cover less than 4 pixels at the point of the mesh nearest to a camera; and when the copies of the level have more than `r.displacement.max_triangles` triangles together (8 million at High) the heaviest get longer edges, with a warning that names them. Patina lights the original, so its distance field and cards stay the same while the copy changes. The original stays aside (`TessellatedMesh`) and comes back when the material changes; the level saves the original. Meshes that cannot be read on the CPU (kept only on the GPU, compressed or skinned attributes, morph targets) are displaced at their own vertices, with a warning in the log. Code: `material_graph/tessellation.rs` and `facet/core/tessellate.rs`.
   - **Distance** (meshes without Facet): relief is seen from near, and farther from the camera than `r.displacement.max_distance` (25 m at High; 0 has no end) a mesh has its original back. The shader fades the displacement from 60% of that distance (`oxmat_relief`, from the cameras in `material_graph/relief.rs`, so that the shadows, which are drawn from the lights, fade with the surface), and the normal of the fragment keeps the relief in the light. **Displacement Distance** of the material (`displacement_distance`, metres; 0 = as the quality level) is for one that has to be seen from farther, or from less. A mesh larger than the distance (a floor, a long wall) is subdivided only around the camera: the edges are the shortest within a fifth of the distance, then grow with it, and the copy is made again when the camera has gone on by a quarter of it. The copies that nobody draws are let go after a while, or at once when together they have more than a quarter of `r.displacement.max_triangles`. The preview of a material shows it whole.
   - **Facet meshes** are as dense as the file. **Tessellation** in the model's Import Settings (with Virtual Geometry on; `content.settings facet_tessellation=<metres>`) subdivides the primitives at import with the same code, before the clusters are built: 5 cm, 2 cm, 1 cm or 5 mm, at most 8 million triangles per primitive. Then the displacement runs in Facet's raster (`graph_raster_vertex`, the shadows too) and the material pass rebuilds the displaced triangles, as for World Position Offset; culling widens the cluster bounds by Magnitude × max(Center, 1 − Center) (plus Max WPO Displacement with World Position Offset). Far away the LOD simplifies the clusters, and the height is read at fewer vertices: the detail fades with the distance, as virtual geometry's. A flat tessellated surface would simplify for free (no geometric error) and lose all the bumps a few metres away, so a tessellated mesh counts every simplified level as off by half its mean edge (`DETAIL_FLOOR`): the levels change about when the lost triangles get under a pixel.

Trade-offs, and what was not chosen:
- **Density made on the processor**: the subdivision is made once at import for Facet, and in the background around the camera for other meshes, not cluster by cluster from the size on screen as virtual geometry Tessellation does. Who runs along a large floor sees longer edges for a moment, until the next copy is there. An adaptive GPU subdivision of Facet's clusters (split the visible clusters in a compute pass, raster the micro-triangles) is in `docs/roadmap.md`.
- **Mesh shaders**: wgpu 30 (Bevy 0.20's) has them behind `Features::EXPERIMENTAL_MESH_SHADER`, but Bevy's `RenderPipelineDescriptor` has no task or mesh stage: they would mean raw wgpu pipelines outside Bevy's materials, on an experimental feature that not every GPU and backend has. Facet's raster already moves its vertices in a vertex shader with the same result. Not used.
- **Hard edges** (a cube's split normals) open when displaced, as in every engine: give the mesh smooth normals, or set Center so the edges stay where they are.
- The vertex reads textures at mip 0: a height with very fine detail and a coarse mesh aliases. Keep Tessellation Edge near the size of a texel on the surface.

**From a glTF (Blender)**: glTF has no displacement, so a material can carry the extension `OXIDE_materials_displacement` (`heightTexture`, `scale`, `midlevel`, `method`, `tessellationEdge`; the contract is in `docs/blender.md`, "Displacement"). The import (`oxide_import::displacement`) turns such a material into a graph, `<gltf path>.<material index>.oxmat`, a processed file next to the `.facet` ones (not in `Content`, made again at every import): the glTF's PBR (base color factor × texture with its alpha, metallic and roughness factors × the blue and green of their texture, occlusion, emissive with `KHR_materials_emissive_strength`, normal map with its scale, `MASK`/`BLEND`, double sided, `KHR_materials_unlit`) plus Displacement from the red of the height (Magnitude = `scale`, Center = `midlevel`, Tessellation Edge = `tessellationEdge`), or for `"bump"` a Normal From Height blended over the normal map. The converted glTF names it in the material's `extras.oxide_material`, and the game gives it to the meshes of that slot unless the level set another material on the slot (`ModelMaterials`). With Virtual Geometry the primitives of that material are subdivided at import at `tessellationEdge`, unless the model has its own Tessellation. Not read: `texCoord` other than 0 and `KHR_texture_transform` (warnings), images inside a GLB or `data:` URIs (the extension is then ignored, with a warning).

![A flat plane with the same bricks: Parallax Occlusion on the left, Displacement on the right](material-graph/displacement.png)

## The editor

The document of a material has the graph in the center, **Preview** and **Details** on the left, and **Parameters / Nodes / Problems** on the right.

| Gesture | Effect |
|---|---|
| right-click on empty space, Tab | node search at the cursor position |
| right-click on a node | its menu: **Convert to Parameter** (constants), **Convert to Texture Parameter** (a Texture Sample's own texture), **Convert to Constant** (parameters), Duplicate, Delete |
| right-click on an input pin | **Promote to Parameter** (unconnected pins), Break Link |
| drag a wire out of an unconnected input and drop it in empty space | the search opens with **Promote to Parameter** first: the parameter is created at the drop point, already wired |
| hold a key and click in empty space | places a node there, as in another engine (table below) |
| drop a texture from the Content Browser | a Texture Sample with that texture, at the drop point |
| drag from a pin | a wire; on a pin it connects, in empty space it opens the search filtered by type |
| drag an input that is already connected | detaches the wire to take it elsewhere |
| Alt+click on a pin or a wire | disconnects it |
| double-click on a wire | adds a reroute |
| drag in empty space | selection rectangle (Ctrl or Shift adds) |
| right or middle button drag, wheel | pans the view, zooms on the cursor |
| Ctrl while dragging a node | no grid snapping |
| double-click on a function | opens the function |
| F, C, Shift+P | frame the selection, comment around the selection, node previews |
| Ctrl+Z/Y, Ctrl+C/V/D, Del, Ctrl+A, Ctrl+S | undo/redo, copy/paste/duplicate, delete, select all, save |

The graph's own shortcuts (Tab, F, C, Shift+P) are commands of the *Material Graph* category in Editor Preferences › Shortcuts, and you can change them. The others are the editor's own, which act on the graph when it has focus.

Placement keys (hold, then click; the palette and the search show the key next to the node, and its tooltip says so):

| Key | Node | Key | Node |
|---|---|---|---|
| 1, 2, 3, 4 | Constant, Constant 2/3/4 | M | Multiply |
| A | Add | N | Normalize |
| B | Parallax (Bump Offset) | O | One Minus |
| D | Divide | P | Panner |
| E | Power | R | Reflect |
| L | Lerp | S | Scalar Parameter |
| T | Texture Sample | U | Texture Coordinate |
| V | Color Parameter (the usual Vector Parameter) | | |

C and F keep their own use (comment, frame); Node Preview moved from P to Shift+P.

- **Pins**: colored by type (green scalar, light blue `Vector 2`, yellow `Vector 3`, orange `Vector 4`, pink color, red bool, purple texture, gray sampler). They are filled when connected. Next to an unconnected input you can read the value it has.
- **Errors**: nodes with an error have a red border and a ✕. The message is in the node's Details and in the Problems list, where a click takes you to the node.
- **Material preview**: sphere, cube, plane or cylinder. Drag to orbit, the wheel moves closer, Reset View goes back to the starting view. Lit and Unlit belong to the preview and are independent of the viewport view. In Unlit the pixels are exactly the colors of the material. The game renders it in a separate studio (two lights, a gradient sky, a checkerboard backdrop for transparency), so it shows the real shader. Without a connected game there is no preview.
- **Shader cost**: under the preview, the estimated cost of the pixel shader the game compiled (instructions plus texture samples × 8, with the colour of the Shader Complexity scale): an estimate to compare materials, see [shader-complexity.md](shader-complexity.md).
- **Colors**: Color, Constant 3, Constant 4 and Color Parameter show the color in a large swatch on the node. A click (on the node, in the details or in an instance) opens the color picker. While you drag, the node, the preview and the scene follow in real time without recompiling the shader, with a single undo step per gesture.
  - Graph values are **linear**, 0–1. The swatch is the same color on screen (sRGB), that is, what you see on the object without light.
  - Above 1 a color is a light: this is needed for Emissive. The swatch shows it as it is on screen, with how much brighter than white it is next to it (×4). The picker has Intensity. Base Color stops at 1.
  - A color written in 0–255 (255, 0, 0) is recognized: the details offer Convert, and the picker already reads it as #FF0000.
- **Smooth Ramp**: the node shows its gradient. In Details the bar has a marker per stop: click the bar to add a stop there (with the colour the ramp had at that point), drag a marker to move it, select it to change its position and colour (the swatch opens the picker) or delete it. Interpolation is a property of the node. The stops are live values: changing them does not recompile.
- **Node Preview**: a toggle in the bar (or Shift+P), the same for all graphs and remembered. When on, each node shows its first output as an unlit color (not constants, which would be a uniform square). It is a single shader for all the nodes (at most 64).
- **Parameters from constants and pins**. **Convert to Parameter** turns a Constant, Constant 2/3/4, Color, Bool or Texture Object into the matching parameter node in place: the value becomes the default, the links stay, and the name comes from the one input it feeds (Roughness) or the texture file (rock_albedo.png → Rock Albedo), else Param, Param 2… On a Texture Sample (or another node with its own texture) the texture moves to a new Texture Parameter, named after the file and wired to its texture pin. **Convert to Constant** does the opposite. **Promote to Parameter** on an unconnected input creates a parameter with the pin's value, named after the pin and wired to it (Base Color and Emissive get a Color Parameter). Each is one undo step; the new parameter appears in the Parameters tab.
- **Reset to Default**: in Details a yellow arrow appears next to a property or an unconnected input whose value differs from the node library's default; a click puts the default back (one undo step). In an instance the arrow on an overridden parameter goes back to the parent's value.
- **Document**: the tab shows ● with unsaved changes. **Save** and **Revert** are in the bar. When you close, it asks whether to save. Detaching the document into a window does not lose work in progress.

### On the web

The Materia Editor is one view with two hosts. The view is the crate `oxide_materia`: GPUI, no Bevy, nothing of Windows. What it needs from the program around it (files, who draws the preview, preferences, the eyedropper) goes through the trait `oxide_materia::host::Host`:

| Host | Files | Preview |
|---|---|---|
| `oxide_editor` (`material/host.rs`) | the Content of the project | the game, `oxide.material.preview` over BRP |
| `oxide_materia_web` | in memory; Save is a download | `oxide_materia_preview`, the other program of the page, with the same requests and replies |

`oxide_materia_preview` is Bevy with `MaterialStudioPlugin` and no level. By itself it shows one live material on a canvas: that is what the documentation uses. Both are built with `tools/web/build.ps1` into the submodule `web-materia`, the site <https://materia.oxideengine.com>, whose README has the contract between the programs, the page and the component `<oxide-material>`. WebGPU only, computers only.

A change to the view reaches both hosts: `cargo check --target wasm32-unknown-unknown -p oxide_materia_web` says whether the browser still has all it needs (no `std::fs`, no `std::time::Instant`: `oxide_materia::files` and `web_time`).

## Facet

**Opaque and Masked** materials, **even with World Position Offset or Displacement**, are drawn in Facet: the primitive stays virtualized geometry and takes the graph material, like a `StandardMaterial`.

- **Shader**: every compatible graph has a second module, for Facet's material pass (`crates/oxide_render/src/facet/graph.rs`, also cached by hash). It is `facet.wesl` plus the graph functions and a fragment, `graph_fragment`, which fills `OxIn` from the attributes rebuilt from the visibility buffer and writes the G-buffer as the standard pass does. There is one pipeline per shader (with the four variants of normal and motion vector). The parameter uniform, textures and samplers are one bind group per material in group 1, at the same bindings (110–125, the last three for the weather). Changing a value only rewrites the uniform.
- **Derivatives**: nodes that sample textures (mip) and those with `dpdx`/`dpdy` (Normal From Height, Parallax, the tangent basis) use the derivatives of the 2×2 pixel quad. In the visibility buffer, the four pixels can belong to different triangles, or to none. The quad evaluates the graph once for each triangle of that material it contains. All four pixels rebuild that triangle at their own point (outside the triangle, on its plane), and each keeps the result of its own. This is what the raster does with helper pixels, at the same cost: a quad touched by three triangles is shaded three times.
- **What the graph sees**:
  - UV 0, also as UV 1 (Facet stores only one set);
  - vertex color;
  - the triangle tangent, computed from the UVs (Facet has no per-vertex tangents);
  - Time (the same time as Bevy);
  - Scene Depth, which is the depth of the pixel itself, as in the deferred G-buffer.

  Lit or Unlit and fog come from the material.
- **Masked**: the mask decides which pixels enter the visibility buffer, so it is evaluated in the raster, like virtual geometry's programmable raster. The common raster skips the clusters of Masked graphs. After the culling of each pass, a small compute (`facet/shaders/bins.wesl`) groups them by material, and each group is drawn with the pipeline of its graph. `graph_raster_vertex` rebuilds the vertices, and `graph_raster_fragment` fills `OxIn` from the interpolated attributes and discards below the threshold (`oxmat_opacity`, that is, only the nodes that lead to Opacity Mask). Shadow maps do the same with `graph_shadow_fragment`. Then the material pass is the one for opaque materials. These clusters always go to the hardware raster, even when they are small: the derivatives are the real raster ones, but dense foliage costs more than with the software raster. The threshold is in the module (each threshold is its own module). There are at most 63 Masked graph materials per frame. The others are drawn without the mask (a warning in the log).
- **World Position Offset** (and Displacement, which goes through the same `oxmat_wpo`): the displacement is also evaluated in the raster, with the same per-graph groups as Masked (a graph with World Position Offset always goes in its own group, Masked or not). `graph_raster_vertex` moves each vertex with `oxmat_wpo` (normal, UV, color and Time as in Bevy's vertex shader), and the shadows follow it. The material pass rebuilds the triangles with the displaced vertices, so position, geometric normal and derivatives are those of the displaced surface. Culling widens the cluster bounds by **Max WPO Displacement** (in bits 16–30 of the instance `flags`, in centimeters, divided by the scale of each axis). The LOD error stays that of the still mesh. A graph with displacement but without its group (pipelines not ready, more than 63 groups) is drawn with the default material and without displacement, because the material pass would not match the common raster.
- **While compiling**: for the few frames in which the pipeline compiles, the slot is drawn with the default material, and a Masked one without the mask until the raster pipelines are ready too. If the shader does not compile in Facet, it stays that way and the log says so.

A glTF primitive with a graph material waits for the graph to be compiled before entering Facet. A graph with errors gets the error material, which Facet draws. `material.assign` (control API) also works for Facet primitives.

![Triplanar rock on the cliffs and lava on the aloes, all in Facet (FacetTest)](material-graph/facet-roccia-lava.png)

![The FacetTest cliffs in Facet with Masked foliage (procedural mask, threshold 0.4): holes and shadows come from the graph](material-graph/facet-maschera.png)

![The same foliage with wind (World Position Offset) in Facet: holes, edges and shadows move](material-graph/facet-wpo.png)

Left out of Facet:

- **Translucent and Additive**: Facet does not draw transparency.

In this case:

- a glTF primitive stays the glTF mesh;
- if the material is assigned to a primitive already in Facet, for example from the editor, the primitive leaves Facet and is drawn with its **fallback mesh**, which is less detailed, because Facet removed the original mesh from memory. Reloading the scene brings the glTF mesh back.

In both cases the log says so.

## Control API and CLI

**CLI** (no editor or game needed):

```powershell
oxide material new Content/materials/metal.oxmat
```

```powershell
oxide material check Content/materials/metal.oxmat --json
```

| Command | What it does |
|---|---|
| `oxide material new <file>` | an empty `.oxmat` or `.oxmatfn`; an `.oxmatinst` with `--parent <path>` |
| `oxide material check <file> [--json]` | validates and compiles: errors per node, parameters, textures, shader hash, estimated cost of the pixel shader ([shader-complexity.md](shader-complexity.md)); exits with 1 if there are errors |
| `oxide material wesl <file> [--body]` | prints the generated shader |
| `oxide material nodes [--json\|--markdown]` | the node library |
| `oxide material examples <Content> [--force]` | writes the examples |

**Editor control API** (version 13; `oxide editor <method> …`):

| Method | Parameters | |
|---|---|---|
| `material.new` | `kind`: `material` \| `function` \| `instance`, `folder`?, `parent`? | creates the asset and opens the document |
| `material.list` | — | the open editors |
| `material.node_types` | — | the node library, with the placement `shortcut` and the `icon` of each node |
| `material.state` | `path` | the graph: nodes with pins and values, links, parameters, settings, errors |
| `material.add_node` | `path`, `kind`, `x`?, `y`?, `props`?, `function`? | → `{ node }` |
| `material.remove` | `path`, `nodes` | |
| `material.connect` | `path`, `from: [node, pin]`, `to: [node, pin]` | error if the types do not match or a cycle would arise |
| `material.disconnect` | `path`, `node`, `pin`, `output`? | |
| `material.set` | `path`, `node`, `prop` \| `input` \| `pos`, `value` | the `stops` of a Smooth Ramp are `[{ "position", "color": [r, g, b, a] }]` |
| `material.reset` | `path`, `node`, `prop` \| `input` | Reset to Default |
| `material.convert` | `path`, `node`, `to`: `parameter` \| `constant` | Convert to Parameter / Constant → `{ node }` (the parameter node) |
| `material.promote` | `path`, `node`, `pin`, `x`?, `y`? | Promote to Parameter → `{ node }`; with `x, y` like a wire dropped there (the parameter's output lands on the point) |
| `material.place` | `path`, `key`, `x`?, `y`? | like holding a placement key and clicking at `x, y` → `{ node, kind }` |
| `material.drop_asset` | `path`, `asset`, `x`?, `y`? | like dropping a texture (or a function) of the Content Browser on the graph → `{ node }` |
| `material.preview` | `path`, `mesh`?, `unlit`?, `yaw`?, `pitch`?, `distance`?, `reset`?, `node_previews`? | the preview view; also reports `latency_ms`, how long the image took to follow the last gesture |
| `material.settings` | `path`, `blend`?, `shading`?, `two_sided`?, `mask_threshold`?, `max_wpo_displacement`?, `displacement_magnitude`?, `displacement_center`?, `tessellation_edge`? | the settings of Material Output |
| `material.undo`, `material.redo`, `material.save`, `material.revert` | `path` | |
| `material.instance_state`, `material.instance_set` | `path`, `parent`?, `name`?, `value`? | `value: null` removes the override |
| `material.assign` | `entity`, `material`, `slot`? | on the mesh, with undo; empty removes it. With `slot`: on a slot of a model placed in the level |
| `material.slots` | `entity` | the slots of a model placed in the level (one per glTF material): `name`, `material` (empty: the imported one), `meshes`, `imported` (`base_color` sRGB, `textured`) |

Every change goes through the editor document: undo, validation, preview and live version work as they do for the mouse.

**Game BRP** (protocol 11): `oxide.material.status`, `oxide.material.set_live`, `oxide.material.preview`, `oxide.material.assign` (see `crates/oxide_protocol/src/material.rs`).

## Import

`.oxmat`, `.oxmatfn` and `.oxmatinst` are copied as they are. Textures used by a graph are imported even if no glTF uses them, with the role inferred from how they are read: **Normal Map** (BC5) if a Normal Map or Triplanar Normal node reads them, **Color + Alpha** (BC7 sRGB) otherwise. For linear data (roughness, masks), choose the role in Import Settings.

## Examples

In the Third Person template (`oxide new --template third_person`) and in `oxide material examples`, folder `Content/materials`:

| File | What it shows |
|---|---|
| `stone.oxmat` | triplanar albedo and normal map, no UVs |
| `lava.oxmat` | fractal noise that scrolls over time, animated emissive |
| `water.oxmat` | transparent: waves from two noises, fresnel, soft edges with Depth Fade |
| `foliage.oxmat` | two-sided masked, wind with World Position Offset, static switch for the mask from a texture |
| `crystal.oxmat` | uses the function `functions/rim_glow.oxmatfn` |
| `stone_mossy.oxmatinst`, `lava_blue.oxmatinst` | instances |

The examples are built from code (`core/examples.rs`). A test checks that the template files are the generated ones and that they compile. The two rock textures come from `docs/material-graph/gen_textures.py`.

![The examples in the sandbox scene: triplanar stone on the floor, lava, its blue instance, the crystal, the mossy boulder (an instance of the stone), the water and a leaf](material-graph/esempi-scena.png)

![Previews rendered by the game: stone, lava, water, foliage, crystal, mossy boulder](material-graph/esempi-anteprima.png)

![The node editor with the foliage: procedural mask and static switch, color, wind with World Position Offset](material-graph/editor-fogliame.png)

![The editor of an instance: checked overrides, inherited values in gray](material-graph/editor-istanza.png)

More captures: `material-graph/editor-lava.png` (a large graph in frame), `material-graph/editor-funzione.png` (the Rim Glow function).

## Limits

- Facet does not draw transparent graph materials (see above). Masked ones and those with World Position Offset all go through the hardware raster, and the LOD uses the still mesh.
- Only two samplers (repeated and clamped to the edge): filtering is always linear with mips.
- Eight textures and 128 parameter slots per material (in the editor the live values share them).
- Motion vectors do not follow the World Position Offset animation.
- Displacement: static subdivision (see "Displacement"), no Pixel Depth Offset for Parallax Occlusion.
- Scene Depth and Depth Fade need the depth prepass (it is always there in the deferred path).
- Normal From Height and the tangent basis without tangents use screen-space derivatives. On high-frequency noise the normal is blocky in 2×2 pixels, so keep the strength low (it is the height of the bumps in meters).
- The game renders the preview: without a connected game, the editor shows the graph but not the images.

## Checks

Editor on port 17841, `sandbox` game (debug), test project created with `oxide new --no-game` and `oxide material examples`, RTX 4080 / Vulkan.

| Test | Result |
|---|---|
| Every output of every node compiled and validated by naga (fragment and, where allowed, World Position Offset) | `cargo test -p oxide_material` |
| The examples assigned to the scene meshes | all `ready`, no shader errors; deferred with shadows (`esempi-scena.png`) |
| Offscreen preview of materials and instances (sphere, cube, plane) | `esempi-anteprima.png` |
| Thumbnails of the lava nodes | grid of 6 cells: noise, threshold, normal from height, the lerps |
| Hot reload: examples rewritten with the editor open | the lava shader changes in ~1 s, without restarting the game |
| First WESL of the foliage | did not compile (vertex import after the declarations): error reported with a magenta material; fixed, now there is a test |
| Document: double-click / `document.open` on `.oxmat` and `.oxmatinst` | "Graph" tab in the document bar; ● with unsaved changes; Save / Revert |
| `material.new`, `add_node`, `connect`, `set`, `remove`, `undo`, `redo`, `save` | the document opens when the import ends; wrong links are rejected with the reason (type, cycle, missing pin) |
| `material.instance_set` on a new lava instance | override saved, preview updated, file written |
| A preview torn down in the same frame in which Bevy queued components on its camera | game panic (`PbrDeferredLightingDepthId` on a vanished entity): fixed by postponing the despawn to the next frame |
| Facet: rock (triplanar textures) on the six cliffs and lava (animated noise, Normal From Height) on the aloes of a copy of FacetTest, with `material.assign` | the primitives stay in Facet (no `Mesh3d`), no warning; textures and normals without dots on triangle edges up close (`facet-roccia-lava.png`) |
| Facet: the foliage (Masked with World Position Offset) on the six cliffs of a copy of FacetTest, `material.assign` from the editor with the simulation running | the primitives stay in Facet; holes, shadows and edges move with the wind (two screenshots at 0.4 s: 11,000 different pixels on the cliffs, none outside), the material pass matches the displaced raster (`facet-wpo.png`). Before the fix, the graph bind group was fragment-only and the shadow pipeline failed validation |
| Facet: the foliage without World Position Offset (Masked, procedural mask) on the six cliffs of a copy of FacetTest | the primitives stay in Facet, no warning; the cliffs are cut out by the mask and the shadows have the same holes, even on distant cliffs (`facet-maschera.png`) |
| Facet: Mask Threshold from 0.4 to 0.8 from the document | new module, bigger holes in the view and in the shadows |
| Facet: lava parameters changed in the document | the aloe in Facet and the terrain (normal mesh) change together, without recompiling |
| `material.assign` on a Facet primitive | first rejected ("the entity has no mesh"): fixed |

Not tested live: mouse interaction on the canvas (drags, context menu, selection rectangle: covered by the `layout` and `document` tests, not by a user), copy/paste between two documents, dragging a material from the Content Browser onto the viewport and onto Details (the code is there, but the drag cannot be driven from the control API), a glTF primitive that is born with a `GraphMaterial` already (the editor does not save the materials assigned to glTF parts, so you only get it from game code: the wait for the graph before entering Facet is tested only by code), Patina with these materials beyond the base deferred path, the confirmation on closing a modified document (the buttons of the native dialog cannot be pressed from the control API).
