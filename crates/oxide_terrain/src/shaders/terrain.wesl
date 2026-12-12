// Il terreno: una griglia condivisa spostata dalla heightmap, e fino a otto
// layer di materiale mescolati dai pesi dipinti.
//
// Lo stesso modulo serve a tutte le passate di StandardMaterial (forward,
// G-buffer, prepass, ombre), come quello dei materiali a grafo.
//
// Crepe: ogni chunk calcola le posizioni dal numero del campione e con la
// stessa matrice, quindi due chunk vicini danno la stessa posizione bit per
// bit; un bordo verso un vicino più grezzo si aggancia ai suoi campioni.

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
    // rgb: colore, a: rugosità.
    color: vec4<f32>,
    // Ripetizioni al metro, forza della normale, metallo, flag.
    params: vec4<f32>,
    // Texture di colore, normale e superficie (NO_TEXTURE: nessuna).
    textures: vec4<u32>,
}

const LAYER_PACKED: u32 = 1u;
const LAYER_TRIPLANAR: u32 = 2u;
// Lo disegna un materiale a grafo.
const LAYER_GRAPH: u32 = 4u;
const NO_TEXTURE: u32 = 255u;

struct TerrainUniform {
    // Campioni per lato.
    size: vec2<u32>,
    // Posizione locale del campione (0, 0).
    origin: vec2<f32>,
    spacing: f32,
    min_height: f32,
    height_step: f32,
    layer_count: u32,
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
// Le texture di tutti i layer.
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

// Nel layout di vista del prepass `globals` sta in binding 1.
@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> prepass_globals: Globals;

fn terrain_time() -> f32 {
@if(PREPASS_PIPELINE)
    return prepass_globals.time;
@if(!PREPASS_PIPELINE)
    return globals.time;
}

// ---------------------------------------------------------------------------
// Vertici

const CHUNK_QUADS: u32 = 64u;

// Coordinata lungo un bordo, agganciata al vicino se è più grezzo, verso l'angolo più vicino.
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

@if(!TERRAIN_PROXY)
struct TerrainVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) uv: vec2<f32>,
}

@if(!TERRAIN_PROXY)
@vertex
fn vertex(in: TerrainVertex) -> VertexOutput {
    var out: VertexOutput;
    let cell = grid_sample(in.uv, mesh_functions::get_tag(in.instance_index));
    let height = terrain.min_height + f32(textureLoad(heights, cell, 0).r) * terrain.height_step;
    let plane = terrain.origin + vec2<f32>(cell) * terrain.spacing;
    let local = vec4<f32>(plane, height, 1.0);

    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    out.world_position = mesh_functions::mesh_position_local_to_world(world_from_local, local);
    out.position = position_world_to_clip(out.world_position.xyz);
@if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) {
    out.unclipped_depth = out.position.z;
    out.position.z = min(out.position.z, 1.0);
}
@if(VERTEX_UVS_A)
    out.uv = (vec2<f32>(cell) + 0.5) / vec2<f32>(terrain.size);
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
// Superficie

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

// La normal map può avere solo due canali (BC5): il terzo si ricava.
fn unpack_normal(texel: vec4<f32>, strength: f32) -> vec3<f32> {
    let xy = (texel.rg * 2.0 - 1.0) * strength;
    return vec3<f32>(xy, sqrt(max(1.0 - dot(xy, xy), 0.01)));
}

//<graph
fn graph_surface(layer: u32, axis: u32, p: Projection, position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
    return Surface(vec3<f32>(0.0), normal, 1.0, 0.0, 1.0, vec3<f32>(0.0));
}
//graph>

// A layer seen by a projection, with the normal already in world space.
// `axis`: the one it looks along, 0 X, 1 Y, 2 Z (from above). On the walls the
// picture stands upright, on the ground its top is towards +X and its right
// towards +Y: the same projections as the Triplanar node of the materials.
fn project(layer: u32, axis: u32, position: vec3<f32>, dx: vec3<f32>, dy: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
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
    var out: Surface;
    out.emissive = vec3<f32>(0.0);
    out.albedo = data.color.rgb;
    if data.textures.x != NO_TEXTURE {
        out.albedo *= sample_layer(data.textures.x, p).rgb;
    }
    out.roughness = data.color.a;
    out.metallic = data.params.z;
    out.occlusion = 1.0;
    if data.textures.z != NO_TEXTURE {
        let texel = sample_layer(data.textures.z, p);
        out.roughness *= texel.g;
        if (flags & LAYER_PACKED) != 0u {
            out.occlusion = texel.r;
            out.metallic *= texel.b;
        }
    }
    out.normal = normal;
    if data.textures.y != NO_TEXTURE {
        // Whiteout: the details add up to the slope of the terrain. The red of
        // the normal map goes with U, the green to the top of the picture,
        // against V.
        let t = unpack_normal(sample_layer(data.textures.y, p), data.params.y);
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
}

// La normale del terreno dalla heightmap piena: non cambia con il livello di dettaglio.
fn terrain_normal(uv: vec2<f32>, instance_index: u32) -> vec3<f32> {
    let slope = textureSample(slopes, data_sampler, uv).rg;
    return normalize(mesh_functions::mesh_normal_local_to_world(vec3<f32>(-slope, 1.0), instance_index));
}

fn terrain_surface(uv: vec2<f32>, position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
    let a = textureSample(weights_a, data_sampler, uv);
    let b = textureSample(weights_b, data_sampler, uv);
    let dx = dpdx(position);
    let dy = dpdy(position);
    // Quanto pesano le tre proiezioni (solo per i layer triplanari).
    var blend = pow(abs(normal), vec3<f32>(6.0));
    blend /= blend.x + blend.y + blend.z;

    var sum = Surface(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0, 0.0, vec3<f32>(0.0));
    var total = 0.0;
    for (var layer = 0u; layer < terrain.layer_count; layer++) {
        var weight: f32;
        if layer < 4u {
            weight = a[layer];
        } else {
            weight = b[layer - 4u];
        }
        // Le texture di un layer che non c'è non si leggono.
        if weight < 0.004 {
            continue;
        }
        total += weight;
        if (u32(terrain.layers[layer].params.w) & LAYER_TRIPLANAR) == 0u {
            add(&sum, project(layer, 2u, position, dx, dy, normal, pixel), weight);
            continue;
        }
        for (var axis = 0u; axis < 3u; axis++) {
            if blend[axis] > 0.01 {
                add(&sum, project(layer, axis, position, dx, dy, normal, pixel), weight * blend[axis]);
            }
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
    return out;
}

// Forward e G-buffer.
@if(!PREPASS_PIPELINE || DEFERRED_PREPASS)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let normal = terrain_normal(in.uv, in.instance_index);
    let surface = terrain_surface(in.uv, in.world_position.xyz, normal, in.position);
    pbr_input.material.base_color = vec4<f32>(surface.albedo, 1.0);
    pbr_input.material.metallic = saturate(surface.metallic);
    pbr_input.material.perceptual_roughness = clamp(surface.roughness, 0.045, 1.0);
    pbr_input.material.emissive = vec4<f32>(surface.emissive, pbr_input.material.emissive.a);
    pbr_input.diffuse_occlusion = pbr_input.diffuse_occlusion * surface.occlusion;
    pbr_input.world_normal = normal;
    pbr_input.N = surface.normal;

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

// Prepass di normali e motion vector.
@if(PREPASS_PIPELINE && !DEFERRED_PREPASS && PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var out: FragmentOutput;
@if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
@if(NORMAL_PREPASS) {
    let normal = terrain_normal(in.uv, in.instance_index);
    out.normal = vec4<f32>(terrain_surface(in.uv, in.world_position.xyz, normal, in.position).normal * 0.5 + vec3<f32>(0.5), 1.0);
}
@if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    return out;
}
