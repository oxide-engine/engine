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

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
    render::pbr_prepass_functions,
};
@else
import bevy_pbr::render::forward_io::{VertexOutput, FragmentOutput};

struct Layer {
    // rgb: colore, a: rugosità.
    color: vec4<f32>,
    // Ripetizioni al metro, forza della normale, metallo, flag.
    params: vec4<f32>,
}

const LAYER_NORMAL: u32 = 1u;
const LAYER_SURFACE: u32 = 2u;
const LAYER_PACKED: u32 = 4u;
const LAYER_TRIPLANAR: u32 = 8u;
const LAYER_ALBEDO: u32 = 16u;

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
// Pendenza lungo X e Z, in metri su metri.
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var slopes: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var data_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var weights_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var weights_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var layer_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var albedo_0: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var albedo_1: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var albedo_2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var albedo_3: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var albedo_4: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var albedo_5: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var albedo_6: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(117) var albedo_7: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(118) var normal_0: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(119) var normal_1: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(120) var normal_2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(121) var normal_3: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(122) var normal_4: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(123) var normal_5: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(124) var normal_6: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(125) var normal_7: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(126) var surface_0: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(127) var surface_1: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(128) var surface_2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(129) var surface_3: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(130) var surface_4: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(131) var surface_5: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(132) var surface_6: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(133) var surface_7: texture_2d<f32>;

// ---------------------------------------------------------------------------
// Vertici

const CHUNK_QUADS: u32 = 64u;

// Coordinata lungo un bordo, agganciata al vicino se è più grezzo.
fn snap(value: u32, lod: u32, neighbor: u32) -> u32 {
    return select(value, (value >> neighbor) << neighbor, neighbor > lod);
}

// `tag`: chunk x e y (6 bit ciascuno), livello del chunk e dei vicini a -X,
// +X, -Z, +Z (3 bit ciascuno).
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
    let local = vec4<f32>(plane.x, height, plane.y, 1.0);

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
    out.world_normal = mesh_functions::mesh_normal_local_to_world(vec3<f32>(0.0, 1.0, 0.0), in.instance_index);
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
}

fn sample_albedo(layer: u32, p: Projection) -> vec3<f32> {
    switch layer {
        case 0u: { return textureSampleGrad(albedo_0, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 1u: { return textureSampleGrad(albedo_1, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 2u: { return textureSampleGrad(albedo_2, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 3u: { return textureSampleGrad(albedo_3, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 4u: { return textureSampleGrad(albedo_4, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 5u: { return textureSampleGrad(albedo_5, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 6u: { return textureSampleGrad(albedo_6, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        default: { return textureSampleGrad(albedo_7, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
    }
}

// La normal map può avere solo due canali (BC5): il terzo si ricava.
fn sample_normal(layer: u32, p: Projection, strength: f32) -> vec3<f32> {
    var raw: vec2<f32>;
    switch layer {
        case 0u: { raw = textureSampleGrad(normal_0, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 1u: { raw = textureSampleGrad(normal_1, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 2u: { raw = textureSampleGrad(normal_2, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 3u: { raw = textureSampleGrad(normal_3, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 4u: { raw = textureSampleGrad(normal_4, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 5u: { raw = textureSampleGrad(normal_5, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        case 6u: { raw = textureSampleGrad(normal_6, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
        default: { raw = textureSampleGrad(normal_7, layer_sampler, p.uv, p.ddx, p.ddy).rg; }
    }
    let xy = (raw * 2.0 - 1.0) * strength;
    return vec3<f32>(xy, sqrt(max(1.0 - dot(xy, xy), 0.01)));
}

fn sample_surface(layer: u32, p: Projection) -> vec3<f32> {
    switch layer {
        case 0u: { return textureSampleGrad(surface_0, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 1u: { return textureSampleGrad(surface_1, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 2u: { return textureSampleGrad(surface_2, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 3u: { return textureSampleGrad(surface_3, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 4u: { return textureSampleGrad(surface_4, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 5u: { return textureSampleGrad(surface_5, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        case 6u: { return textureSampleGrad(surface_6, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
        default: { return textureSampleGrad(surface_7, layer_sampler, p.uv, p.ddx, p.ddy).rgb; }
    }
}

// Un layer visto da una proiezione, con la normale già nello spazio del mondo.
// `axis`: 0 da destra, 1 dall'alto, 2 di fronte.
fn project(layer: u32, axis: u32, position: vec3<f32>, dx: vec3<f32>, dy: vec3<f32>, normal: vec3<f32>) -> Surface {
    let data = terrain.layers[layer];
    let flags = u32(data.params.w);
    let scale = data.params.x;
    var p: Projection;
    if axis == 1u {
        p = Projection(position.xz * scale, dx.xz * scale, dy.xz * scale);
    } else if axis == 0u {
        // Sulle pareti l'alto della texture sta in alto.
        let up = vec2<f32>(scale, -scale);
        p = Projection(position.zy * up, dx.zy * up, dy.zy * up);
    } else {
        let up = vec2<f32>(scale, -scale);
        p = Projection(position.xy * up, dx.xy * up, dy.xy * up);
    }
    var out: Surface;
    out.albedo = data.color.rgb;
    if (flags & LAYER_ALBEDO) != 0u {
        out.albedo *= sample_albedo(layer, p);
    }
    out.roughness = data.color.a;
    out.metallic = data.params.z;
    out.occlusion = 1.0;
    if (flags & LAYER_SURFACE) != 0u {
        let texel = sample_surface(layer, p);
        out.roughness *= texel.g;
        if (flags & LAYER_PACKED) != 0u {
            out.occlusion = texel.r;
            out.metallic *= texel.b;
        }
    }
    out.normal = normal;
    if (flags & LAYER_NORMAL) != 0u {
        // Whiteout: i dettagli si sommano alla pendenza del terreno. Il verde
        // della normal map punta verso l'alto dell'immagine, cioè contro la V.
        let t = sample_normal(layer, p, data.params.y);
        if axis == 1u {
            out.normal = normalize(vec3<f32>(normal.x + t.x * normal.y, normal.y * t.z, normal.z - t.y * normal.y));
        } else if axis == 0u {
            out.normal = normalize(vec3<f32>(normal.x * t.z, normal.y + t.y * abs(normal.x), normal.z + t.x * abs(normal.x)));
        } else {
            out.normal = normalize(vec3<f32>(normal.x + t.x * abs(normal.z), normal.y + t.y * abs(normal.z), normal.z * t.z));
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
}

// La normale del terreno dalla heightmap piena: non cambia con il livello di dettaglio.
fn terrain_normal(uv: vec2<f32>, instance_index: u32) -> vec3<f32> {
    let slope = textureSample(slopes, data_sampler, uv).rg;
    return normalize(mesh_functions::mesh_normal_local_to_world(vec3<f32>(-slope.x, 1.0, -slope.y), instance_index));
}

fn terrain_surface(uv: vec2<f32>, position: vec3<f32>, normal: vec3<f32>) -> Surface {
    let a = textureSample(weights_a, data_sampler, uv);
    let b = textureSample(weights_b, data_sampler, uv);
    let dx = dpdx(position);
    let dy = dpdy(position);
    // Quanto pesano le tre proiezioni (solo per i layer triplanari).
    var blend = pow(abs(normal), vec3<f32>(6.0));
    blend /= blend.x + blend.y + blend.z;

    var sum = Surface(vec3<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0, 0.0);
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
            add(&sum, project(layer, 1u, position, dx, dy, normal), weight);
            continue;
        }
        for (var axis = 0u; axis < 3u; axis++) {
            if blend[axis] > 0.01 {
                add(&sum, project(layer, axis, position, dx, dy, normal), weight * blend[axis]);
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
    return out;
}

// Forward e G-buffer.
@if(!PREPASS_PIPELINE || DEFERRED_PREPASS)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let normal = terrain_normal(in.uv, in.instance_index);
    let surface = terrain_surface(in.uv, in.world_position.xyz, normal);
    pbr_input.material.base_color = vec4<f32>(surface.albedo, 1.0);
    pbr_input.material.metallic = saturate(surface.metallic);
    pbr_input.material.perceptual_roughness = clamp(surface.roughness, 0.045, 1.0);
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
    out.normal = vec4<f32>(terrain_surface(in.uv, in.world_position.xyz, normal).normal * 0.5 + vec3<f32>(0.5), 1.0);
}
@if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    return out;
}
