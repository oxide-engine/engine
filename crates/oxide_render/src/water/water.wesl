// The water material (see `water/mod.rs`).
//
// Vertices: the surface at rest (an ocean patch, a lake or river mesh, a Flow
// grid) moved by the waves: the FFT cascades of the body plus its Gerstner
// waves, scaled down in shallow water and by the zones (the `shore` texture
// around the camera). Ocean patches morph into the next level of detail with
// distance, so the steps between levels do not show.
//
// Surface, drawn in the transparent pass with premultiplied alpha:
// - normals from the cascades (rivers and Flow domains carry them along the
//   flow, in two phases that cross-fade so the stretching never shows);
// - the scene behind shows through, fading with the length of the path
//   through the water (absorption) towards the colour the water scatters;
// - reflections and the sun from the PBR lighting, with water's Fresnel;
// - foam where the waves fold over, along the shore and where the flow is
//   rough; glow through the crests towards the sun.
// From below: the sky through Snell's window, the water's colour beyond it.

import bevy_pbr::render::{
    pbr_functions,
    pbr_types,
    mesh_functions,
    mesh_view_bindings,
    mesh_view_bindings::{view, lights},
    view_transformations::{position_world_to_clip, position_ndc_to_world, frag_coord_to_ndc},
    pbr_fragment::pbr_input_from_standard_material,
    forward_io::{VertexOutput, FragmentOutput},
};

const OCEAN: u32 = 0u;
const MESH: u32 = 1u;
const FLOW: u32 = 2u;
const MAX_GERSTNER: u32 = 8u;
const DRY: f32 = 0.002;

struct WaterUniform {
    counts: vec4<u32>,
    surface: vec4<f32>,
    lengths: vec4<f32>,
    fades: vec4<f32>,
    absorption: vec4<f32>,
    scattering: vec4<f32>,
    foam: vec4<f32>,
    gerstner_a: array<vec4<f32>, 8>,
    gerstner_b: array<vec4<f32>, 8>,
    flow_area: vec4<f32>,
    flow: vec4<f32>,
    shore_area: vec4<f32>,
    lods: array<vec4<f32>, 6>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> water: WaterUniform;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var displacement_map: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var wave_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var normal_map: texture_2d_array<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var flow_state: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var flow_foam: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var flow_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var shore_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var shore_sampler: sampler;

fn mode() -> u32 { return water.counts.x; }
fn cascades() -> u32 { return water.counts.y; }
fn level() -> f32 { return water.surface.x; }
fn time() -> f32 { return water.surface.y; }

// ---------------------------------------------------------------------------
// Shared data

// Scale of the waves at a point (zones, shallow water), 1 outside the texture.
fn wave_scale(rest: vec2<f32>) -> f32 {
    if water.shore_area.w < 0.5 {
        return 1.0;
    }
    let uv = (rest - water.shore_area.xy) / water.shore_area.z;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return 1.0;
    }
    return textureSampleLevel(shore_map, shore_sampler, uv, 0.0).r;
}

// Depth of the bed under the level at a point (large when unknown).
fn bed_depth(rest: vec2<f32>) -> f32 {
    if water.shore_area.w < 0.5 {
        return 1000.0;
    }
    let uv = (rest - water.shore_area.xy) / water.shore_area.z;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return 1000.0;
    }
    return textureSampleLevel(shore_map, shore_sampler, uv, 0.0).g;
}

// The flow state at a point (cell centred, bilinear by hand: the texture is
// 32-bit float): surface height, depth, velocity.
fn flow_at(at: vec2<f32>) -> vec4<f32> {
    let cell = water.flow_area.z;
    let size = vec2<f32>(water.flow_area.w, water.flow.x);
    let p = clamp((at - water.flow_area.xy) / cell, vec2<f32>(0.0), size - 1.0);
    let base = vec2<i32>(floor(p));
    let f = p - floor(p);
    let top = vec2<i32>(size) - 1;
    let a = textureLoad(flow_state, min(base, top), 0);
    let b = textureLoad(flow_state, min(base + vec2<i32>(1, 0), top), 0);
    let c = textureLoad(flow_state, min(base + vec2<i32>(0, 1), top), 0);
    let d = textureLoad(flow_state, min(base + vec2<i32>(1, 1), top), 0);
    // A dry neighbour has no surface: take the wet ones' height.
    var sum = vec4<f32>(0.0);
    var weight = 0.0;
    let w = array<f32, 4>((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y);
    let s = array<vec4<f32>, 4>(a, b, c, d);
    for (var i = 0; i < 4; i++) {
        if s[i].y > DRY {
            sum += s[i] * w[i];
            weight += w[i];
        }
    }
    if weight <= 0.0 {
        return vec4<f32>(a.x, 0.0, 0.0, 0.0);
    }
    var out = sum / weight;
    // Depth fades to nothing towards dry cells.
    out.y = out.y * weight;
    return out;
}

// ---------------------------------------------------------------------------
// Waves

struct Wave {
    offset: vec3<f32>,
    slope: vec2<f32>,
    foam: f32,
}

// The cascades and the Gerstner waves at a point at rest. `fade` > 0 lets
// detail go with distance (fragment); the vertex shader passes 0.
fn waves(rest: vec2<f32>, distance: f32, with_normals: bool, offset_uv: vec2<f32>) -> Wave {
    var out: Wave;
    out.offset = vec3<f32>(0.0);
    out.slope = vec2<f32>(0.0);
    out.foam = 0.0;
    for (var c = 0u; c < cascades(); c++) {
        let fade = 1.0 - smoothstep(water.fades[c] * 0.5, water.fades[c], distance);
        if fade <= 0.0 {
            continue;
        }
        let uv = (rest + offset_uv) / water.lengths[c];
        if with_normals {
            // The maps have no mips: an explicit level, legal anywhere.
            let n = textureSampleLevel(normal_map, wave_sampler, uv, i32(c), 0.0);
            out.slope += n.xy * fade;
            out.foam = max(out.foam, n.w * fade);
        } else {
            out.offset += textureSampleLevel(displacement_map, wave_sampler, uv, i32(c), 0.0).xyz * fade;
        }
    }
    for (var i = 0u; i < water.counts.z; i++) {
        let a = water.gerstner_a[i];
        let b = water.gerstner_b[i];
        let theta = a.z * dot(a.xy, rest) - b.y * time() + b.z;
        let s = sin(theta);
        let c = cos(theta);
        out.offset += vec3<f32>(-a.xy * b.x * s, a.w * c);
        out.slope += -a.xy * a.z * a.w * s;
    }
    return out;
}

// ---------------------------------------------------------------------------
// Vertices

struct WaterVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) uv_b: vec2<f32>,
}

fn morph_range(level: u32) -> vec2<f32> {
    let v = water.lods[level / 2u];
    return select(v.zw, v.xy, level % 2u == 0u);
}

@vertex
fn vertex(in: WaterVertex) -> VertexOutput {
    var out: VertexOutput;
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    var local = in.position;
    var flow = in.uv_b;
    let camera = view.world_position;

    if mode() == OCEAN {
        // CDLOD: odd vertices slide onto the next level's grid as the
        // distance reaches the end of this level's range.
        // The tag: the level, and in bit 16 a quarter of a node drawn at its
        // parent's level with half the quads.
        let tag = mesh_functions::get_tag(in.instance_index);
        let lod = tag & 0xffffu;
        let quads = f32(water.counts.w) * select(1.0, 0.5, (tag >> 16u) != 0u);
        let first = (world_from_local * vec4<f32>(local, 1.0)).xyz;
        let height = abs(camera.z - level());
        let d = length(vec2<f32>(length(first.xy - camera.xy), height));
        let range = morph_range(lod);
        let morph = clamp((d - range.x) / max(range.y - range.x, 1e-3), 0.0, 1.0);
        let odd = fract(in.uv * 0.5) * 2.0;
        local = vec3<f32>(local.xy - odd / quads * morph, local.z);
    }

    var world = (world_from_local * vec4<f32>(local, 1.0)).xyz;
    let rest = world.xy;
    var scale = wave_scale(rest);

    if mode() == OCEAN {
        world.z = level();
        // Waves shorten and drop in shallow water instead of walking onto
        // the beach at full height.
        scale *= smoothstep(0.0, 6.0, bed_depth(rest));
    } else if mode() == FLOW {
        let state = flow_at(rest);
        if state.y > DRY {
            world.z = state.x;
        } else {
            // Dry: under the bed, out of sight.
            world.z = state.x - 0.1;
        }
        flow = state.zw;
        scale *= smoothstep(0.0, 0.5, state.y);
    } else {
        // Lakes and rivers: the flow is in the entity's space.
        flow = (world_from_local * vec4<f32>(flow, 0.0, 0.0)).xy;
    }

    let wave = waves(rest, 0.0, false, vec2<f32>(0.0));
    world += wave.offset * scale;

    out.world_position = vec4<f32>(world, 1.0);
    out.position = position_world_to_clip(world);
    out.world_normal = vec3<f32>(0.0, 0.0, 1.0);
@if(VERTEX_UVS_A)
    out.uv = rest;
@if(VERTEX_UVS_B)
    out.uv_b = flow;
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = in.instance_index;
    return out;
}

// ---------------------------------------------------------------------------
// Surface

fn schlick(f0: f32, cos_theta: f32) -> f32 {
    return f0 + (1.0 - f0) * pow(1.0 - saturate(cos_theta), 5.0);
}

// The depth of the opaque scene at a pixel, NDC (0 = far with reversed Z).
fn scene_depth(frag: vec2<f32>) -> f32 {
@if(DEPTH_PREPASS)
    return textureLoad(mesh_view_bindings::depth_prepass_texture, vec2<i32>(frag), 0);
@if(!DEPTH_PREPASS)
    return 0.0;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let world = in.world_position.xyz;
    // The side of the surface this fragment shows, from its own geometry
    // (before any discard: derivatives need uniform control). Not
    // `front_facing`: the cameras mirror the picture (docs/axes.md).
    let geometric = cross(dpdx(world), dpdy(world));
    let up = select(-geometric, geometric, geometric.z >= 0.0);
@if(VERTEX_UVS_A)
    let rest = in.uv;
@if(!VERTEX_UVS_A)
    let rest = world.xy;
@if(VERTEX_UVS_B)
    let flow = in.uv_b;
@if(!VERTEX_UVS_B)
    let flow = vec2<f32>(0.0);
    let to_camera = view.world_position - world;
    let distance = length(to_camera);
    let V = to_camera / max(distance, 1e-4);

    var scale = wave_scale(rest);
    var depth_here = 1000.0;
    var flow_foam_here = 0.0;
    if mode() == OCEAN {
        depth_here = bed_depth(rest);
        scale *= smoothstep(0.0, 6.0, depth_here);
    } else if mode() == FLOW {
        let state = flow_at(rest);
        if state.y <= DRY {
            discard;
        }
        depth_here = state.y;
        scale *= smoothstep(0.0, 0.5, state.y);
        let p = (rest - water.flow_area.xy) / (water.flow_area.z * vec2<f32>(water.flow_area.w, water.flow.x));
        flow_foam_here = textureSampleLevel(flow_foam, flow_sampler, p, 0.0).r;
    }

    // Normals: still water, or carried along the flow in two phases.
    var wave: Wave;
    let speed = length(flow);
    if speed > 0.01 {
        let cycle = max(water.flow.z, 0.5);
        let phase_a = fract(time() / cycle);
        let phase_b = fract(time() / cycle + 0.5);
        let a = waves(rest, distance, true, -flow * phase_a * cycle);
        let b = waves(rest, distance, true, -flow * phase_b * cycle);
        let w = abs(phase_a * 2.0 - 1.0);
        wave.slope = mix(a.slope, b.slope, w);
        wave.foam = mix(a.foam, b.foam, w);
    } else {
        wave = waves(rest, distance, true, vec2<f32>(0.0));
    }
    let slope = wave.slope * scale;
    var N = normalize(vec3<f32>(-slope.x, -slope.y, 1.0));
    // Seen from the air or from under the water. A camera clearly above (or
    // below) the surface here is in the air (in the water) whatever the
    // triangle's facing: the far side of a crest, which shows through since
    // the water writes no depth, and crests folded over by the choppiness
    // are still water seen from the air. Near the surface the geometry says.
    let height_above = view.world_position.z - world.z;
    var is_front = dot(V, up) > 0.0;
    if height_above > 2.0 {
        is_front = true;
    } else if height_above < -2.0 {
        is_front = false;
    }

    // Foam: breaking crests, the shore, rough flow.
    let shore_width = max(water.foam.w, 0.01);
    var foam = wave.foam * scale * water.surface.z;
    if mode() != FLOW {
        foam = max(foam, (1.0 - smoothstep(0.0, shore_width, depth_here)) * 0.8);
    }
    foam = max(foam, flow_foam_here * water.surface.z);
    foam = max(foam, saturate(speed - 2.5) * 0.3 * water.surface.z);
    foam = saturate(foam);

    // How far the eye travels in the water before it meets the scene behind:
    // the opaque depth is there, since the water is not in the prepass.
    // The scene itself shows through by blending (premultiplied alpha), so
    // the picture is not copied for the water.
    let frag = in.position.xy;
    let size = view.viewport.zw;
    let uv = frag / size;
    let behind_depth = scene_depth(frag);
    var path = 60.0;
@if(DEPTH_PREPASS)
    {
        if behind_depth > 0.0 {
            let ndc = vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), behind_depth);
            let behind_world = position_ndc_to_world(ndc);
            path = length(behind_world - world);
        } else {
            path = 1000.0;
        }
    }
    if mode() == FLOW {
        path = min(path, depth_here * 2.0 + 0.1);
    }

    // Light reaching into the water, for what it scatters back.
    var sun_dir = vec3<f32>(0.0, 0.0, 1.0);
    var sun = vec3<f32>(0.0);
    if lights.n_directional_lights > 0u {
        sun_dir = lights.directional_lights[0].direction_to_light;
        sun = lights.directional_lights[0].color.rgb * saturate(sun_dir.z);
    }
    // As Bevy's diffuse: the sun through 1/π, the ambient as it is, or the
    // sky's share when the level lights it with a map.
    let sky = max(lights.ambient_color.rgb, sun * 0.2 / 3.14159);
    let light_in = (sun / 3.14159 + sky) * view.exposure;
    let inscatter = water.scattering.rgb * light_in;
    let transmittance = exp(-water.absorption.rgb * path);
    // What the water adds over the scene, and how much of the scene stays.
    var water_color = inscatter * (1.0 - transmittance);
    let seen_through = dot(transmittance, vec3<f32>(0.2126, 0.7152, 0.0722));

    // Glow through thin crests towards the sun.
    let crest = saturate((world.z - level()) / 2.0);
    let glow = pow(saturate(dot(V, -sun_dir)), 4.0) * crest * water.scattering.w;
    water_color += water.scattering.rgb * 4.0 * sun * view.exposure * glow / 3.14159;

    // Lighting: reflections, the sun's highlight, the foam's diffuse.
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let N_lit = select(-N, N, is_front);
    pbr_input.N = N_lit;
    pbr_input.world_normal = N_lit;
    pbr_input.V = V;
    pbr_input.material.base_color = vec4<f32>(water.foam.rgb * foam, 1.0);
    pbr_input.material.metallic = 0.0;
    // Calm water is a mirror; far away the slopes that are too small to see
    // still roughen it, so it glitters instead of aliasing.
    let far_rough = saturate(distance / 2000.0) * 0.25;
    pbr_input.material.perceptual_roughness = clamp(mix(water.surface.w + far_rough, 0.75, foam), 0.02, 1.0);
    pbr_input.material.specular_transmission = 0.0;
    pbr_input.material.diffuse_transmission = 0.0;
    var lit = pbr_functions::apply_pbr_lighting(pbr_input);

    // Premultiplied: `color` is added, the scene behind is kept by `1 - alpha`.
    var color: vec3<f32>;
    var keep: f32;
    if is_front {
        let fresnel = schlick(0.02, dot(N, V));
        let through = (1.0 - fresnel) * (1.0 - foam);
        color = water_color * through + lit.rgb;
        keep = through * seen_through;
    } else {
        // From below: Snell's window. Beyond the critical angle the surface
        // mirrors the water itself.
        let cos_i = saturate(dot(-N, V));
        let sin_t = 1.33 * sqrt(max(1.0 - cos_i * cos_i, 0.0));
        // The water beyond the window, as the underwater pass sees it upwards.
        let deep = inscatter * 8.0;
        var t = 0.0;
        if sin_t < 1.0 {
            t = 1.0 - schlick(0.02, sqrt(1.0 - sin_t * sin_t));
        }
        color = deep * (1.0 - t) * (1.0 - foam) + lit.rgb * foam;
        keep = t * (1.0 - foam);
    }

    var out: FragmentOutput;
    out.color = pbr_functions::main_pass_post_lighting_processing(pbr_input, vec4<f32>(color, 1.0 - keep));
    return out;
}
