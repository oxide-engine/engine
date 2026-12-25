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

import package::sun_light::sun_index;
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
    exclusion_pos: array<vec4<f32>, 4>,
    exclusion_rot: array<vec4<f32>, 4>,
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
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var foam_atlas: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var foam_sampler: sampler;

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
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let blend = smoothstep(0.0, 0.1, edge);
    return mix(1.0, textureSampleLevel(shore_map, shore_sampler, uv, 0.0).r, blend);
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

// Depth of the bed under the level at a point (24 m when unknown / open sea).
fn bed_depth(rest: vec2<f32>) -> f32 {
    if water.shore_area.w < 0.5 {
        return 24.0;
    }
    let uv = (rest - water.shore_area.xy) / water.shore_area.z;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return 24.0;
    }
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let blend = smoothstep(0.0, 0.1, edge);
    return mix(24.0, textureSampleLevel(shore_map, shore_sampler, uv, 0.0).g, blend);
}

// Horizontal distance (metres) to the nearest emerging shore, cliff, rock, or
// static mesh (stored in shore_map.b, 24 m in open sea).
fn obstacle_dist(rest: vec2<f32>) -> f32 {
    if water.shore_area.w < 0.5 {
        return 24.0;
    }
    let uv = (rest - water.shore_area.xy) / water.shore_area.z;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        return 24.0;
    }
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    let blend = smoothstep(0.0, 0.1, edge);
    return mix(24.0, textureSampleLevel(shore_map, shore_sampler, uv, 0.0).b, blend);
}

// Pixel-exact 3D distance to any opaque geometry (static meshes with or without
// physics colliders, Facet cliffs, hulls) intersecting the water near `world`.
// Probes 8 nearby screen pixels in `scene_depth_map` so vertical walls and
// side/back silhouettes get crisp contact foam even over deep water.
fn screen_contact_dist(uv: vec2<f32>, world: vec3<f32>, distance: f32) -> f32 {
    let px_per_m = (abs(view.clip_from_view[1][1]) * view.viewport.w * 0.5) / max(distance, 1.0);
    let r_px = clamp(px_per_m * 0.85, 2.0, 32.0);
    let step_uv = vec2<f32>(r_px) / max(view.viewport.zw, vec2<f32>(1.0));
    let inner = step_uv * 0.45;
    let diag = step_uv * 0.7071;
    let offsets = array<vec2<f32>, 8>(
        vec2<f32>(inner.x, 0.0),
        vec2<f32>(-inner.x, 0.0),
        vec2<f32>(0.0, inner.y),
        vec2<f32>(0.0, -inner.y),
        vec2<f32>(diag.x, diag.y),
        vec2<f32>(-diag.x, diag.y),
        vec2<f32>(diag.x, -diag.y),
        vec2<f32>(-diag.x, -diag.y),
    );
    var best = 24.0;
    for (var i = 0; i < 8; i++) {
        let tap = clamp(uv + offsets[i], vec2<f32>(0.001), vec2<f32>(0.999));
        let q = scene_point(tap);
        if q.w > 0.0 && abs(q.z - world.z) < 1.35 {
            best = min(best, length(q.xyz - world));
        }
    }
    return best;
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

// Surface height gradient of a Flow domain, by central differences over one
// cell (dry neighbours fall back to the centre height so banks never spike
// the normal).
fn flow_slope(at: vec2<f32>, center_h: f32) -> vec2<f32> {
    let cell = max(water.flow_area.z, 0.05);
    let px = flow_at(at + vec2<f32>(cell, 0.0));
    let nx = flow_at(at - vec2<f32>(cell, 0.0));
    let py = flow_at(at + vec2<f32>(0.0, cell));
    let ny = flow_at(at - vec2<f32>(0.0, cell));
    let hx_p = select(center_h, px.x, px.y > DRY);
    let hx_n = select(center_h, nx.x, nx.y > DRY);
    let hy_p = select(center_h, py.x, py.y > DRY);
    let hy_n = select(center_h, ny.x, ny.y > DRY);
    let dx = (hx_p - hx_n) / (2.0 * cell);
    let dy = (hy_p - hy_n) / (2.0 * cell);
    return clamp(vec2<f32>(dx, dy), vec2<f32>(-2.5), vec2<f32>(2.5));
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

// Multi-scale organic foam pattern, 0–1 (inspired by Zicore/swash foamBake):
// samples the startup-baked CDF-equalized foam atlas (R creamy micro-bubble
// raft, G cellular bubble lace, B large dome bubbles, A relief) at two
// non-commensurate rotated scales for zero tiling and 5x faster evaluation.
fn foam_pattern(rest: vec2<f32>, dir: vec2<f32>, t: f32) -> f32 {
    let perp = vec2<f32>(-dir.y, dir.x);
    let aligned = vec2<f32>(dot(rest, dir) * 0.62, dot(rest, perp));
    if water.caustics.w > 0.5 {
        let uv_a = aligned * 0.24 + vec2<f32>(t * 0.012, -t * 0.008);
        // Rotated secondary scale (irrational ratio 1.73x) breaks any repetition.
        let r = vec2<f32>(aligned.x * 0.82 - aligned.y * 0.57, aligned.x * 0.57 + aligned.y * 0.82);
        let uv_b = r * 0.415 - vec2<f32>(t * 0.015, t * 0.011);
        let a = textureSampleLevel(foam_atlas, foam_sampler, uv_a, 0.0);
        let b = textureSampleLevel(foam_atlas, foam_sampler, uv_b, 0.0);
        let raft = a.r * 0.58 + b.r * 0.42;
        let lace = a.g * 0.60 + b.g * 0.40;
        let domes = max(a.b, b.b) * 0.22;
        return saturate(lace * 0.56 + raft * 0.44 + domes * 0.35 - 0.04);
    }
    let warp = vec2<f32>(
        value_noise(rest * 1.15 + vec2<f32>(t * 0.12, -t * 0.08)) - 0.5,
        value_noise(rest * 1.15 + vec2<f32>(5.2 - t * 0.09, 1.3 + t * 0.11)) - 0.5,
    );
    let warped = rest + warp * 0.65;
    let q = vec2<f32>(dot(warped, dir) * 0.45, dot(warped, perp)) / 0.58;
    let medium = worley(q, t);
    let fine = worley(q * 2.5 + vec2<f32>(13.1, 7.7), t * 1.4);
    let med_lace = saturate((medium.y - medium.x) * 3.0);
    let fine_lace = saturate((fine.y - fine.x) * 3.2);
    let fbm = value_noise(warped * 1.6 + vec2<f32>(t * 0.15, -t * 0.1)) * 0.50
        + value_noise(warped * 4.2 - vec2<f32>(t * 0.25, t * 0.2)) * 0.32
        + value_noise(warped * 9.5 + vec2<f32>(4.2, 9.1)) * 0.18;
    return saturate(1.0 - 0.44 * med_lace - 0.28 * fine_lace + 0.42 * (fbm - 0.5) + 0.08);
}

// What a mix of two unrelated patterns loses in contrast, given back
// (Heitz and Neyret, "High-Performance By-Example Noise"): halfway every point
// is nearer to the mean than in either pattern.
fn even_contrast(weight: f32) -> f32 {
    return 1.0 / length(vec2<f32>(1.0 - weight, weight));
}

// How many directions the foam is drawn in, over half a turn.
const FOAM_DIRECTIONS: f32 = 8.0;

// Foam pattern drawn out along `dir`, whatever its direction does nearby.
//
// Turning the pattern by the direction of every point would turn it around the
// origin of the world: forty metres from there, a slight bend of the current
// squeezes it into lines as thin as a fingerprint. So it exists in a few fixed
// directions only, and the two nearest ones are mixed.
fn foam_along(rest: vec2<f32>, dir: vec2<f32>, t: f32) -> f32 {
    let turn = fract(atan2(dir.y, dir.x) / 3.14159265) * FOAM_DIRECTIONS;
    let first = floor(turn);
    // Mostly one or the other: a mix is softer than either.
    let weight = smoothstep(0.25, 0.75, turn - first);
    let step = 3.14159265 / FOAM_DIRECTIONS;
    let angle_a = (first % FOAM_DIRECTIONS) * step;
    let angle_b = ((first + 1.0) % FOAM_DIRECTIONS) * step;
    var a = 0.5;
    var b = 0.5;
    if weight < 1.0 {
        a = foam_pattern(rest, vec2<f32>(cos(angle_a), sin(angle_a)), t);
    }
    if weight > 0.0 {
        b = foam_pattern(rest, vec2<f32>(cos(angle_b), sin(angle_b)), t);
    }
    return 0.5 + mix(a - 0.5, b - 0.5, weight) * even_contrast(weight);
}

// Foam pattern carried along the current in two cross-faded phases when the
// water is flowing, or stationary along the wind otherwise.
//
// The pattern goes through a threshold afterwards, so its contrast is how much
// foam there is: with a plain mix the foam of the whole river would shrink and
// grow with the phase.
fn foam_lace(rest: vec2<f32>, wind: f32, flow: vec2<f32>, speed: f32, cycle: f32, phase_a: f32, phase_b: f32, phase_mix: f32, t: f32) -> f32 {
    if speed > 0.05 {
        let dir = flow / speed;
        let a = foam_along(rest - flow * phase_a * cycle, dir, t);
        let b = foam_along(rest - flow * phase_b * cycle, dir, t);
        let mean = 0.5;
        return saturate(mean + mix(a - mean, b - mean, phase_mix) * even_contrast(phase_mix));
    }
    return foam_pattern(rest, vec2<f32>(cos(wind), sin(wind)), t);
}

// Analytical slope of one layer of expanding concentric raindrop rings.
fn rain_layer_slope(p: vec2<f32>, t: f32, rate: f32) -> vec2<f32> {
    let base = floor(p);
    let local = p - base;
    var slope = vec2<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let offset = vec2<f32>(f32(x), f32(y));
            let cell = vec2<i32>(base + offset);
            let h = cell_hash(cell);
            let age = fract(t * rate + h.x * 7.13 + h.y * 3.71);
            let center = offset + 0.15 + 0.7 * h;
            let delta = local - center;
            let r = length(delta);
            let radius = age * 0.62;
            let band = r - radius;
            let env = exp(-band * band * 95.0) * (1.0 - age) * smoothstep(0.0, 0.06, age) * smoothstep(0.0, 0.03, r);
            if env > 0.002 {
                let wave = cos(band * 36.0) * env;
                slope += (delta / max(r, 1e-4)) * wave;
            }
        }
    }
    return slope;
}

// Raindrop ripple rings in the surface normals (zero cost when dry or far).
fn rain_ripples_slope(rest: vec2<f32>, t: f32, intensity: f32, distance: f32) -> vec2<f32> {
    if intensity <= 0.01 || distance >= 65.0 {
        return vec2<f32>(0.0);
    }
    let fade = (1.0 - smoothstep(25.0, 65.0, distance)) * saturate(intensity);
    let a = rain_layer_slope(rest * 1.55, t, 0.95);
    let b = rain_layer_slope(rest * 2.35 + vec2<f32>(17.3, 9.1), t + 0.37, 1.25);
    return (a * 0.55 + b * 0.45) * 0.22 * fade;
}

// Non-commensurate rotation (cos, sin) for fine detail cascades (2 and 3)
// so periodic tile grids never show from high altitude while cascades 0 and 1
// stay aligned with CPU buoyancy queries.
fn cascade_rot(c: u32) -> vec2<f32> {
    if c == 2u {
        return vec2<f32>(0.93358, 0.35837); // 21 deg
    }
    if c == 3u {
        return vec2<f32>(0.77715, -0.62932); // -39 deg
    }
    return vec2<f32>(1.0, 0.0);
}

fn rotate2(v: vec2<f32>, cs: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(v.x * cs.x - v.y * cs.y, v.x * cs.y + v.y * cs.x);
}

fn unrotate2(v: vec2<f32>, cs: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(v.x * cs.x + v.y * cs.y, -v.x * cs.y + v.y * cs.x);
}

// The cascades and the Gerstner waves at a point at rest. `fade` > 0 lets
// detail go with distance (fragment); the vertex shader passes 0.
fn waves(rest: vec2<f32>, distance: f32, with_normals: bool, offset_uv: vec2<f32>) -> Wave {
    var out: Wave;
    out.offset = vec3<f32>(0.0);
    out.slope = vec2<f32>(0.0);
    out.stretch = vec2<f32>(0.0);
    out.turbulence = 0.0;
    let wind_dir = vec2<f32>(cos(water.absorption.w), sin(water.absorption.w));
    let count = cascades();
    for (var c = 0u; c < count; c++) {
        let fade = 1.0 - smoothstep(water.fades[c] * 0.5, water.fades[c], distance);
        if fade <= 0.0 {
            continue;
        }
        let p = rest + offset_uv;
        if with_normals {
            let cs = cascade_rot(c);
            let uv = rotate2(p, cs) / water.lengths[c];
            // The maps have no mips: an explicit level, legal anywhere.
            let n = textureSampleLevel(normal_map, wave_sampler, uv, i32(c), 0.0);
            var s = unrotate2(n.xy, cs);
            // Hydrodynamic ripple modulation (Zicore/swash): short capillary
            // ripples bunch on the forward rising faces of larger waves.
            if c + 1u == count && count >= 2u {
                let bunch = 1.0 + 0.40 * saturate(dot(out.slope, wind_dir) * 2.5);
                s *= bunch;
            }
            out.slope += s * fade;
            out.stretch += n.zw * fade;
            let turbulence = textureSampleLevel(displacement_map, wave_sampler, uv, i32(c), 0.0).w;
            out.turbulence += (turbulence - 1.0) * fade;
        } else {
            let uv = p / water.lengths[c];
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
// a point `depth` under the surface, with subtle chromatic dispersion across
// R/G/B and depth-adaptive softening (the sun's angular disc blurs the net
// in deeper water).
fn focus_rgb(bed: vec2<f32>, depth: f32, down: vec3<f32>, scale: f32, distance: f32, offset_uv: vec2<f32>) -> vec3<f32> {
    let path = depth / max(-down.z, 0.25);
    let above = bed - down.xy * path;
    let e = mix(0.10, 0.22, saturate(depth / 6.0));
    let s0 = wave_slope(above, distance, offset_uv);
    let sx = wave_slope(above + vec2<f32>(e, 0.0), distance, offset_uv);
    let sy = wave_slope(above + vec2<f32>(0.0, e), distance, offset_uv);
    let k = (1.0 - 1.0 / 1.33) * path * scale / e;
    let hxx = (sx.x - s0.x) * k;
    let hyy = (sy.y - s0.y) * k;
    let hxy = ((sx.y - s0.y) + (sy.x - s0.x)) * 0.5 * k;
    // Slight dispersion in refractive index across R, G, B at zero extra
    // texture fetches; soft-compressed around 1.0 so peaks never clip harshly.
    let c = vec3<f32>(0.94, 1.0, 1.06);
    let det_r = (1.0 + hxx * c.r) * (1.0 + hyy * c.r) - (hxy * c.r) * (hxy * c.r);
    let det_g = (1.0 + hxx * c.g) * (1.0 + hyy * c.g) - (hxy * c.g) * (hxy * c.g);
    let det_b = (1.0 + hxx * c.b) * (1.0 + hyy * c.b) - (hxy * c.b) * (hxy * c.b);
    return vec3<f32>(
        1.35 / (abs(det_r) + 0.35),
        1.35 / (abs(det_g) + 0.35),
        1.35 / (abs(det_b) + 0.35),
    );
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
        let depth = bed_depth(rest);
        // Waves shoal gently in shallow water instead of flattening to a ruler
        // 6 m offshore, with a soft organic swash along the shoreline.
        scale *= mix(0.22, 1.0, smoothstep(0.0, 5.0, depth));
        if depth < 4.0 {
            let swash_zone = 1.0 - smoothstep(0.0, 4.0, max(depth, 0.0));
            let bend = value_noise(rest * 0.08) * 3.5 + value_noise(rest * 0.22) * 1.5;
            let swash = sin(depth * 2.2 - time() * 1.35 + bend) * 0.085
                + sin(rest.y * 0.14 + bend * 0.7 - time() * 0.75) * 0.045;
            world.z += swash * swash_zone;
        }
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
        return textureLoad(scene_depth_map, vec2<i32>(frag), 0).r;
    }
@if(DEPTH_PREPASS)
    return textureLoad(mesh_view_bindings::depth_prepass_texture, vec2<i32>(frag), 0);
@if(!DEPTH_PREPASS)
    return -1.0;
}

// ---------------------------------------------------------------------------
// The scene around the water (`water/scene.rs`)

// What Patina's reflection rays saw from here (traced from the water's depth of
// the previous frame, `patina::gather`): looked up where this point was on
// the previous frame's picture. a is 1 where it takes the place of the sky.
fn patina_reflection(world: vec3<f32>) -> vec4<f32> {
    let clip = water.previous_clip * vec4<f32>(world, 1.0);
    if clip.w <= 1.0e-4 {
        return vec4<f32>(0.0);
    }
    let uv = (clip.xy / clip.w) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    if any(uv < vec2<f32>(0.0)) || any(uv >= vec2<f32>(1.0)) {
        return vec4<f32>(0.0);
    }
    return textureLoad(reflection_map, vec2<i32>(scene_pixel(uv)), 0);
}

// Whether this view is the one whose colour was copied for the water, and
// the copy was made in this frame (its alpha says so).
fn scene_ready() -> bool {
    return water.scene_view.w > 0.5
        && distance(view.world_position, water.scene_view.xyz) < 0.05
        && textureLoad(scene_map, vec2<i32>(view.viewport.xy), 0).a > 0.5;
}

// Where a uv of the view is in the images of `water/scene.rs`, in pixels.
// They are as large as the window and hold the picture as it was drawn, in
// the pixels of the viewport: fewer than all of them when the resolution is
// below 100 %. What is around it is nobody's: a filtered read must not
// reach it, so the outermost place is the centre of the last pixel.
fn scene_pixel(uv: vec2<f32>) -> vec2<f32> {
    let corner = view.viewport.xy;
    return clamp(corner + uv * view.viewport.zw, corner + 0.5, corner + view.viewport.zw - 0.5);
}

// The sky the environment map gives along a direction, as Bevy reads it
// for the specular light (exposed, like the copy of the scene). The faces of
// the map have their own axes (`cube_direction`, docs/axes.md).
@if(ENVIRONMENT_MAP && MULTIPLE_LIGHT_PROBES_IN_ARRAY)
fn sky_radiance(direction: vec3<f32>, perceptual_roughness: f32) -> vec3<f32> {
    let index = lights_probes_index();
    if index < 0 {
        return vec3<f32>(0.0);
    }
    var dir = quat_rotate(mesh_view_bindings::light_probes.view_rotation, direction);
    dir = dir.yzx;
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
    dir = dir.yzx;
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
    let depth = textureLoad(scene_depth_map, vec2<i32>(scene_pixel(uv)), 0).r;
    if depth <= 0.0 {
        return vec4<f32>(0.0);
    }
    let ndc = vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), depth);
    return vec4<f32>(position_ndc_to_world(ndc), 1.0);
}

fn scene_color(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(scene_map, scene_sampler, scene_pixel(uv) / vec2<f32>(textureDimensions(scene_map)), 0.0).rgb;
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

fn refracted(uv: vec2<f32>, world: vec3<f32>, N: vec3<f32>, path: f32, strength: f32) -> Behind {
    let behind = scene_point(uv);
    let straight = Behind(scene_color(uv), path, behind);
    if behind.w == 0.0 || strength <= 0.001 {
        return straight;
    }
    let shifted = behind.xyz - vec3<f32>(N.x, N.y, 0.0) * 0.35 * min(path, 3.0) * strength;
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

// Whether `world` lies inside an oriented water-exclusion box (open boat hull,
// dry underwater room).
fn is_excluded(world: vec3<f32>) -> bool {
    for (var i = 0u; i < 4u; i++) {
        let pos = water.exclusion_pos[i];
        if pos.w <= 0.0 {
            break;
        }
        let rot = water.exclusion_rot[i];
        let d = world - pos.xyz;
        if abs(d.z) > rot.w {
            continue;
        }
        let lx = d.x * rot.x + d.y * rot.y;
        let ly = -d.x * rot.y + d.y * rot.x;
        if abs(lx) < pos.w && abs(ly) < rot.z {
            return true;
        }
    }
    return false;
}

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let world = in.world_position.xyz;
    // The side of the surface this fragment shows, from its own geometry
    // (before any discard: derivatives need uniform control). Not
    // `front_facing`: the cameras mirror the picture (docs/axes.md).
    let geometric = cross(dpdx(world), dpdy(world));
    let up = select(-geometric, geometric, geometric.z >= 0.0);
    if is_excluded(world) {
        discard;
    }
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
    var depth_here = 24.0;
    var flow_foam_here = 0.0;
    var flow_grad = vec2<f32>(0.0);
    if mode() == OCEAN {
        depth_here = bed_depth(rest);
        scale *= mix(0.25, 1.0, smoothstep(0.0, 5.0, depth_here));
    } else if mode() == FLOW {
        let state = flow_at(rest);
        if state.y <= DRY {
            discard;
        }
        depth_here = state.y;
        scale *= smoothstep(0.0, 0.5, state.y);
        flow_grad = flow_slope(rest, state.x);
        let p = (rest - water.flow_area.xy) / (water.flow_area.z * vec2<f32>(water.flow_area.w, water.flow.x));
        flow_foam_here = textureSampleLevel(flow_foam, flow_sampler, p, 0.0).r;
    }

    // Normals: still water, or carried along the flow in two phases.
    var wave: Wave;
    let speed = length(flow);
    let cycle = max(water.flow.z, 0.5);
    // Each stretch of water is at another point of the cycle, so nothing ever
    // changes all over the river at once. Slow enough in space that what the
    // current carries is not stretched.
    let start = time() / cycle + 2.0 * value_noise(rest * 0.035);
    let phase_a = fract(start);
    let phase_b = fract(start + 0.5);
    let phase_mix = abs(phase_a * 2.0 - 1.0);
    if speed > 0.01 {
        let a = waves(rest, distance, true, -flow * phase_a * cycle);
        let b = waves(rest, distance, true, -flow * phase_b * cycle);
        let w = phase_mix;
        wave.slope = mix(a.slope, b.slope, w) * even_contrast(w);
        wave.stretch = mix(a.stretch, b.stretch, w) * even_contrast(w);
        wave.turbulence = mix(a.turbulence, b.turbulence, w);
    } else {
        wave = waves(rest, distance, true, vec2<f32>(0.0));
    }
    // The slope over the displaced surface (gasgiant's FFT-Ocean): where the
    // choppiness squeezes the water the crest is steeper than its height
    // alone says. Flow domains also add the heightfield's own surface slope
    // (weirs, falls, rapids).
    let squeeze = max(vec2<f32>(1.0) + wave.stretch * scale, vec2<f32>(0.15));
    let wake = wake_at(rest);
    let rain_slope = rain_ripples_slope(rest, time(), water.caustics.z, distance);
    let slope = wave.slope * scale / squeeze + wake_slope(rest) + flow_grad + rain_slope;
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

    // How far the eye travels in the water before it meets the scene behind
    // (the depth of the opaque scene: the water is not in it), plus the exact
    // vertical depth below the surface for shoreline contact and shore foam.
    let frag = in.position.xy;
    let uv = (frag - view.viewport.xy) / view.viewport.zw;
    let behind_depth = scene_depth(frag);
    var path = 60.0;
    var exact_depth = depth_here;
    var has_behind = false;
    if behind_depth > 0.0 {
        let ndc = vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), behind_depth);
        let behind_world = position_ndc_to_world(ndc);
        path = length(behind_world - world);
        exact_depth = max(world.z - behind_world.z, 0.0);
        has_behind = true;
    } else if behind_depth == 0.0 {
        path = 1000.0;
    }
    if mode() == FLOW {
        path = min(path, depth_here * 2.0 + 0.1);
    }
    // Use per-pixel vertical depth where available so shoreline contact, shore
    // foam and lake/river edges are crisp at screen resolution.
    var shore_depth = depth_here;
    if has_behind {
        if mode() == OCEAN {
            shore_depth = min(depth_here, exact_depth);
        } else if mode() == MESH {
            shore_depth = exact_depth;
        }
    }

    // Combine vertical shore depth, 3D ray path to submerged walls, screen-space
    // neighbor contact (handles any static mesh with or without a collider on
    // all sides), and the shore obstacle distance field (handles deep-water
    // vertical cliffs/piers on occluded sides too).
    var contact_dist = shore_depth;
    if has_behind {
        contact_dist = min(contact_dist, path);
    }
    if scene_ready() && distance < 90.0 {
        contact_dist = min(contact_dist, screen_contact_dist(uv, world, distance));
    }
    if mode() == OCEAN {
        contact_dist = min(contact_dist, obstacle_dist(rest));
    }

    // Foam: breaking crests (Jacobian + turbulence trail), animated shore surf,
    // static/dynamic object contact collars, wakes, and Flow whitewater.
    let amount = water.surface.z;
    let squeeze_now = vec2<f32>(1.0) + wave.stretch * scale;
    let jacobian_now = squeeze_now.x * squeeze_now.y;
    let jacobian_aged = 1.0 + wave.turbulence * scale;
    let aged = saturate((0.6 - jacobian_aged) * 2.0);
    let fresh = saturate((0.48 - jacobian_now) * 2.5);
    var cover = max(aged, fresh) * amount;
    let shore_width = max(water.foam.w, 0.01);
    if mode() != FLOW && contact_dist < shore_width * 1.5 {
        // Organic breakup along shorelines and objects + animated gentle surf bands.
        let shore_noise = value_noise(rest * 0.45) * 0.6 + value_noise(rest * 1.3) * 0.4;
        let width_here = shore_width * (0.65 + 0.7 * shore_noise);
        let contact = (1.0 - smoothstep(0.0, 0.45, contact_dist)) * 0.92;
        let surf_zone = 1.0 - smoothstep(0.0, width_here, contact_dist);
        let surf_wave = pow(0.5 + 0.5 * sin(contact_dist * 4.5 - time() * 2.2 + shore_noise * 4.0), 2.5);
        let surf = surf_zone * (0.28 + 0.62 * surf_wave);
        cover = max(cover, max(contact, surf) * min(amount, 1.2));
    }
    cover = max(cover, flow_foam_here * amount);
    // The white water a body leaves behind it.
    cover = max(cover, saturate(wake.y * 2.0));
    cover = max(cover, saturate(speed - 2.5) * 0.25 * amount);
    cover = saturate(cover);
    var foam = 0.0;
    // How high the froth stands here, 0–1: its lips catch the light, the holes
    // of the lace are darker.
    var froth = 1.0;
    if cover > 0.002 {
        let pattern = foam_lace(rest, water.absorption.w, flow, speed, cycle, phase_a, phase_b, phase_mix, time());
        // Smooth organic threshold (no hard step) that fills into dense white
        // froth at high coverage and delicate bubble streaks at low coverage.
        let soft = 0.12 + 0.16 * (1.0 - cover);
        let threshold = 1.0 - cover * 0.92;
        var white = smoothstep(threshold - soft, threshold + soft, pattern);
        white *= smoothstep(0.0, 0.35, cover) * (0.65 + 0.35 * smoothstep(0.25, 0.85, cover));
        // Fresh breaking crests and heavy whitewater fill in denser core foam.
        let core = max(fresh * amount * 0.85, smoothstep(0.55, 0.95, flow_foam_here * amount) * 0.85);
        white = max(white, core * smoothstep(0.22, 0.55, pattern));
        // Far away the lace is smaller than a pixel: blend to its mean.
        let mean = smoothstep(0.2, 0.9, cover) * 0.82;
        let far = smoothstep(45.0, 220.0, distance);
        foam = mix(white, mean, far);
        froth = mix(smoothstep(threshold - soft, 1.0, pattern), 0.6, far);
    }
    foam = saturate(foam);

    // Light reaching into the water, for what it scatters back.
    var sun_dir = vec3<f32>(0.0, 0.0, 1.0);
    var sun = vec3<f32>(0.0);
    if lights.n_directional_lights > 0u {
        sun_dir = lights.directional_lights[sun_index()].direction_to_light;
        sun = lights.directional_lights[sun_index()].color.rgb * saturate(sun_dir.z);
    }
    // As Bevy's diffuse: the sun through 1/π, the ambient as it is, or the
    // sky's share when the level lights it with a map.
    let sky = max(lights.ambient_color.rgb, sun * 0.2 / 3.14159);
    let light_in = (sun / 3.14159 + sky) * view.exposure;
    let inscatter = water.scattering.rgb * light_in;
    let transmittance = exp(-water.absorption.rgb * path);
    // What the water adds over the scene, and how much of the scene stays.
    var sss_glow = vec3<f32>(0.0);
    // Light through the crests (web-ocean, GodotOceanWaves): the sun behind
    // a wave shines through its thin top, in the colour of the water made
    // bright: high on the wave, towards the sun, where the surface faces
    // away from it.
    if lights.n_directional_lights > 0u {
        let radiance = lights.directional_lights[sun_index()].color.rgb * view.exposure;
        let height = max(water.flow.w, 0.3);
        let crest = saturate((world.z - level() - 0.05 * height) / (0.6 * height));
        let to_sun = pow(saturate(dot(-V, sun_dir)), 4.0);
        let thin = pow(saturate(0.5 - 0.5 * dot(sun_dir, N)), 3.0);
        let hue = water.scattering.rgb / max(max(water.scattering.r, max(water.scattering.g, water.scattering.b)), 1e-4);
        sss_glow = hue * radiance / 3.14159 * 1.4 * (water.scattering.w * 2.0) * crest * crest * to_sun * thin;
    }
    let water_color = inscatter * (1.0 - transmittance) + sss_glow;
    let seen_through = dot(transmittance, vec3<f32>(0.2126, 0.7152, 0.0722));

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
    pbr_input.material.perceptual_roughness = clamp(mix(water.surface.w + far_rough, 0.80, foam), 0.02, 1.0);
    pbr_input.material.specular_transmission = 0.0;
    pbr_input.material.diffuse_transmission = 0.0;
    var lit = pbr_functions::apply_pbr_lighting(pbr_input);
    if foam > 0.0 {
        // Froth is a pile of bubbles: light bounces around in it and comes out
        // white, whatever side it came from. Flat, it would take the colour of
        // the sky in the shade and read as blue paint.
        let grey = vec3<f32>(dot(lit.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)));
        lit = vec4<f32>(mix(lit.rgb, grey * mix(vec3<f32>(1.0), water.foam.rgb, 0.5), 0.75 * foam) * mix(1.0, 0.55 + 0.6 * froth, foam), lit.a);
    }

    // Premultiplied: `color` is added, the scene behind is kept by `1 - alpha`.
    var color: vec3<f32>;
    var keep: f32;
    if is_front {
        // Consistent Fresnel from the same horizon-clamped normal PBR shaded.
        let fresnel = schlick(0.02, dot(N_lit, V));
        let through = (1.0 - fresnel) * (1.0 - foam);
        if scene_ready() {
            // The scene behind, bent (attenuated right at the shoreline so
            // shallow edges meet the ground without a jump).
            let refract_fade = smoothstep(0.0, 0.25, shore_depth);
            let behind = refracted(uv, world, N, path, refract_fade);
            var seen_color = behind.color;
            // Caustics on what lies under the surface, in the sun (its
            // shadow map), fading where they would be finer than a pixel and
            // in deep water, where the sun's disc and the scattering blur them.
            let strength = water.caustics.x;
            let depth_below = world.z - behind.point.z;
            if strength > 0.0 && behind.point.w > 0.0 && depth_below > 0.02 && lights.n_directional_lights > 0u && sun_dir.z > 0.05 {
                let to_bed = length(view.world_position - behind.point.xyz);
                let pixel_angle = 2.0 / (abs(view.clip_from_view[1][1]) * view.viewport.w);
                let sin_air = sqrt(max(1.0 - V.z * V.z, 0.0));
                let cos_water = sqrt(max(1.0 - sin_air * sin_air / (1.33 * 1.33), 0.0));
                let footprint = to_bed * pixel_angle / max(cos_water, 0.1);
                let fade = (1.0 - smoothstep(0.03, 0.12, footprint)) * exp(-depth_below / 10.0) * smoothstep(0.02, 0.35, depth_below);
                if fade > 0.01 {
                    var shadow = 1.0;
                    let light = &lights.directional_lights[sun_index()];
                    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
                        let view_z = dot(vec4<f32>(view.view_from_world[0].z, view.view_from_world[1].z, view.view_from_world[2].z, view.view_from_world[3].z), vec4<f32>(behind.point.xyz, 1.0));
                        shadow = fetch_directional_shadow(sun_index(), vec4<f32>(behind.point.xyz, 1.0), vec3<f32>(0.0, 0.0, 1.0), view_z, frag);
                    }
                    if shadow > 0.01 {
                        let down = refract(-sun_dir, vec3<f32>(0.0, 0.0, 1.0), 1.0 / 1.33);
                        // Keep delicate ripple caustics alive in calm shallow
                        // water so beaches shimmer naturally without a cutoff.
                        let caustic_scale = max(scale, 0.35 * smoothstep(0.02, 0.5, depth_below));
                        var gain: vec3<f32>;
                        if speed > 0.01 {
                            let a = focus_rgb(behind.point.xy, depth_below, down, caustic_scale, distance, -flow * phase_a * cycle);
                            let b = focus_rgb(behind.point.xy, depth_below, down, caustic_scale, distance, -flow * phase_b * cycle);
                            gain = mix(a, b, phase_mix);
                        } else {
                            gain = focus_rgb(behind.point.xy, depth_below, down, caustic_scale, distance, vec2<f32>(0.0));
                        }
                        // Only the sun's share of the light on the ground is focused.
                        let sun_lum = dot(sun / 3.14159, vec3<f32>(0.2126, 0.7152, 0.0722));
                        let sky_lum = dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722));
                        let share = sun_lum / max(sun_lum + sky_lum, 1e-5);
                        seen_color *= vec3<f32>(1.0) + (gain - vec3<f32>(1.0)) * strength * share * shadow * fade;
                    }
                }
            }
            // Subtle 3D contact shadow cast by thick advancing foam lips onto
            // shallow wet sand directly beneath (Zicore/swash look detail).
            if has_behind && shore_depth < 0.7 && foam > 0.25 {
                let lip_shadow = smoothstep(0.25, 0.85, foam) * (1.0 - smoothstep(0.0, 0.7, shore_depth));
                seen_color *= 1.0 - 0.30 * lip_shadow;
            }
            // Suspended stirred sand turbidity in the shallow surf zone.
            var scatter_here = inscatter;
            if mode() != FLOW && shore_depth < 1.8 {
                let stir = (1.0 - smoothstep(0.1, 1.8, shore_depth)) * saturate(0.25 + cover * 0.75);
                let sand_tint = vec3<f32>(0.34, 0.28, 0.18) * light_in;
                scatter_here = mix(inscatter, sand_tint, stir * 0.45);
            }
            let bent = exp(-water.absorption.rgb * behind.path);
            let body = scatter_here * (vec3<f32>(1.0) - bent) + seen_color * bent + sss_glow;
            color = lit.rgb + body * through;
            keep = 0.0;
            // What is on screen takes the place of the sky it hides in the
            // reflection (Patina's rule), on calm enough water.
            let roughness = pbr_input.material.perceptual_roughness;
            if roughness < 0.35 {
                let smooth_normal = normalize(mix(N_lit, vec3<f32>(0.0, 0.0, 1.0), 0.5));
                let R = reflect(-V, smooth_normal);
                var seen = vec4<f32>(0.0);
                if water.caustics.y > 0.5 {
                    seen = screen_reflection(world, R);
                }
                let weight = fresnel * (1.0 - foam) * (1.0 - roughness / 0.35);
                // Off screen, Patina's rays: what they hit in place of the
                // sky (hardware ray tracing or the distance fields).
                let traced = patina_reflection(world);
                let instead = seen.rgb * seen.a + traced.rgb * traced.a * (1.0 - seen.a);
                let hidden = seen.a + traced.a * (1.0 - seen.a);
                if hidden > 0.0 {
                    // The sky that goes is the one Bevy's light gave here.
                    let sky_here = sky_radiance(reflect(-V, N_lit), roughness);
                    color = max(color + (instead - sky_here * hidden) * weight, vec3<f32>(0.0));
                }
            }
            // Soft shoreline contact feathering over the first few centimetres
            // so water meets beaches, rocks, banks and dry Flow cells cleanly,
            // while keeping crisp contact foam visible right at object waterlines.
            var edge_fade = 1.0;
            if has_behind {
                edge_fade = smoothstep(0.0, 0.06, shore_depth);
                edge_fade = max(edge_fade, foam * smoothstep(0.0, 0.015, shore_depth));
            }
            if mode() == FLOW {
                edge_fade = min(edge_fade, smoothstep(DRY, 0.06, depth_here));
            }
            color = mix(behind.color, color, edge_fade);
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
