// The terrain: a shared grid displaced by the heightmap, and up to eight
// material layers mixed by the painted weights.
//
// The same module serves all the StandardMaterial passes (forward,
// G-buffer, prepass, shadows), like the one of the graph materials.
//
// Cracks: every chunk computes positions from the sample number and with the
// same matrix, so two neighbouring chunks give the same position bit for
// bit; an edge towards a coarser neighbour snaps to its samples.

import bevy_pbr::render::{
    pbr_functions,
    pbr_types,
    pbr_bindings,
    mesh_functions,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
    pbr_fragment::pbr_input_from_standard_material,
};
import bevy_render::globals::Globals;

@if(TERRAIN_NEAR)
import oxide_render::ground::ground_place;
@if(!TERRAIN_VIRTUAL)
import oxide_render::ground_pages::{ground, ground_surface_at, ground_level, ground_step, ground_trust, ground_view_color};

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
    render::pbr_prepass_functions,
};
@else
import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    mesh_view_bindings::globals,
};

struct Layer {
    // rgb: colour, a: roughness.
    color: vec4<f32>,
    // Repeats per metre, normal strength, metallic, flags.
    params: vec4<f32>,
    // Colour, normal and surface textures (NO_TEXTURE: none).
    textures: vec4<u32>,
    // rgb: colour of the wood seen from afar, a: metres where it has taken over (0: never).
    canopy: vec4<f32>,
    // x: metres between the lowest and the highest point of the relief. y: metres the wood
    // stands above the ground, z, w: from where to where it rises, far from the camera.
    relief: vec4<f32>,
}

const LAYER_PACKED: u32 = 1u;
const LAYER_TRIPLANAR: u32 = 2u;
// Drawn by a graph material.
const LAYER_GRAPH: u32 = 4u;
// Multi-scale rotated sampling and macro variation to break up distant tiling.
const LAYER_ANTI_TILING: u32 = 8u;
const NO_TEXTURE: u32 = 255u;
// Metres the height map is blurred over, for every metre of relief.
const RELIEF_SOFTNESS: f32 = 0.4;

struct TerrainUniform {
    // Samples per side.
    size: vec2<u32>,
    // Local position of sample (0, 0).
    origin: vec2<f32>,
    spacing: f32,
    min_height: f32,
    height_step: f32,
    layer_count: u32,
    // x: height-blend contrast (0 = linear, 1 = sharp crevices); y: metres of the tallest wood.
    shading: vec4<f32>,
    layers: array<Layer, 8>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> terrain: TerrainUniform;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var heights: texture_2d<u32>;
// Slope along X and Y, in metres over metres.
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var slopes: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var data_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var weights_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var weights_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var layer_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var clamp_sampler: sampler;
// The textures of all the layers.
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var layer_0: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var layer_1: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var layer_2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var layer_3: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var layer_4: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var layer_5: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var layer_6: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(117) var layer_7: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(118) var layer_8: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(119) var layer_9: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(120) var layer_10: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(121) var layer_11: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(122) var layer_12: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(123) var layer_13: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(124) var layer_14: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(125) var layer_15: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(126) var layer_16: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(127) var layer_17: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(128) var layer_18: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(129) var layer_19: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(130) var layer_20: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(131) var layer_21: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(132) var layer_22: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(133) var layer_23: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(134) var layer_24: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(135) var layer_25: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(136) var layer_26: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(137) var layer_27: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(138) var layer_28: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(139) var layer_29: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(140) var layer_30: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(141) var layer_31: texture_2d<f32>;

// The ground around the camera: its relief, and the patches that give it shape. What it
// looks like is in the pages of `ground_pages.wesl`, bindings 145 and 147 to 150.
@if(TERRAIN_NEAR)
@group(constants::MATERIAL_BIND_GROUP) @binding(143) var ground_relief: texture_2d_array<f32>;
@if(TERRAIN_NEAR)
@group(constants::MATERIAL_BIND_GROUP) @binding(144) var ground_sampler: sampler;
// First sample (x, y); then in z, four bits each, the side of the patch as a power of two,
// its quad and those of its neighbours (as a power of two, plus 8).
@if(TERRAIN_NEAR)
@group(constants::MATERIAL_BIND_GROUP) @binding(146) var<storage, read> patches: array<vec4<u32>>;

// In the prepass view layout `globals` is in binding 1.
@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> prepass_globals: Globals;

// How much sharper than its pixels the textures of a view are.
fn layer_mip_bias() -> f32 {
@if(TERRAIN_VIRTUAL)
    return 0.0;
@if(!TERRAIN_VIRTUAL)
    return view.mip_bias;
}

fn terrain_time() -> f32 {
@if(PREPASS_PIPELINE)
    return prepass_globals.time;
@if(!PREPASS_PIPELINE)
    return globals.time;
}

// ---------------------------------------------------------------------------
// Vertices

const CHUNK_QUADS: u32 = 64u;

// Coordinate along an edge, snapped to the neighbour if it is coarser, towards the nearest corner.
fn snap(value: u32, lod: u32, neighbor: u32) -> u32 {
    let up = select(0u, (1u << neighbor) - 1u, value > CHUNK_QUADS / 2u);
    return select(value, ((value + up) >> neighbor) << neighbor, neighbor > lod);
}

// `tag`: chunk x and y (6 bits each), level of the chunk and of the neighbours
// towards -X, +X, -Y, +Y (3 bits each).
fn grid_sample(uv: vec2<f32>, tag: u32) -> vec2<u32> {
    let chunk = vec2<u32>(tag & 63u, (tag >> 6u) & 63u);
    let lod = (tag >> 12u) & 7u;
    let p = vec2<u32>(round(uv * f32(CHUNK_QUADS)));
    var s = p;
    if p.x == 0u {
        s.y = snap(p.y, lod, (tag >> 15u) & 7u);
    } else if p.x == CHUNK_QUADS {
        s.y = snap(p.y, lod, (tag >> 18u) & 7u);
    }
    if p.y == 0u {
        s.x = snap(p.x, lod, (tag >> 21u) & 7u);
    } else if p.y == CHUNK_QUADS {
        s.x = snap(p.x, lod, (tag >> 24u) & 7u);
    }
    return chunk * CHUNK_QUADS + s;
}

// Height over the ground of a point between the samples, on the same triangles as the
// chunks and the collider. `part`: from 0 to 1 inside the square of `cell`.
fn surface_height(cell: vec2<u32>, part: vec2<f32>) -> f32 {
    let last = terrain.size - 1u;
    let next = min(cell + 1u, last);
    let a = f32(textureLoad(heights, min(cell, last), 0).r);
    let b = f32(textureLoad(heights, vec2<u32>(next.x, min(cell.y, last.y)), 0).r);
    let c = f32(textureLoad(heights, vec2<u32>(min(cell.x, last.x), next.y), 0).r);
    let d = f32(textureLoad(heights, next, 0).r);
    let below = a + (b - a) * part.x + (c - a) * part.y;
    let above = d + (c - d) * (1.0 - part.x) + (b - d) * (1.0 - part.y);
    return terrain.min_height + select(above, below, part.x + part.y <= 1.0) * terrain.height_step;
}

// A vertex of the terrain: its place, and what the textures of the terrain want for it.
struct GroundVertex {
    local: vec4<f32>,
    uv: vec2<f32>,
}

@if(TERRAIN_NEAR)
fn near_snap(value: u32, quads: u32, quad: u32, neighbor: u32) -> u32 {
    if neighbor <= quad {
        return value;
    }
    let by = neighbor - quad;
    let up = select(0u, (1u << by) - 1u, value > quads / 2u);
    return ((value + up) >> by) << by;
}

// Where a vertex of a patch is, in 64ths of a square: along an edge towards a neighbour
// with larger quads, on the vertices of the neighbour (`core/near.rs` has the same rule).
@if(TERRAIN_NEAR)
fn near_cell(uv: vec2<f32>, patch_: vec4<u32>) -> vec2<u32> {
    let side = patch_.z & 15u;
    let quad = (patch_.z >> 4u) & 15u;
    let quads = 1u << (side + 8u - quad);
    let p = vec2<u32>(round(uv * f32(quads)));
    var s = p;
    if p.x == 0u {
        s.y = near_snap(p.y, quads, quad, (patch_.z >> 8u) & 15u);
    } else if p.x == quads {
        s.y = near_snap(p.y, quads, quad, (patch_.z >> 12u) & 15u);
    }
    if p.y == 0u {
        s.x = near_snap(p.x, quads, quad, (patch_.z >> 16u) & 15u);
    } else if p.y == quads {
        s.x = near_snap(p.x, quads, quad, (patch_.z >> 20u) & 15u);
    }
    return patch_.xy * 64u + s * (1u << (quad - 2u));
}

// Metres the relief raises a point of the ground, none beyond the end of it.
@if(TERRAIN_NEAR)
fn near_relief(base: vec3<f32>) -> f32 {
    let distance = distance(base, ground.eye);
    let fade = 1.0 - smoothstep(ground.relief.x, ground.relief.y, distance);
    if fade <= 0.0 {
        return 0.0;
    }
    // Texels as large as the quads there.
    let place = ground_place(base.xy, distance / 160.0, ground.eye.xy, ground.size, ground.finest, ground.levels);
    let fine = textureSampleLevel(ground_relief, ground_sampler, place.uv, place.level, 0.0).r;
    let coarse = textureSampleLevel(ground_relief, ground_sampler, place.coarse_uv, place.coarse_level, 0.0).r;
    return mix(fine, coarse, place.blend) * place.inside * fade;
}

@if(TERRAIN_NEAR)
fn ground_vertex(uv: vec2<f32>, tag: u32) -> GroundVertex {
    let at = near_cell(uv, patches[tag]);
    let part = vec2<f32>(at & vec2<u32>(63u)) / 64.0;
    let plane = terrain.origin + vec2<f32>(at) * (terrain.spacing / 64.0);
    let base = vec3<f32>(plane, surface_height(at >> vec2<u32>(6u), part));
    let sample_uv = (vec2<f32>(at) / 64.0 + 0.5) / vec2<f32>(terrain.size);
    let slope = textureSampleLevel(slopes, data_sampler, sample_uv, 0.0).rg;
    let raised = base + normalize(vec3<f32>(-slope, 1.0)) * near_relief(base);
    return GroundVertex(vec4<f32>(raised, 1.0), sample_uv);
}

@if(!TERRAIN_NEAR && !TERRAIN_VIRTUAL)
fn ground_vertex(uv: vec2<f32>, tag: u32) -> GroundVertex {
    let cell = grid_sample(uv, tag);
    let height = terrain.min_height + f32(textureLoad(heights, cell, 0).r) * terrain.height_step;
    let plane = terrain.origin + vec2<f32>(cell) * terrain.spacing;
    return GroundVertex(vec4<f32>(plane, height, 1.0), (vec2<f32>(cell) + 0.5) / vec2<f32>(terrain.size));
}

// Metres the woods whose trees are too far to be drawn stand above the ground. The same
// for every level of the chunks: the weights are as wide as their large quads.
@if(!TERRAIN_VIRTUAL)
fn canopy_rise(uv: vec2<f32>, plane: vec2<f32>, away: f32) -> f32 {
    if terrain.shading.y <= 0.0 {
        return 0.0;
    }
    let a = textureSampleLevel(weights_a, data_sampler, uv, 4.0);
    let b = textureSampleLevel(weights_b, data_sampler, uv, 4.0);
    var weights = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
    var rise = 0.0;
    for (var layer = 0u; layer < terrain.layer_count; layer++) {
        let wood = terrain.layers[layer].relief;
        rise += weights[layer] * wood.y * smoothstep(wood.z, wood.w, away);
    }
    // Old stands and young ones; down to the ground at the border, where another mesh begins.
    let border = min(uv, vec2<f32>(1.0) - uv) * vec2<f32>(terrain.size) * terrain.spacing;
    return rise * (0.7 + 0.6 * value_noise_2d(plane * 0.011)) * smoothstep(0.0, 150.0, min(border.x, border.y));
}

@if(!TERRAIN_PROXY && !TERRAIN_VIRTUAL)
struct TerrainVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) uv: vec2<f32>,
}

@if(!TERRAIN_PROXY && !TERRAIN_VIRTUAL)
@vertex
fn vertex(in: TerrainVertex) -> VertexOutput {
    var out: VertexOutput;
    let at = ground_vertex(in.uv, mesh_functions::get_tag(in.instance_index));
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    // Far from the camera of the scene, whoever looks: a shadow map sees the same woods.
    let eye = (ground.world_from_local * vec4<f32>(ground.eye, 1.0)).xyz;
    let away = distance((world_from_local * at.local).xyz, eye);
    let local = at.local + vec4<f32>(0.0, 0.0, canopy_rise(at.uv, at.local.xy, away), 0.0);
    out.world_position = mesh_functions::mesh_position_local_to_world(world_from_local, local);
    out.position = position_world_to_clip(out.world_position.xyz);
@if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) {
    out.unclipped_depth = out.position.z;
    out.position.z = min(out.position.z, 1.0);
}
@if(VERTEX_UVS_A)
    out.uv = at.uv;
@if(!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS)
    out.world_normal = mesh_functions::mesh_normal_local_to_world(vec3<f32>(0.0, 0.0, 1.0), in.instance_index);
@if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS)
    out.previous_world_position = mesh_functions::mesh_position_local_to_world(
        mesh_functions::get_previous_world_from_local(in.instance_index),
        local,
    );
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = in.instance_index;
@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(in.instance_index, world_from_local[3]);
    return out;
}

// ---------------------------------------------------------------------------
// Surface

struct Projection {
    uv: vec2<f32>,
    ddx: vec2<f32>,
    ddy: vec2<f32>,
}

struct Surface {
    albedo: vec3<f32>,
    normal: vec3<f32>,
    roughness: f32,
    metallic: f32,
    occlusion: f32,
    emissive: vec3<f32>,
    height: f32,
    // As in the standard material: 0.5 is the 4% of most things.
    reflectance: f32,
    // Metres above the ground, or below it.
    relief: f32,
}

fn sample_layer(slot: u32, p: Projection) -> vec4<f32> {
    switch slot {
        case 0u: { return textureSampleGrad(layer_0, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 1u: { return textureSampleGrad(layer_1, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 2u: { return textureSampleGrad(layer_2, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 3u: { return textureSampleGrad(layer_3, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 4u: { return textureSampleGrad(layer_4, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 5u: { return textureSampleGrad(layer_5, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 6u: { return textureSampleGrad(layer_6, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 7u: { return textureSampleGrad(layer_7, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 8u: { return textureSampleGrad(layer_8, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 9u: { return textureSampleGrad(layer_9, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 10u: { return textureSampleGrad(layer_10, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 11u: { return textureSampleGrad(layer_11, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 12u: { return textureSampleGrad(layer_12, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 13u: { return textureSampleGrad(layer_13, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 14u: { return textureSampleGrad(layer_14, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 15u: { return textureSampleGrad(layer_15, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 16u: { return textureSampleGrad(layer_16, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 17u: { return textureSampleGrad(layer_17, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 18u: { return textureSampleGrad(layer_18, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 19u: { return textureSampleGrad(layer_19, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 20u: { return textureSampleGrad(layer_20, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 21u: { return textureSampleGrad(layer_21, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 22u: { return textureSampleGrad(layer_22, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 23u: { return textureSampleGrad(layer_23, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 24u: { return textureSampleGrad(layer_24, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 25u: { return textureSampleGrad(layer_25, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 26u: { return textureSampleGrad(layer_26, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 27u: { return textureSampleGrad(layer_27, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 28u: { return textureSampleGrad(layer_28, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 29u: { return textureSampleGrad(layer_29, layer_sampler, p.uv, p.ddx, p.ddy); }
        case 30u: { return textureSampleGrad(layer_30, layer_sampler, p.uv, p.ddx, p.ddy); }
        default: { return textureSampleGrad(layer_31, layer_sampler, p.uv, p.ddx, p.ddy); }
    }
}

// The normal map may have only two channels (BC5): the third is derived.
fn unpack_normal(texel: vec4<f32>, strength: f32) -> vec3<f32> {
    let xy = (texel.rg * 2.0 - 1.0) * strength;
    return vec3<f32>(xy, sqrt(max(1.0 - dot(xy, xy), 0.01)));
}

//<graph
fn graph_surface(layer: u32, axis: u32, p: Projection, position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
    return Surface(vec3<f32>(0.0), normal, 1.0, 0.0, 1.0, vec3<f32>(0.0), 0.5, 0.5, 0.0);
}
//graph>

// Integer-hashed smooth value noise in world coordinates (stable even at +/- 5 km).
fn hash2_u32(p: vec2<i32>) -> f32 {
    var n = bitcast<u32>(p.x) * 374761393u + bitcast<u32>(p.y) * 668265263u;
    n = (n ^ (n >> 13u)) * 1274126177u;
    return f32((n ^ (n >> 16u)) & 0x00ffffffu) * (1.0 / 16777216.0);
}

fn value_noise_2d(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2_u32(i);
    let b = hash2_u32(i + vec2<i32>(1, 0));
    let c = hash2_u32(i + vec2<i32>(0, 1));
    let d = hash2_u32(i + vec2<i32>(1, 1));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Metres between the crowns of a far wood.
const CROWN_SPACING: f32 = 6.5;

fn hash3_u32(p: vec3<i32>) -> vec3<f32> {
    var n = bitcast<u32>(p.x) * 374761393u + bitcast<u32>(p.y) * 668265263u + bitcast<u32>(p.z) * 1440662683u;
    n = (n ^ (n >> 13u)) * 1274126177u;
    n = n ^ (n >> 16u);
    return vec3<f32>(vec3<u32>(n, n >> 10u, n >> 20u) & vec3<u32>(1023u)) / 1023.0;
}

// The crown nearest to `p`, with crowns about one unit apart: from its middle to `p`,
// and in w a number of its own. In space and not over the plan of the ground, or on a
// steep slope the crowns would be stripes.
fn nearest_crown(p: vec3<f32>) -> vec4<f32> {
    let base = vec3<i32>(floor(p - 0.5));
    var nearest = vec4<f32>(0.0);
    var least = 1e9;
    for (var i = 0; i < 8; i++) {
        let cell = base + vec3<i32>(i & 1, (i >> 1u) & 1, i >> 2u);
        let random = hash3_u32(cell);
        let to = p - (vec3<f32>(cell) + 0.5 + (random - 0.5) * 0.7);
        let squared = dot(to, to);
        if squared < least {
            least = squared;
            nearest = vec4<f32>(to, fract(random.x * 7.0 + random.y * 3.0));
        }
    }
    return nearest;
}

// Low-frequency (x) and mid-frequency (y) world-space variation for anti-tiling.
fn macro_noise(p: vec2<f32>) -> vec2<f32> {
    let n1 = value_noise_2d(p * 0.045);
    let n2 = value_noise_2d(p * 0.014 + vec2<f32>(31.7, 17.3));
    let n3 = value_noise_2d(p * 0.14 + vec2<f32>(5.1, 11.9));
    return vec2<f32>(0.55 * n1 + 0.45 * n2, 0.5 * n1 + 0.5 * n3);
}

// Rotated (37 deg) and scaled (0.31x) projection for distant macro anti-tiling.
const ANTI_COS: f32 = 0.7986355;
const ANTI_SIN: f32 = 0.6018150;
const ANTI_SCALE: f32 = 0.31;

fn far_projection(p: Projection) -> Projection {
    let rot = mat2x2<f32>(vec2<f32>(ANTI_COS, ANTI_SIN), vec2<f32>(-ANTI_SIN, ANTI_COS));
    return Projection(
        (rot * p.uv) * ANTI_SCALE + vec2<f32>(0.37, 0.73),
        (rot * p.ddx) * ANTI_SCALE,
        (rot * p.ddy) * ANTI_SCALE,
    );
}

// A layer seen by a projection, with the normal already in world space.
// `axis`: the one it looks along, 0 X, 1 Y, 2 Z (from above). On the walls the
// picture stands upright, on the ground its top is towards +X and its right
// towards +Y: the same projections as the Triplanar node of the materials.
// The height map of a layer as the relief takes it, from 0 to 1. The pictures of the layer
// are seen from above: on a wall they would run down in streaks. So a step in the height
// map is as wide as it is tall, or wider: the taller the relief, the softer the map.
@if(TERRAIN_VIRTUAL)
fn relief_height(layer: u32, p: Projection) -> f32 {
    let data = terrain.layers[layer];
    let width = data.relief.x * RELIEF_SOFTNESS * data.params.x;
    let wide = Projection(
        p.uv,
        vec2<f32>(max(length(p.ddx), width), 0.0),
        vec2<f32>(0.0, max(length(p.ddy), width)),
    );
    var sum = 0.0;
    for (var i = 0u; i < 4u; i++) {
        // A quarter of a texel around: the slopes have no corners at the texels.
        let corner = vec2<f32>(f32(i & 1u), f32(i >> 1u)) - 0.5;
        let at = Projection(p.uv + corner * 0.5 * (wide.ddx + wide.ddy), wide.ddx, wide.ddy);
        if data.textures.w != NO_TEXTURE {
            sum += sample_layer(data.textures.w, at).r;
        } else if data.textures.x != NO_TEXTURE {
            sum += saturate(dot(sample_layer(data.textures.x, at).rgb, vec3<f32>(0.299, 0.587, 0.114)) * 1.45);
        } else {
            sum += 0.5;
        }
    }
    return sum * 0.25;
}

fn project(
    layer: u32,
    axis: u32,
    position: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    normal: vec3<f32>,
    pixel: vec4<f32>,
    dist: f32,
    macro_v: vec2<f32>,
) -> Surface {
    let data = terrain.layers[layer];
    let flags = u32(data.params.w);
    let scale = data.params.x;
    var p: Projection;
    // V goes down the picture.
    let up = vec2<f32>(scale, -scale);
    if axis == 2u {
        p = Projection(position.yx * up, dx.yx * up, dy.yx * up);
    } else if axis == 0u {
        p = Projection(position.yz * up, dx.yz * up, dy.yz * up);
    } else {
        p = Projection(position.xz * up, dx.xz * up, dy.xz * up);
    }
    if (flags & LAYER_GRAPH) != 0u {
        return graph_surface(layer, axis, p, position, normal, pixel);
    }
    let anti = (flags & LAYER_ANTI_TILING) != 0u;
    let far_t = select(
        0.0,
        clamp(smoothstep(6.0, 42.0, dist) * 0.62 + (macro_v.y - 0.35) * smoothstep(3.0, 14.0, dist) * 0.35, 0.0, 0.78),
        anti,
    );
    let p_far = far_projection(p);

    var out: Surface;
    out.reflectance = 0.5;
    out.emissive = vec3<f32>(0.0);
    out.albedo = data.color.rgb;
    if data.textures.x != NO_TEXTURE {
        var col = sample_layer(data.textures.x, p).rgb;
        if far_t > 0.01 {
            col = mix(col, sample_layer(data.textures.x, p_far).rgb, far_t);
        }
        out.albedo *= col;
    }
    out.roughness = data.color.a;
    out.metallic = data.params.z;
    out.occlusion = 1.0;
    let has_orm = data.textures.z != NO_TEXTURE && (flags & LAYER_PACKED) != 0u;
    if data.textures.z != NO_TEXTURE {
        var texel = sample_layer(data.textures.z, p);
        if far_t > 0.01 {
            texel = mix(texel, sample_layer(data.textures.z, p_far), far_t);
        }
        out.roughness *= texel.g;
        if has_orm {
            out.occlusion = texel.r;
            out.metallic *= texel.b;
        }
    }
    if anti {
        // Subtle macro brightness, warm/cool earth shift and roughness breakup (0 extra texture reads).
        let macro_gain = mix(0.86, 1.14, macro_v.x);
        let earth_tint = mix(vec3<f32>(0.96, 1.0, 1.04), vec3<f32>(1.04, 1.0, 0.95), macro_v.y);
        out.albedo *= macro_gain * earth_tint;
        out.roughness = clamp(out.roughness + (macro_v.x - 0.5) * 0.12, 0.045, 1.0);
    }

    // Micro-height for height-based layer blending (explicit height map, or ORM AO + luminance).
    if data.textures.w != NO_TEXTURE {
        var h = sample_layer(data.textures.w, p).r;
        if far_t > 0.01 {
            h = mix(h, sample_layer(data.textures.w, p_far).r, far_t);
        }
        out.height = h;
    } else {
        let lum = dot(out.albedo, vec3<f32>(0.299, 0.587, 0.114));
        let auto_h = select(saturate(lum * 1.45), 0.55 * out.occlusion + 0.45 * saturate(lum * 1.35), has_orm);
        out.height = saturate(auto_h + (macro_v.y - 0.5) * 0.14);
    }
    // Without what changes with the distance: the ground must not move under who walks.
@if(TERRAIN_VIRTUAL)
    out.relief = (relief_height(layer, p) - 0.5) * data.relief.x;
@if(!TERRAIN_VIRTUAL)
    out.relief = 0.0;
    // Subtle cavity darkening in recessed micro-height crevices.
    out.occlusion *= mix(0.88, 1.0, out.height);

    out.normal = normal;
    if data.textures.y != NO_TEXTURE {
        // Whiteout: the details add up to the slope of the terrain. The red of
        // the normal map goes with U, the green to the top of the picture,
        // against V.
        var t = unpack_normal(sample_layer(data.textures.y, p), data.params.y);
        if far_t > 0.01 {
            let tf = unpack_normal(sample_layer(data.textures.y, p_far), data.params.y * 0.85);
            // Counter-rotate the macro normal map's XY back into the original UV basis.
            let tf_unrot = vec3<f32>(
                ANTI_COS * tf.x + ANTI_SIN * tf.y,
                -ANTI_SIN * tf.x + ANTI_COS * tf.y,
                tf.z,
            );
            t = normalize(mix(t, tf_unrot, far_t));
        }
        if axis == 2u {
            out.normal = normalize(vec3<f32>(normal.x + t.y * normal.z, normal.y + t.x * normal.z, normal.z * t.z));
        } else if axis == 0u {
            out.normal = normalize(vec3<f32>(normal.x * t.z, normal.y + t.x * abs(normal.x), normal.z + t.y * abs(normal.x)));
        } else {
            out.normal = normalize(vec3<f32>(normal.x + t.x * abs(normal.y), normal.y * t.z, normal.z + t.y * abs(normal.y)));
        }
    }
    return out;
}

fn add(sum: ptr<function, Surface>, s: Surface, weight: f32) {
    (*sum).albedo += s.albedo * weight;
    (*sum).normal += s.normal * weight;
    (*sum).roughness += s.roughness * weight;
    (*sum).metallic += s.metallic * weight;
    (*sum).occlusion += s.occlusion * weight;
    (*sum).emissive += s.emissive * weight;
    (*sum).height += s.height * weight;
    (*sum).relief += s.relief * weight;
}

// The terrain normal from the full heightmap: it does not change with the level of detail.
@if(!TERRAIN_VIRTUAL)
fn terrain_normal(uv: vec2<f32>, instance_index: u32) -> vec3<f32> {
    let slope = textureSample(slopes, data_sampler, uv).rg;
    return normalize(mesh_functions::mesh_normal_local_to_world(vec3<f32>(-slope, 1.0), instance_index));
}

fn eval_layer(
    layer: u32,
    position: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    normal: vec3<f32>,
    pixel: vec4<f32>,
    blend: vec3<f32>,
    dist: f32,
    macro_v: vec2<f32>,
) -> Surface {
    if (u32(terrain.layers[layer].params.w) & LAYER_TRIPLANAR) == 0u {
        return project(layer, 2u, position, dx, dy, normal, pixel, dist, macro_v);
    }
    var acc = Surface(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0, 0.0, vec3<f32>(0.0), 0.0, 0.5, 0.0);
    var wsum = 0.0;
    for (var axis = 0u; axis < 3u; axis++) {
        if blend[axis] > 0.01 {
            add(&acc, project(layer, axis, position, dx, dy, normal, pixel, dist, macro_v), blend[axis]);
            wsum += blend[axis];
        }
    }
    let inv = 1.0 / max(wsum, 1e-4);
    return Surface(
        acc.albedo * inv,
        normalize(acc.normal + normal * 1e-4),
        acc.roughness * inv,
        acc.metallic * inv,
        acc.occlusion * inv,
        acc.emissive * inv,
        acc.height * inv,
        0.5,
        acc.relief * inv,
    );
}

// From a pixel to the next ones, in the UVs of the terrain: the weights are read also where
// not all the pixels around do it.
var<private> uv_dx: vec2<f32>;
var<private> uv_dy: vec2<f32>;

// What a view sees of the ground.
@if(!TERRAIN_VIRTUAL)
fn terrain_surface(uv: vec2<f32>, position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
    // The textures as sharp as the view wants them: more so with an upscaler, which draws
    // fewer pixels than it shows.
    let bias = exp2(layer_mip_bias());
    let dx = dpdx(position) * bias;
    let dy = dpdy(position) * bias;
    let dist = length(position - view.world_position);
    uv_dx = dpdx(uv);
    uv_dy = dpdy(uv);
@if(!TERRAIN_PROXY) {
    if ground.terrain_reads != 0u {
        return surface_in_pages(uv, position, dx, dy, dist, normal, pixel);
    }
}
    return layered_surface(uv, position, dx, dy, dist, normal, pixel);
}

// From a pixel to the next one, for the pages. `normal`: the one of the terrain, without its
// relief.
@if(!TERRAIN_VIRTUAL && !TERRAIN_PROXY)
fn page_step(step: vec3<f32>, position: vec3<f32>, normal: vec3<f32>) -> vec2<f32> {
    // The pixels of a view are all the same height, in a perspective one per metre of distance.
    let away = select(1.0, length(position - view.world_position), view.clip_from_view[3][3] == 0.0);
    let pixel = away * 2.0 / (view.clip_from_view[1][1] * view.viewport.w) * exp2(layer_mip_bias());
    return ground_step((ground.local_from_world * vec4<f32>(step, 0.0)).xy, pixel, normal.z);
}

// The look of the ground from its virtual texture. Very near the layers are sharper than
// its finest page, and take over.
@if(!TERRAIN_VIRTUAL && !TERRAIN_PROXY)
fn surface_in_pages(
    uv: vec2<f32>,
    position: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    dist: f32,
    normal: vec3<f32>,
    pixel: vec4<f32>,
) -> Surface {
    let place = (ground.local_from_world * vec4<f32>(position, 1.0)).xy;
    let across = page_step(dx, position, normal);
    let down = page_step(dy, position, normal);
    let look = ground_surface_at(place, across, down);
    let part = ground_trust(look, ground_level(across, down));
    var near: Surface;
    if part < 1.0 {
        near = layered_surface(uv, position, dx, dy, dist, normal, pixel);
        if part <= 0.0 {
            return near;
        }
    }
    var out: Surface;
    out.albedo = look.color;
    // Normals go with the inverse transpose.
    out.normal = normalize((vec4<f32>(look.normal, 0.0) * ground.local_from_world).xyz);
    out.roughness = look.roughness;
    out.metallic = look.metallic;
    out.occlusion = look.occlusion;
    out.emissive = vec3<f32>(0.0);
    out.reflectance = 0.5;
    // The woods from afar change with the distance: they are not in the pages.
    let a = textureSampleGrad(weights_a, data_sampler, uv, uv_dx, uv_dy);
    let b = textureSampleGrad(weights_b, data_sampler, uv, uv_dx, uv_dy);
    // As sharp as `layered_surface` makes them: from where trees are not drawn any more, the
    // heights of the layers are all the same.
    let most = max(max(max(a.x, a.y), max(a.z, a.w)), max(max(b.x, b.y), max(b.z, b.w)));
    let floor_score = select(0.0, max(most - blend_depth(), 0.0), terrain.shading.x > 0.001);
    let near_a = max(a - floor_score, vec4<f32>(0.0));
    let near_b = max(b - floor_score, vec4<f32>(0.0));
    let total = max(dot(near_a, vec4<f32>(1.0)) + dot(near_b, vec4<f32>(1.0)), 1e-4);
    var weights = array<f32, 8>(near_a.x, near_a.y, near_a.z, near_a.w, near_b.x, near_b.y, near_b.z, near_b.w);
    out = with_woods(out, &weights, 1.0 / total, position, dx, dy, dist, normal);
    if part < 1.0 {
        out.albedo = mix(near.albedo, out.albedo, part);
        out.normal = normalize(mix(near.normal, out.normal, part));
        out.roughness = mix(near.roughness, out.roughness, part);
        out.metallic = mix(near.metallic, out.metallic, part);
        out.occlusion = mix(near.occlusion, out.occlusion, part);
        out.emissive = near.emissive * (1.0 - part);
        out.reflectance = mix(near.reflectance, out.reflectance, part);
    }
    return out;
}

// Woods whose trees are too far to be drawn. Without this a wooded slope turns into a lawn
// at the distance where the last tree fades out. `scale`: what the weights add up to.
@if(!TERRAIN_VIRTUAL)
fn with_woods(
    surface: Surface,
    weights: ptr<function, array<f32, 8>>,
    scale: f32,
    position: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    dist: f32,
    normal: vec3<f32>,
) -> Surface {
    var out = surface;
    var wood = 0.0;
    var wood_color = vec3<f32>(0.0);
    for (var layer = 0u; layer < terrain.layer_count; layer++) {
        let canopy = terrain.layers[layer].canopy;
        if canopy.a <= 0.0 || (*weights)[layer] <= 0.0 {
            continue;
        }
@if(TERRAIN_HORIZON)
        // No tree grows out there: until one is almost among them, its woods are these.
        let there = smoothstep(30.0, 80.0, dist);
@else
        let there = smoothstep(canopy.a * 0.6, canopy.a, dist);
        let part = (*weights)[layer] * scale * there;
        wood += part;
        wood_color += canopy.rgb * part;
    }
    if wood > 0.001 {
        // Round crowns, each of its own tone, with the dark between them, and stands of
        // different trees. Crowns smaller than a couple of pixels are flattened out.
        let footprint = max(length(dx), length(dy));
        let bent = position + (vec3<f32>(
            value_noise_2d(position.xy * 0.11),
            value_noise_2d(position.yx * 0.11 + vec2<f32>(5.3, 9.1)),
            0.5,
        ) - 0.5) * 7.0;
        let crown = nearest_crown(bent / CROWN_SPACING);
        let seen = smoothstep(3.5, 1.2, footprint);
        // Taller trees over the others, a few crowns wide: what is left to see of a wood
        // when its crowns are too small.
        let group = nearest_crown(bent / (CROWN_SPACING * 4.2) + vec3<f32>(17.0, 5.0, 11.0));
        let grouped = smoothstep(16.0, 5.0, footprint);
        let open = mix(0.6, smoothstep(0.8, 0.25, length(crown.xyz)), seen)
            * mix(0.85, mix(0.55, 1.1, smoothstep(0.85, 0.3, length(group.xyz))), grouped);
        let stands = value_noise_2d(position.xy * 0.018 + vec2<f32>(11.3, 4.7));
        // Dark conifers and lighter leaves, more of one or of the other from place to place.
        let kind = mix(1.0, select(0.72, 1.24, crown.w * 0.7 + stands * 0.6 > 0.62), seen);
        wood_color *= mix(0.45, 1.3, open) * kind * mix(0.75, 1.25, stands) / wood;
        var domes = crown.xyz * 1.2 * seen + group.xyz * 0.8 * grouped;
        // From nearer a crown is not one smooth ball: tufts, and the leaves in them.
        let tufted = smoothstep(0.9, 0.3, footprint);
        if tufted > 0.0 {
            let place = position.xy + crown.w * 29.0;
            let tufts = value_noise_2d(place * 0.75);
            let across = value_noise_2d(place.yx * 0.75 + vec2<f32>(7.7, 3.1));
            let leaves = mix(0.5, value_noise_2d(place * 2.9), smoothstep(0.3, 0.1, footprint));
            let twigs = mix(0.5, value_noise_2d(place.yx * 2.9 + vec2<f32>(2.3, 8.9)), smoothstep(0.3, 0.1, footprint));
            let full = smoothstep(0.2, 0.8, tufts * 0.55 + leaves * 0.45);
            wood_color *= mix(1.0, mix(0.3, 1.35, full), tufted);
            domes += vec3<f32>(tufts + leaves - 1.0, across + twigs - 1.0, 0.0) * 1.5 * tufted;
        }
        out.albedo = mix(out.albedo, wood_color, wood);
        out.normal = normalize(mix(out.normal, normalize(normal + domes), wood));
        out.roughness = mix(out.roughness, 1.0, wood);
        // Leaves turned every way have no sheen: with one, the crowns against the sun
        // were rows of white dashes.
        out.reflectance *= 1.0 - wood;
        out.occlusion = mix(out.occlusion, mix(0.35, 0.95, open), wood);
    }
    return out;
}

// How much less than the strongest layer another one may count and still be seen.
fn blend_depth() -> f32 {
    return mix(0.32, 0.14, terrain.shading.x);
}

// The layers in a point. `dx`, `dy`: from there to the next pixels, in metres; `dist`: how
// far who looks is.
fn layered_surface(
    uv: vec2<f32>,
    position: vec3<f32>,
    dx: vec3<f32>,
    dy: vec3<f32>,
    dist: f32,
    normal: vec3<f32>,
    pixel: vec4<f32>,
) -> Surface {
    let macro_v = macro_noise(position.xy);
@if(TERRAIN_HORIZON)
    // Beyond the border the terrain goes on as its own mirror image (`horizon.rs`).
    let sample_uv = clamp(vec2<f32>(1.0) - abs(vec2<f32>(1.0) - fract(uv * 0.5) * 2.0), vec2<f32>(0.001), vec2<f32>(0.999));
@else
    let sample_uv = uv;
    var a = textureSampleGrad(weights_a, data_sampler, sample_uv, uv_dx, uv_dy);
    var b = textureSampleGrad(weights_b, data_sampler, sample_uv, uv_dx, uv_dy);
@if(TERRAIN_HORIZON)
    // A small terrain has foothills instead of its image, with layers of their own.
    let foothills = 1.0 - smoothstep(1000.0, 2000.0, f32(min(terrain.size.x, terrain.size.y)) * terrain.spacing);
@if(TERRAIN_HORIZON) {
    // Distance in metres past the terrain rectangle, derived from unclamped skirt UVs.
    // Quickly dissolve border-clamped weights (e.g. painted roads or border cliffs) with
    // organic noise breakup so nothing forms long radial fingers even from directly above.
    let span = vec2<f32>(terrain.size) * terrain.spacing;
    let over_uv = max(max(-uv, uv - vec2<f32>(1.0)), vec2<f32>(0.0));
    let border_dist = length(over_uv * span);
    let border_fade = smoothstep(0.0, 52.0, border_dist + (macro_v.y - 0.5) * 22.0) * foothills;
    if border_fade > 0.001 {
        var rock_layer = 255u;
        for (var l = 0u; l < terrain.layer_count; l++) {
            if (u32(terrain.layers[l].params.w) & LAYER_TRIPLANAR) != 0u {
                rock_layer = l;
                break;
            }
        }
        var far_a = vec4<f32>(1.0, 0.0, 0.0, 0.0);
        var far_b = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        if rock_layer < 8u && rock_layer != 0u {
            // The hills beyond the border carry on what the terrain is like near it:
            // rock on what is steep, and more of it the higher they rise, from the
            // border on. (It used to come in only 140 m out and only on the steepest
            // faces: a valley of rock ended in smooth green hills.)
            let steep = smoothstep(0.07, 0.24, (1.0 - saturate(normal.z)) + (macro_v.x - 0.5) * 0.10);
            let high = smoothstep(30.0, 110.0, position.z + (macro_v.y - 0.5) * 50.0);
            let rock_t = saturate(max(steep, high * 0.9)) * smoothstep(0.0, 60.0, border_dist);
            far_a.x = 1.0 - rock_t;
            if rock_layer < 4u {
                far_a[rock_layer] = rock_t;
            } else {
                far_b[rock_layer - 4u] = rock_t;
            }
        }
        a = mix(a, far_a, border_fade);
        b = mix(b, far_b, border_fade);
    }
}
    // How much the three projections weigh (only for triplanar layers).
    var blend = pow(abs(normal), vec3<f32>(6.0));
    blend /= blend.x + blend.y + blend.z;

    var raw_w = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
    var evals: array<Surface, 8>;
    var active_mask = 0u;
    var active_count = 0u;
    for (var layer = 0u; layer < terrain.layer_count; layer++) {
        // The textures of a layer that is not there are not read.
        if raw_w[layer] < 0.004 {
            continue;
        }
        evals[layer] = eval_layer(layer, position, dx, dy, normal, pixel, blend, dist, macro_v);
        active_mask |= 1u << layer;
        active_count += 1u;
    }

    let hb = terrain.shading.x;
    var weights = raw_w;
    if hb > 0.001 && active_count > 1u {
        var scores = array<f32, 8>(-1e9, -1e9, -1e9, -1e9, -1e9, -1e9, -1e9, -1e9);
        var max_score = -1e9;
        for (var layer = 0u; layer < terrain.layer_count; layer++) {
            if (active_mask & (1u << layer)) == 0u {
                continue;
            }
            let w = raw_w[layer];
            // Attenuate height modulation at pure 0 and pure 1 so faint layers never pop
            // and pure painted interiors stay 100% unchanged.
            let s = w + (evals[layer].height - 0.5) * hb * 1.15 * (4.0 * w * (1.0 - w));
            scores[layer] = s;
            max_score = max(max_score, s);
        }
        let floor_score = max_score - blend_depth();
        for (var layer = 0u; layer < terrain.layer_count; layer++) {
            if (active_mask & (1u << layer)) == 0u {
                weights[layer] = 0.0;
            } else {
                weights[layer] = max(scores[layer] - floor_score, 0.0);
            }
        }
    }

    var sum = Surface(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0, 0.0, vec3<f32>(0.0), 0.0, 0.5, 0.0);
    var total = 0.0;
    // The shape goes from a layer to the next with the painted weights: with the sharp
    // ones the ground had a wall between two layers, and the textures ran down it.
    var relief = 0.0;
    var painted = 0.0;
    for (var layer = 0u; layer < terrain.layer_count; layer++) {
        if (active_mask & (1u << layer)) == 0u {
            continue;
        }
        relief += evals[layer].relief * raw_w[layer];
        painted += raw_w[layer];
        let w = weights[layer];
        if w > 0.0 {
            total += w;
            add(&sum, evals[layer], w);
        }
    }
    let scale = 1.0 / max(total, 1e-4);
    var out: Surface;
    out.albedo = sum.albedo * scale;
    out.normal = normalize(sum.normal + normal * 1e-4);
    out.roughness = sum.roughness * scale;
    out.metallic = sum.metallic * scale;
    out.occlusion = sum.occlusion * scale;
    out.emissive = sum.emissive * scale;
    out.height = sum.height * scale;
    out.relief = relief / max(painted, 1e-4);
    out.reflectance = 0.5;

@if(!TERRAIN_VIRTUAL)
    out = with_woods(out, &weights, scale, position, dx, dy, dist, normal);
@if(TERRAIN_HORIZON) {
    // Distant hills: break up uniform green with forest-belt canopy tones and soften
    // grazing normals / colour saturation into subtle atmospheric aerial perspective.
    // Only on made-up foothills: the image of a real terrain has the haze of the air.
    let far_env = smoothstep(140.0, 700.0, dist) * foothills;
    if far_env > 0.001 {
        let belt = value_noise_2d(position.xy * 0.0038 + vec2<f32>(7.3, 19.1));
        let canopy = value_noise_2d(position.xy * 0.022 + vec2<f32>(31.4, 5.2));
        let forest = smoothstep(0.28, 0.72, belt * 0.68 + canopy * 0.32) * smoothstep(0.26, 0.06, 1.0 - saturate(normal.z));
        let forest_tint = mix(vec3<f32>(1.06, 1.03, 0.94), vec3<f32>(0.54, 0.68, 0.52), forest);
        out.albedo *= mix(vec3<f32>(1.0), forest_tint, far_env * 0.85);

        let haze = smoothstep(420.0, 3400.0, dist);
        let luma = dot(out.albedo, vec3<f32>(0.299, 0.587, 0.114));
        // Gentle desaturation and slight value lift so backlit distant ranges stay misty rather than black-blue.
        let airy = mix(out.albedo, vec3<f32>(luma * 1.18 + 0.035), 0.52);
        out.albedo = mix(out.albedo, airy, haze * 0.72);
        out.roughness = mix(out.roughness, 0.96, far_env);
        out.normal = normalize(mix(out.normal, vec3<f32>(0.0, 0.0, 1.0), haze * 0.45));
    }
}
    return out;
}

// The Shader Complexity view: the cost, which is in the base colour, and how much the
// ground faces the camera (as `complexity_material.wesl`).
@if(TERRAIN_COST && !TERRAIN_VIRTUAL && !PREPASS_PIPELINE)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
@if(TERRAIN_HORIZON)
    let normal = normalize(in.world_normal);
@else
    let normal = terrain_normal(in.uv, in.instance_index);
    let facing = abs(dot(normal, normalize(view.world_position - in.world_position.xyz)));
    let cost = pbr_input_from_standard_material(in, is_front).material.base_color.r;
    var out: FragmentOutput;
    out.color = vec4<f32>(cost, 0.45 + 0.55 * facing, 0.0, 0.0);
    return out;
}

// Forward and G-buffer.
@if(!TERRAIN_VIRTUAL && ((PREPASS_PIPELINE && DEFERRED_PREPASS) || (!PREPASS_PIPELINE && !TERRAIN_COST)))
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
@if(TERRAIN_HORIZON)
    let normal = normalize(in.world_normal);
@else
    let normal = terrain_normal(in.uv, in.instance_index);
    let surface = terrain_surface(in.uv, in.world_position.xyz, normal, in.position);
    pbr_input.material.base_color = vec4<f32>(surface.albedo, 1.0);
    pbr_input.material.metallic = saturate(surface.metallic);
    pbr_input.material.perceptual_roughness = clamp(surface.roughness, 0.045, 1.0);
    pbr_input.material.reflectance = vec3<f32>(surface.reflectance);
    pbr_input.material.emissive = vec4<f32>(surface.emissive, pbr_input.material.emissive.a);
    pbr_input.diffuse_occlusion = pbr_input.diffuse_occlusion * surface.occlusion;
    pbr_input.world_normal = normal;
    pbr_input.N = surface.normal;
@if(!TERRAIN_PROXY) {
    if ground.view != 0u {
        // What the virtual texture holds, in place of the ground.
        let place = (ground.local_from_world * vec4<f32>(in.world_position.xyz, 1.0)).xy;
        let bias = exp2(layer_mip_bias());
        let across = page_step(dpdx(in.world_position.xyz) * bias, in.world_position.xyz, normal);
        let down = page_step(dpdy(in.world_position.xyz) * bias, in.world_position.xyz, normal);
        pbr_input.material.base_color = vec4<f32>(ground_view_color(ground_surface_at(place, across, down), place), 1.0);
        pbr_input.material.flags |= pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT;
        pbr_input.material.emissive = vec4<f32>(0.0);
    }
}

@if(PREPASS_PIPELINE)
    var out = deferred_output(in, pbr_input);
@if(PREPASS_PIPELINE && NORMAL_PREPASS)
    out.normal = vec4<f32>(surface.normal * 0.5 + vec3<f32>(0.5), 1.0);
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    out.color = pbr_functions::apply_pbr_lighting(pbr_input);
@if(!PREPASS_PIPELINE)
    out.color = pbr_functions::main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}

// Prepass of normals and motion vectors.
@if(!TERRAIN_VIRTUAL && PREPASS_PIPELINE && !DEFERRED_PREPASS && PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var out: FragmentOutput;
@if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
@if(NORMAL_PREPASS) {
@if(TERRAIN_HORIZON)
    let normal = normalize(in.world_normal);
@else
    let normal = terrain_normal(in.uv, in.instance_index);
    out.normal = vec4<f32>(terrain_surface(in.uv, in.world_position.xyz, normal, in.position).normal * 0.5 + vec3<f32>(0.5), 1.0);
}
@if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    return out;
}

// ---------------------------------------------------------------------------
// The runtime virtual texture of the ground (`virtual_texture.rs`): the layers seen from
// above, one texel at a time. With `TERRAIN_PAGES`, what they look like, in pages; without
// it their shape, in the levels around the camera.

@if(TERRAIN_VIRTUAL)
struct VirtualGround {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    // 1, or 0 when the ground is not given its relief.
    relief: f32,
}

@if(TERRAIN_VIRTUAL)
struct VirtualPiece {
    // The rectangle of the texture to draw, in texels.
    first: vec2<u32>,
    size: vec2<u32>,
    // The place of a texel, counted from the origin of the terrain: the first one of the
    // rectangle in a page, the first one of the window in a level.
    origin: vec2<i32>,
    // Metres per texel, texels per side of the texture.
    texel: f32,
    texels: u32,
    // How far who looks at it is.
    dist: f32,
    unused_a: f32,
    unused_b: f32,
    unused_c: f32,
}

@if(TERRAIN_VIRTUAL)
@group(1) @binding(0) var<uniform> virtual_ground: VirtualGround;
@if(TERRAIN_VIRTUAL)
@group(1) @binding(1) var<storage, read> virtual_pieces: array<VirtualPiece>;

@if(TERRAIN_VIRTUAL)
struct VirtualVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) piece: u32,
}

@if(TERRAIN_VIRTUAL && TERRAIN_PAGES)
struct VirtualTexel {
    // With metallic.
    @location(0) color: vec4<f32>,
    // X and Y, in the space of the terrain.
    @location(1) normal: vec4<f32>,
    // Roughness and occlusion.
    @location(2) surface: vec4<f32>,
}
@if(TERRAIN_VIRTUAL && !TERRAIN_PAGES)
struct VirtualTexel {
    @location(0) relief: f32,
    @location(1) height: f32,
}

@if(TERRAIN_VIRTUAL)
@vertex
fn virtual_vertex(@builtin(vertex_index) index: u32, @builtin(instance_index) instance: u32) -> VirtualVertex {
    let piece = virtual_pieces[instance];
    let corner = vec2<u32>(index & 1u, index >> 1u);
    let at = vec2<f32>(piece.first + corner * piece.size) / f32(piece.texels);
    return VirtualVertex(vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), instance);
}

@if(TERRAIN_VIRTUAL)
@fragment
fn virtual_fragment(in: VirtualVertex) -> VirtualTexel {
    let piece = virtual_pieces[in.piece];
    let at = vec2<i32>(floor(in.position.xy));
@if(TERRAIN_PAGES)
    let cell = piece.origin + at - vec2<i32>(piece.first);
@if(!TERRAIN_PAGES)
    let texels = i32(piece.texels);
@if(!TERRAIN_PAGES)
    // The ground of this texel: the level goes around its texture.
    let cell = piece.origin + (((at - piece.origin) % texels) + texels) % texels;
    let plane = (vec2<f32>(cell) + 0.5) * piece.texel;

    let last = vec2<f32>(terrain.size - 1u);
    let sample = (plane - terrain.origin) / terrain.spacing;
    let inside = clamp(sample, vec2<f32>(0.0), last);
    let uv = (inside + 0.5) / vec2<f32>(terrain.size);
    let slope = textureSample(slopes, data_sampler, uv).rg;
    let height = surface_height(vec2<u32>(inside), fract(inside));

    let to_world = virtual_ground.world_from_local;
    let position = (to_world * vec4<f32>(plane, height, 1.0)).xyz;
    let dx = (to_world * vec4<f32>(piece.texel, 0.0, slope.x * piece.texel, 0.0)).xyz;
    let dy = (to_world * vec4<f32>(0.0, piece.texel, slope.y * piece.texel, 0.0)).xyz;
    // Normals go with the inverse transpose.
    let normal = normalize((vec4<f32>(-slope, 1.0, 0.0) * virtual_ground.local_from_world).xyz);
    let step = piece.texel / (terrain.spacing * vec2<f32>(terrain.size));
    uv_dx = vec2<f32>(step.x, 0.0);
    uv_dy = vec2<f32>(0.0, step.y);
@if(TERRAIN_PAGES)
    // Who reads the pages filters them again: they are drawn a little sharper.
    let footprint = 0.7;
@if(!TERRAIN_PAGES)
    let footprint = 1.0;
    let surface = layered_surface(uv, position, dx * footprint, dy * footprint, piece.dist, normal, in.position);

    var out: VirtualTexel;
@if(TERRAIN_PAGES) {
    out.color = vec4<f32>(surface.albedo, saturate(surface.metallic));
    out.normal = vec4<f32>(normalize((vec4<f32>(surface.normal, 0.0) * to_world).xyz).xy * 0.5 + 0.5, 0.0, 1.0);
    out.surface = vec4<f32>(clamp(surface.roughness, 0.045, 1.0), saturate(surface.occlusion), 0.0, 1.0);
}
@if(!TERRAIN_PAGES) {
    // Flat at the border, where another mesh begins.
    let border = min(min(sample.x, sample.y), min(last.x - sample.x, last.y - sample.y)) * terrain.spacing;
    let relief = surface.relief * virtual_ground.relief * smoothstep(0.0, 2.0, border);
    let up = normalize(vec3<f32>(-slope, 1.0));
    out.relief = relief;
    // Beyond the border there is nothing to stand on.
    out.height = select(height + relief / up.z, -1e6, border < 0.0);
}
    return out;
}
