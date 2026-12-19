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
// - the scene behind, bent by the slope, fading with the length of its path
//   through the water (absorption) towards the colour the water scatters: in
//   the main view from the copy of the scene (`water/scene.rs`), elsewhere
//   shown through by blending;
// - reflections and the sun from the PBR lighting, with water's Fresnel;
//   in the main view what is on screen and Patina's rays replace the sky;
// - foam where the waves fold over, along the shore and where the flow is
//   rough; glow through the crests towards the sun;
// - caustics on what is under the surface: the sunlight the waves focus,
//   computed from their curvature.
// From below: the sky through Snell's window, the water's colour beyond it.

import bevy_render::maths::quat_rotate;
import bevy_pbr::render::{
    pbr_functions,
    pbr_types,
    mesh_functions,
    mesh_view_bindings,
    mesh_view_bindings::{view, lights},
    view_transformations::{position_world_to_clip, position_ndc_to_world, frag_coord_to_ndc},
    shadows::fetch_directional_shadow,
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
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
    wakes_area: vec4<f32>,
    scene_view: vec4<f32>,
    caustics: vec4<f32>,
    previous_clip: mat4x4<f32>,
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
@group(constants::MATERIAL_BIND_GROUP) @binding(109) var wakes_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var wakes_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var scene_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var scene_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var scene_depth_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var reflection_map: texture_2d<f32>;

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

// The wakes of floating bodies at a point: height (m), foam; 0 off their
// grid. The grid follows the camera (`oxide_water::wakes`).
fn wake_at(rest: vec2<f32>) -> vec2<f32> {
    if water.wakes_area.w < 0.5 {
        return vec2<f32>(0.0);
    }
    let uv = (rest - water.wakes_area.xy) / water.wakes_area.z;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return vec2<f32>(0.0);
    }
    return textureSampleLevel(wakes_map, wakes_sampler, uv, 0.0).rg;
}

// The slope of the wakes, by central differences over one cell.
fn wake_slope(rest: vec2<f32>) -> vec2<f32> {
    if water.wakes_area.w < 0.5 {
        return vec2<f32>(0.0);
    }
    let cell = water.wakes_area.z / f32(textureDimensions(wakes_map).x);
    let dx = wake_at(rest + vec2<f32>(cell, 0.0)).x - wake_at(rest - vec2<f32>(cell, 0.0)).x;
    let dy = wake_at(rest + vec2<f32>(0.0, cell)).x - wake_at(rest - vec2<f32>(0.0, cell)).x;
    return vec2<f32>(dx, dy) / (2.0 * cell);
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
    // Slopes of the height over the water at rest, summed over the cascades.
    slope: vec2<f32>,
    // dDx/dx, dDy/dy: how the choppiness stretches (> 0) or squeezes (< 0)
    // the water sideways; the slope over the displaced surface is the slope
    // over the rest one divided by 1 + this.
    stretch: vec2<f32>,
    // Turbulence summed over the cascades, as a departure from 1 (flat).
    turbulence: f32,
}

// ---------------------------------------------------------------------------
// Foam pattern

// Two random numbers per integer cell (pcg2d): stable at any distance from
// the origin, unlike the sine hash.
fn cell_hash(cell: vec2<i32>) -> vec2<f32> {
    var v = vec2<u32>(bitcast<u32>(cell.x), bitcast<u32>(cell.y));
    v = v * 1664525u + 1013904223u;
    v.x += v.y * 1664525u;
    v.y += v.x * 1664525u;
    v = v ^ (v >> vec2<u32>(16u));
    v.x += v.y * 1664525u;
    v.y += v.x * 1664525u;
    v = v ^ (v >> vec2<u32>(16u));
    return vec2<f32>(v) * (1.0 / 4294967296.0);
}

// Distance to the nearest and the second nearest of the points scattered
// one per cell (Worley), the points drifting slowly so the lace changes.
fn worley(p: vec2<f32>, t: f32) -> vec2<f32> {
    let base = floor(p);
    let local = p - base;
    var first = 8.0;
    var second = 8.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let offset = vec2<f32>(f32(x), f32(y));
            let h = cell_hash(vec2<i32>(base + offset));
            let point = offset + 0.5 + 0.4 * sin(t * 0.35 + 6.2831853 * h);
            let d = length(point - local);
            if d < first {
                second = first;
                first = d;
            } else if d < second {
                second = d;
            }
        }
    }
    return vec2<f32>(first, second);
}

// Smooth value noise, 0–1.
fn value_noise(p: vec2<f32>) -> f32 {
    let base = floor(p);
    let f = p - base;
    let u = f * f * (3.0 - 2.0 * f);
    let i = vec2<i32>(base);
    let a = cell_hash(i).x;
    let b = cell_hash(i + vec2<i32>(1, 0)).x;
    let c = cell_hash(i + vec2<i32>(0, 1)).x;
    let d = cell_hash(i + vec2<i32>(1, 1)).x;
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// The foam's lace at a point at rest, 0–1: high along the borders of
// bubble cells, low in their holes, so cutting it at a rising coverage
// first draws thin streaks and then fills the holes. The cells are longer
// along the wind, as the streaks foam leaves behind a crest.
fn foam_pattern(rest: vec2<f32>, wind: f32, t: f32) -> f32 {
    let along = vec2<f32>(cos(wind), sin(wind));
    let q = vec2<f32>(dot(rest, along) * 0.45, dot(rest, vec2<f32>(-along.y, along.x))) / 1.6;
    let coarse = worley(q, t);
    let fine = worley(q * 2.7 + vec2<f32>(13.1, 7.7), t * 1.3);
    let coarse_lace = saturate((coarse.y - coarse.x) * 3.0);
    let fine_lace = saturate((fine.y - fine.x) * 3.0);
    let noise = value_noise(rest * 0.9) * 0.6 + value_noise(rest * 2.3) * 0.4;
    return saturate(1.0 - 0.55 * coarse_lace - 0.3 * fine_lace + 0.3 * (noise - 0.5) + 0.12);
}

// The cascades and the Gerstner waves at a point at rest. `fade` > 0 lets
// detail go with distance (fragment); the vertex shader passes 0.
fn waves(rest: vec2<f32>, distance: f32, with_normals: bool, offset_uv: vec2<f32>) -> Wave {
    var out: Wave;
    out.offset = vec3<f32>(0.0);
    out.slope = vec2<f32>(0.0);
    out.stretch = vec2<f32>(0.0);
    out.turbulence = 0.0;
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
            out.stretch += n.zw * fade;
            let turbulence = textureSampleLevel(displacement_map, wave_sampler, uv, i32(c), 0.0).w;
            out.turbulence += (turbulence - 1.0) * fade;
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

// The slope of the waves alone (cascades and Gerstner), for the caustics.
fn wave_slope(rest: vec2<f32>, distance: f32, offset_uv: vec2<f32>) -> vec2<f32> {
    var slope = vec2<f32>(0.0);
    for (var c = 0u; c < cascades(); c++) {
        let fade = 1.0 - smoothstep(water.fades[c] * 0.5, water.fades[c], distance);
        if fade <= 0.0 {
            continue;
        }
        let uv = (rest + offset_uv) / water.lengths[c];
        slope += textureSampleLevel(normal_map, wave_sampler, uv, i32(c), 0.0).xy * fade;
    }
    for (var i = 0u; i < water.counts.z; i++) {
        let a = water.gerstner_a[i];
        let b = water.gerstner_b[i];
        let theta = a.z * dot(a.xy, rest) - b.y * time() + b.z;
        slope += -a.xy * a.z * a.w * sin(theta);
    }
    return slope;
}

// Caustics (computed, not a texture): how much of the sun the waves focus on
// a point `depth` under the surface. The sun, refracted by the flat surface,
// comes down along `down`; a slope bends it by (1 - 1/1.33) of the slope, so
// a ray that enters at x lands at x + d·k·∇h, d its path down. Where the
// surface curves like a lens (a crest) the light of a larger patch falls on
// a smaller one: the intensity is 1 / |det(I + d·k·H)|, H the curvature
// (Hessian) of the height, from the slopes around the point the ray entered.
fn focus(bed: vec2<f32>, depth: f32, down: vec3<f32>, scale: f32, distance: f32, offset_uv: vec2<f32>) -> f32 {
    let path = depth / max(-down.z, 0.25);
    let above = bed - down.xy * path;
    let e = 0.08;
    let s0 = wave_slope(above, distance, offset_uv);
    let sx = wave_slope(above + vec2<f32>(e, 0.0), distance, offset_uv);
    let sy = wave_slope(above + vec2<f32>(0.0, e), distance, offset_uv);
    let k = (1.0 - 1.0 / 1.33) * path * scale / e;
    let hxx = (sx.x - s0.x) * k;
    let hyy = (sy.y - s0.y) * k;
    let hxy = ((sx.y - s0.y) + (sy.x - s0.x)) * 0.5 * k;
    let det = (1.0 + hxx) * (1.0 + hyy) - hxy * hxy;
    // At the focus the intensity has no bound: as bright as five times the
    // light that falls on flat ground, the sun's disc blurs the rest.
    return 1.0 / max(abs(det), 0.2);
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
            // Dry. Beside water lower than this bed (a bank), the edge of the
            // water goes into the bank at that water's level: a triangle up
            // to the top of the bank would show as a sheet climbing it.
            // Elsewhere (the front of a flood) it goes under the bed.
            let cell = water.flow_area.z;
            var beside = -1.0e9;
            for (var y = -1; y <= 1; y++) {
                for (var x = -1; x <= 1; x++) {
                    let near = flow_at(rest + vec2<f32>(f32(x), f32(y)) * cell);
                    if near.y > DRY {
                        beside = max(beside, near.x);
                    }
                }
            }
            world.z = select(state.x - 0.1, beside - 0.02, beside > -1.0e8 && beside < state.x);
        }
        flow = state.zw;
        scale *= smoothstep(0.0, 0.5, state.y);
    } else {
        // Lakes and rivers: the flow is in the entity's space.
        flow = (world_from_local * vec4<f32>(flow, 0.0, 0.0)).xy;
    }

    let wave = waves(rest, 0.0, false, vec2<f32>(0.0));
    world += wave.offset * scale;
    world.z += wake_at(rest).x;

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

// The depth of the opaque scene at a pixel, NDC (0 = far with reversed Z),
// -1 when this view does not know it: in the main view the copy taken after
// the opaque objects (Facet's forward pass included), elsewhere the depth
// prepass when the view has one.
fn scene_depth(frag: vec2<f32>) -> f32 {
    if scene_ready() {
        let size = vec2<i32>(textureDimensions(scene_depth_map));
        return textureLoad(scene_depth_map, clamp(vec2<i32>(frag), vec2<i32>(0), size - 1), 0).r;
    }
@if(DEPTH_PREPASS)
    return textureLoad(mesh_view_bindings::depth_prepass_texture, vec2<i32>(frag), 0);
@if(!DEPTH_PREPASS)
    return -1.0;
}

// ---------------------------------------------------------------------------
// The scene around the water (`water/scene.rs`)

// What Patina's reflection rays add here (traced on the previous frame from
// the water's depth, `patina::gather`): looked up where this point was on
// the previous frame's picture. a is 1 where a ray was traced.
fn patina_reflection(world: vec3<f32>) -> vec4<f32> {
    let clip = water.previous_clip * vec4<f32>(world, 1.0);
    if clip.w <= 1.0e-4 {
        return vec4<f32>(0.0);
    }
    let uv = (clip.xy / clip.w) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0)) {
        return vec4<f32>(0.0);
    }
    let size = textureDimensions(reflection_map);
    return textureLoad(reflection_map, vec2<i32>(uv * vec2<f32>(size)), 0);
}

// Whether this view is the one whose colour was copied for the water.
fn scene_ready() -> bool {
    return water.scene_view.w > 0.5 && distance(view.world_position, water.scene_view.xyz) < 1.0e-3;
}

// The sky the environment map gives along a direction, as Bevy reads it
// for the specular light (exposed, like the copy of the scene).
@if(ENVIRONMENT_MAP && MULTIPLE_LIGHT_PROBES_IN_ARRAY)
fn sky_radiance(direction: vec3<f32>, perceptual_roughness: f32) -> vec3<f32> {
    let index = lights_probes_index();
    if index < 0 {
        return vec3<f32>(0.0);
    }
    var dir = quat_rotate(mesh_view_bindings::light_probes.view_rotation, direction);
    dir.z = -dir.z;
    let levels = f32(textureNumLevels(mesh_view_bindings::specular_environment_maps[index]) - 1u);
    return textureSampleLevel(mesh_view_bindings::specular_environment_maps[index], mesh_view_bindings::environment_map_sampler, dir, perceptual_roughness * levels).rgb
        * mesh_view_bindings::light_probes.intensity_for_view * view.exposure;
}

@if(ENVIRONMENT_MAP && !MULTIPLE_LIGHT_PROBES_IN_ARRAY)
fn sky_radiance(direction: vec3<f32>, perceptual_roughness: f32) -> vec3<f32> {
    if lights_probes_index() < 0 {
        return vec3<f32>(0.0);
    }
    var dir = quat_rotate(mesh_view_bindings::light_probes.view_rotation, direction);
    dir.z = -dir.z;
    let level = perceptual_roughness * f32(mesh_view_bindings::light_probes.smallest_specular_mip_level_for_view);
    return textureSampleLevel(mesh_view_bindings::specular_environment_map, mesh_view_bindings::environment_map_sampler, dir, level).rgb
        * mesh_view_bindings::light_probes.intensity_for_view * view.exposure;
}

@if(!ENVIRONMENT_MAP)
fn sky_radiance(direction: vec3<f32>, perceptual_roughness: f32) -> vec3<f32> {
    return vec3<f32>(0.0);
}

fn lights_probes_index() -> i32 {
    return mesh_view_bindings::light_probes.view_cubemap_index;
}

// A world point on the screen: uv (0–1 over the viewport), NDC depth, and
// whether it is in front of the camera and inside the picture.
struct ScreenPoint {
    uv: vec2<f32>,
    depth: f32,
    inside: bool,
}

fn to_screen(p: vec3<f32>) -> ScreenPoint {
    var out: ScreenPoint;
    let clip = view.clip_from_world * vec4<f32>(p, 1.0);
    if clip.w <= 1.0e-4 {
        out.inside = false;
        return out;
    }
    let ndc = clip.xyz / clip.w;
    out.uv = ndc.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    out.depth = ndc.z;
    out.inside = all(out.uv >= vec2<f32>(0.0)) && all(out.uv <= vec2<f32>(1.0));
    return out;
}

// The opaque scene's point at a uv, from the copy of the depth after the
// opaque objects (Facet's forward pass included); none (w = 0) where nothing
// was drawn.
fn scene_point(uv: vec2<f32>) -> vec4<f32> {
    let pixel = vec2<i32>(view.viewport.xy + uv * view.viewport.zw);
    let size = vec2<i32>(textureDimensions(scene_depth_map));
    let depth = textureLoad(scene_depth_map, clamp(pixel, vec2<i32>(0), size - 1), 0).r;
    if depth <= 0.0 {
        return vec4<f32>(0.0);
    }
    let ndc = vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), depth);
    return vec4<f32>(position_ndc_to_world(ndc), 1.0);
}

fn scene_color(uv: vec2<f32>) -> vec3<f32> {
    // The copy is the size of the target: the viewport's corner moves it.
    let pixel = view.viewport.xy + uv * view.viewport.zw;
    return textureSampleLevel(scene_map, scene_sampler, pixel / vec2<f32>(textureDimensions(scene_map)), 0.0).rgb;
}

// What is seen through the surface, bent by its slope (Crest, Waterways):
// the point under the water moves against the slope, more for a longer
// path, and is looked up where it lands. If it would land on something in
// front of the water, the straight view is kept. rgb, and the length of
// the path through the water to it in w.
// What is seen through the water: its colour, the length of its path in
// the water, and the point itself (w 0 when there is none: the sky).
struct Behind {
    color: vec3<f32>,
    path: f32,
    point: vec4<f32>,
}

fn refracted(uv: vec2<f32>, world: vec3<f32>, N: vec3<f32>, path: f32) -> Behind {
    let behind = scene_point(uv);
    let straight = Behind(scene_color(uv), path, behind);
    if behind.w == 0.0 {
        return straight;
    }
    let shifted = behind.xyz - vec3<f32>(N.x, N.y, 0.0) * 0.4 * min(path, 3.0);
    let moved = to_screen(shifted);
    if !moved.inside {
        return straight;
    }
    let landed = scene_point(moved.uv);
    if landed.w == 0.0 {
        return straight;
    }
    let to_water = distance(view.world_position, world);
    if distance(view.world_position, landed.xyz) <= to_water {
        return straight;
    }
    return Behind(scene_color(moved.uv), distance(world, landed.xyz), landed);
}

// A reflection of what is on screen along R (as Patina's screen trace):
// 48 steps over the depth of the opaque scene, a hit where the ray goes
// behind it by less than max(0.2 m, 4 % of the depth), refined by halving.
// The surface found must lie on the ray and face it (its normal from the
// depth around it), or it is the edge of something the ray passes behind.
// rgb, and how far it can be trusted in a (0 for a miss, less near the
// edges of the picture and far along the ray).
fn screen_reflection(world: vec3<f32>, R: vec3<f32>) -> vec4<f32> {
    let eye = view.world_position;
    var near = 0.0;
    var far = 0.2;
    for (var i = 0; i < 48; i++) {
        let p = world + R * far;
        let s = to_screen(p);
        if !s.inside {
            return vec4<f32>(0.0);
        }
        let hit = scene_point(s.uv);
        if hit.w > 0.0 {
            let ray = distance(eye, p);
            let scene = distance(eye, hit.xyz);
            if ray > scene {
                if ray - scene > max(0.2, 0.04 * scene) {
                    // Passing behind something: what it reaches is hidden.
                    return vec4<f32>(0.0);
                }
                for (var k = 0; k < 5; k++) {
                    let mid = 0.5 * (near + far);
                    let q = to_screen(world + R * mid);
                    let h = scene_point(q.uv);
                    if h.w > 0.0 && distance(eye, world + R * mid) > distance(eye, h.xyz) {
                        far = mid;
                    } else {
                        near = mid;
                    }
                }
                let found = to_screen(world + R * far);
                let surface = scene_point(found.uv);
                if surface.w == 0.0 {
                    return vec4<f32>(0.0);
                }
                let along = dot(surface.xyz - world, R);
                let off_ray = length(surface.xyz - (world + R * along));
                if along < 0.3 || off_ray > max(0.05, 0.02 * along) {
                    return vec4<f32>(0.0);
                }
                // The normal of the surface from its neighbours on screen.
                let texel = 1.0 / view.viewport.zw;
                let right = scene_point(found.uv + vec2<f32>(texel.x, 0.0));
                let down = scene_point(found.uv + vec2<f32>(0.0, texel.y));
                if right.w > 0.0 && down.w > 0.0 {
                    let normal = cross(right.xyz - surface.xyz, down.xyz - surface.xyz);
                    let facing = select(normal, -normal, dot(normal, eye - surface.xyz) < 0.0);
                    if dot(facing, R) >= 0.0 {
                        return vec4<f32>(0.0);
                    }
                }
                let edge = min(found.uv, vec2<f32>(1.0) - found.uv);
                let trust = smoothstep(0.0, 0.08, min(edge.x, edge.y)) * (1.0 - smoothstep(25.0, 50.0, far));
                return vec4<f32>(scene_color(found.uv), trust);
            }
        }
        near = far;
        far = far * 1.12 + 0.08;
        if far > 50.0 {
            break;
        }
    }
    return vec4<f32>(0.0);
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
    let cycle = max(water.flow.z, 0.5);
    let phase_a = fract(time() / cycle);
    let phase_b = fract(time() / cycle + 0.5);
    let phase_mix = abs(phase_a * 2.0 - 1.0);
    if speed > 0.01 {
        let a = waves(rest, distance, true, -flow * phase_a * cycle);
        let b = waves(rest, distance, true, -flow * phase_b * cycle);
        let w = phase_mix;
        wave.slope = mix(a.slope, b.slope, w);
        wave.stretch = mix(a.stretch, b.stretch, w);
        wave.turbulence = mix(a.turbulence, b.turbulence, w);
    } else {
        wave = waves(rest, distance, true, vec2<f32>(0.0));
    }
    // The slope over the displaced surface (gasgiant's FFT-Ocean): where the
    // choppiness squeezes the water the crest is steeper than its height
    // alone says.
    let squeeze = max(vec2<f32>(1.0) + wave.stretch * scale, vec2<f32>(0.15));
    let wake = wake_at(rest);
    let slope = wave.slope * scale / squeeze + wake_slope(rest);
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

    // Foam (as web-ocean): how much of the water is white here, from the
    // turbulence (the water folding over, with the trail it leaves), the
    // shore and rough flow; then a lace pattern cut at that coverage, so the
    // foam is crisp white patches and streaks, never a grey film.
    let amount = water.surface.z;
    // Now: the water folding over this instant (the cross term of the
    // Jacobian left out). Aged: the turbulence, which remembers it.
    let squeeze_now = vec2<f32>(1.0) + wave.stretch * scale;
    let jacobian_now = squeeze_now.x * squeeze_now.y;
    let jacobian_aged = 1.0 + wave.turbulence * scale;
    let aged = saturate((0.6 - jacobian_aged) * 2.0);
    let fresh = saturate((0.48 - jacobian_now) * 2.5);
    var cover = max(aged, fresh) * amount;
    let shore_width = max(water.foam.w, 0.01);
    if mode() != FLOW {
        cover = max(cover, (1.0 - smoothstep(0.0, shore_width, depth_here)) * 0.9);
    }
    cover = max(cover, flow_foam_here * amount);
    // The white water a body leaves behind it.
    cover = max(cover, saturate(wake.y * 2.0));
    cover = max(cover, saturate(speed - 2.5) * 0.3 * amount);
    cover = saturate(cover);
    var foam = 0.0;
    if cover > 0.002 {
        let pattern = foam_pattern(rest, water.absorption.w, time());
        let soft = 0.04 + 0.14 * (1.0 - cover);
        var white = smoothstep(1.0 - cover - soft, 1.0 - cover + soft, pattern);
        white *= smoothstep(0.0, 0.5, cover) * (0.68 + 0.32 * smoothstep(0.3, 0.9, cover));
        white = max(white, fresh * amount * 0.95 * step(0.35, pattern));
        // Far away the lace is smaller than a pixel: its mean, the share of
        // the lace above the cut (most of the lace is holes: little until
        // the coverage is high).
        let mean = smoothstep(0.3, 0.95, cover) * 0.85;
        foam = mix(white, mean, smoothstep(60.0, 300.0, distance));
    }
    foam = saturate(foam);

    // How far the eye travels in the water before it meets the scene behind
    // (the depth of the opaque scene: the water is not in it).
    let frag = in.position.xy;
    let size = view.viewport.zw;
    let uv = frag / size;
    let behind_depth = scene_depth(frag);
    var path = 60.0;
    if behind_depth > 0.0 {
        let ndc = vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), behind_depth);
        let behind_world = position_ndc_to_world(ndc);
        path = length(behind_world - world);
    } else if behind_depth == 0.0 {
        path = 1000.0;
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

    // Light through the crests (web-ocean, GodotOceanWaves): the sun behind
    // a wave shines through its thin top, in the colour of the water made
    // bright: high on the wave, towards the sun, where the surface faces
    // away from it.
    if lights.n_directional_lights > 0u {
        let radiance = lights.directional_lights[0].color.rgb * view.exposure;
        let height = max(water.flow.w, 0.3);
        let crest = saturate((world.z - level() - 0.05 * height) / (0.6 * height));
        let to_sun = pow(saturate(dot(-V, sun_dir)), 4.0);
        let thin = pow(saturate(0.5 - 0.5 * dot(sun_dir, N)), 3.0);
        let hue = water.scattering.rgb / max(max(water.scattering.r, max(water.scattering.g, water.scattering.b)), 1e-4);
        // Scaled as web-ocean: at its strongest about twice a white surface
        // lit by the same sun (Bevy's diffuse: radiance / π), with the glow
        // of the look (0.5 by default) as one.
        water_color += hue * radiance / 3.14159 * 2.0 * (water.scattering.w * 2.0) * crest * crest * to_sun * thin;
    }

    // Lighting: reflections, the sun's highlight, the foam's diffuse.
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    var N_lit = select(-N, N, is_front);
    // Seen from the air, a slope facing away sends the reflection below the
    // horizon, into the ground of the sky's map (brown stripes in the
    // troughs). Water never shows that: below its horizon is more water. The
    // reflection stops at the horizon instead (the normal halfway between
    // the eye and that direction).
    if is_front {
        let R_lit = reflect(-V, N_lit);
        if R_lit.z < 0.02 {
            let level_R = normalize(vec3<f32>(R_lit.xy, 0.0) + vec3<f32>(0.0, 0.0, 0.02 * length(R_lit.xy)));
            N_lit = normalize(V + level_R);
        }
    }
    pbr_input.N = N_lit;
    pbr_input.world_normal = N_lit;
    pbr_input.V = V;
    pbr_input.material.base_color = vec4<f32>(water.foam.rgb * foam, 1.0);
    pbr_input.material.metallic = 0.0;
    // Calm water is a mirror; far away the slopes that are too small to see
    // still roughen it, so it glitters instead of aliasing.
    let far_rough = saturate(distance / 2000.0) * 0.25;
    pbr_input.material.perceptual_roughness = clamp(mix(water.surface.w + far_rough, 0.85, foam), 0.02, 1.0);
    pbr_input.material.specular_transmission = 0.0;
    pbr_input.material.diffuse_transmission = 0.0;
    var lit = pbr_functions::apply_pbr_lighting(pbr_input);

    // Premultiplied: `color` is added, the scene behind is kept by `1 - alpha`.
    var color: vec3<f32>;
    var keep: f32;
    if is_front {
        let fresnel = schlick(0.02, dot(N, V));
        let through = (1.0 - fresnel) * (1.0 - foam);
        if scene_ready() {
            // The scene behind, bent, fading with its own path through the
            // water; the water is opaque over it.
            let behind = refracted(uv, world, N, path);
            var seen_color = behind.color;
            // Caustics on what lies under the surface, in the sun (its
            // shadow map), fading where they would be finer than a pixel and
            // in deep water, where the sun's disc and the scattering blur them.
            let strength = water.caustics.x;
            let depth_below = world.z - behind.point.z;
            if strength > 0.0 && behind.point.w > 0.0 && depth_below > 0.02 && lights.n_directional_lights > 0u && sun_dir.z > 0.05 {
                // The size of this pixel on the bed: the view ray, steeper in
                // the water than in the air, meets the bed at a grazing angle
                // far away. The net of light is a few tens of centimetres
                // across: smaller pixels see it, larger ones its mean.
                let to_bed = length(view.world_position - behind.point.xyz);
                let pixel_angle = 2.0 / (abs(view.clip_from_view[1][1]) * view.viewport.w);
                let sin_air = sqrt(max(1.0 - V.z * V.z, 0.0));
                let cos_water = sqrt(max(1.0 - sin_air * sin_air / (1.33 * 1.33), 0.0));
                let footprint = to_bed * pixel_angle / max(cos_water, 0.1);
                let fade = (1.0 - smoothstep(0.03, 0.1, footprint)) * exp(-depth_below / 12.0) * smoothstep(0.02, 0.3, depth_below);
                if fade > 0.01 {
                    var shadow = 1.0;
                    let light = &lights.directional_lights[0];
                    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
                        let view_z = dot(vec4<f32>(view.view_from_world[0].z, view.view_from_world[1].z, view.view_from_world[2].z, view.view_from_world[3].z), vec4<f32>(behind.point.xyz, 1.0));
                        shadow = fetch_directional_shadow(0u, vec4<f32>(behind.point.xyz, 1.0), vec3<f32>(0.0, 0.0, 1.0), view_z, frag);
                    }
                    if shadow > 0.01 {
                        let down = refract(-sun_dir, vec3<f32>(0.0, 0.0, 1.0), 1.0 / 1.33);
                        var gain: f32;
                        if speed > 0.01 {
                            let a = focus(behind.point.xy, depth_below, down, scale, distance, -flow * phase_a * cycle);
                            let b = focus(behind.point.xy, depth_below, down, scale, distance, -flow * phase_b * cycle);
                            gain = mix(a, b, phase_mix);
                        } else {
                            gain = focus(behind.point.xy, depth_below, down, scale, distance, vec2<f32>(0.0));
                        }
                        // Only the sun's share of the light on the ground is focused.
                        let sun_lum = dot(sun / 3.14159, vec3<f32>(0.2126, 0.7152, 0.0722));
                        let sky_lum = dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722));
                        let share = sun_lum / max(sun_lum + sky_lum, 1e-5);
                        seen_color *= 1.0 + (gain - 1.0) * strength * share * shadow * fade;
                    }
                }
            }
            let bent = exp(-water.absorption.rgb * behind.path);
            let body = inscatter * (vec3<f32>(1.0) - bent) + seen_color * bent;
            color = lit.rgb + body * through;
            keep = 0.0;
            // What is on screen takes the place of the sky it hides in the
            // reflection (Patina's rule), on calm enough water.
            let roughness = pbr_input.material.perceptual_roughness;
            if roughness < 0.35 {
                // One ray per pixel along the full detail of the small waves
                // would scatter: half on the sand, half on the sky, a grain of
                // colour. Traced on a normal halfway to the vertical (as
                // web-ocean evaluates its Fresnel), the reflection is the
                // stretched, coherent image water shows.
                let smooth_normal = normalize(mix(N, vec3<f32>(0.0, 0.0, 1.0), 0.5));
                let R = reflect(-V, smooth_normal);
                var seen = vec4<f32>(0.0);
                if water.caustics.y > 0.5 {
                    seen = screen_reflection(world, R);
                }
                let weight = fresnel * (1.0 - foam) * (1.0 - roughness / 0.35);
                if seen.a > 0.0 {
                    let sky = sky_radiance(R, roughness);
                    color += (seen.rgb - sky) * weight * seen.a;
                }
                // Off screen, Patina's rays: what they hit in place of the
                // sky (hardware ray tracing or the distance fields).
                let traced = patina_reflection(world);
                if traced.a > 0.5 {
                    color += traced.rgb * weight * (1.0 - seen.a);
                }
            }
        } else {
            color = water_color * through + lit.rgb;
            keep = through * seen_through;
        }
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
