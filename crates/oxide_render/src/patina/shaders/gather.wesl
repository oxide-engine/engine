// Final gather with screen probes (ch. 07), simplified version: one probe per
// 16×16 pixel tile, 8×8 rays per probe, SH L1 for the irradiance, a spatial
// filter between neighbouring probes, per-pixel interpolation with plane
// weights, temporal accumulation and a spatial denoise of the result.

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, MeshSdfHit, trace_global_sdf, sample_global_hit, sample_mesh_hit, global_voxel_size,
    cull_slice, cull_cell, cull_objects, sky_light, light_of_hit, storable,
};
import package::patina::shaders::radiance_cache_lookup::{
    radiance_cache_level, radiance_cache_min_distance, sample_radiance_cache_sky, sample_radiance_cache_irradiance,
};
import package::patina::shaders::radiance_cache_common::rc_square_to_sphere;
@if(HARDWARE_RT)
import package::patina::shaders::hardware_rt::{hw_trace, hw_sample};

struct GatherParams {
    // x, y: probes per axis; z: frame; w: hardware ray tracing (0 no, 1 yes,
    // 2 right half of the screen only, for `rt_compare`).
    size: vec4<u32>,
    // x: pre-exposure; y: distance of the SDF meshes; z: maximum distance; w: max frames accumulated.
    values: vec4<f32>,
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
    // x: strength of the spatial denoise (0 off).
    denoise: vec4<f32>,
};

struct Probe {
    // xyz: position; w: linear depth (≤ 0: invalid probe).
    position: vec4<f32>,
    // xyz: normal, zero on a leaf (its rays go all around); w: pixel of the probe
    // (x + y · 65536).
    normal: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: GatherParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var gbuffer: texture_2d<u32>;
@group(0) @binding(4) var motion_vectors: texture_2d<f32>;
@group(0) @binding(5) var<storage, read_write> probes: array<Probe>;
// Four vec4 per probe: SH L1 of r, g, b (L00, L1-1, L10, L11) and of the open
// sky (1 where a ray reaches it, 0 where the scene is in the way).
@group(0) @binding(6) var<storage, read_write> probe_sh: array<vec4<f32>>;
@group(0) @binding(7) var probe_radiance: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var history_in: texture_2d<f32>;
@group(0) @binding(9) var history_out: texture_storage_2d<rgba16float, write>;
// Destination of a spatial filter pass (same layout as `probe_sh`).
@group(0) @binding(10) var<storage, read_write> probe_sh_out: array<vec4<f32>>;
// Per pixel: frames accumulated in the history, and how much of the sky the
// surface sees (accumulated like the irradiance; the composite reads it).
@group(0) @binding(11) var frames_in: texture_2d<f32>;
@group(0) @binding(12) var frames_out: texture_storage_2d<rg32float, write>;
// Spatial denoise of the accumulated irradiance: what the vertical pass reads,
// and what each pass writes.
@group(0) @binding(13) var denoise_in: texture_2d<f32>;
@group(0) @binding(14) var denoise_out: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;
const TILE: u32 = 16u;
// vec4 per probe in `probe_sh`.
const SH_STRIDE: u32 = 4u;
// Weight of the distance from a probe's plane, relative to its depth (R07-04).
const PLANE_WEIGHT: f32 = 10000.0;
// Relative depth change past which the history belongs to another surface (R07-16).
const HISTORY_DEPTH_TOLERANCE: f32 = 0.1;
// Plane weight between screen probes in the spatial filter: looser than the
// per-pixel one, so probes on bumpy surfaces (rock, foliage) still average.
const PROBE_FILTER_PLANE_WEIGHT: f32 = 1000.0;
// How wide a part of the sky a ray of a probe reads (see `sky_light`): one of 64 over a
// hemisphere stands for about a tenth of a steradian.
const SKY_BLUR: f32 = 0.5;
// Plane weight and spacing (pixels) of the taps of the spatial denoise.
const DENOISE_PLANE_WEIGHT: f32 = 1000.0;
const DENOISE_STRIDE: i32 = 6;

// Weight of a point at `position` seen from a probe at `origin` with normal
// `normal` and linear depth `depth`: 1 on the probe's plane, falling fast off it.
fn plane_weight(origin: vec3<f32>, normal: vec3<f32>, depth: f32, position: vec3<f32>) -> f32 {
    return plane_weight_with(origin, normal, depth, position, PLANE_WEIGHT);
}

// `plane_weight` with its own sharpness: `k` is the weight of the squared
// distance from the plane, relative to the depth.
fn plane_weight_with(origin: vec3<f32>, normal: vec3<f32>, depth: f32, position: vec3<f32>, k: f32) -> f32 {
    let relative = abs(dot(position - origin, normal)) / depth;
    return exp2(-k * relative * relative);
}

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn gbuffer_normal(pixel: vec2<i32>) -> vec3<f32> {
    let packed = textureLoad(gbuffer, pixel, 0).w;
    return octahedral_decode_unorm(vec2(f32(packed & 0xFFFu), f32((packed >> 12u) & 0xFFFu)) / 4095.0);
}

// How much light a leaf or a blade of grass lets through, 0 for everything else (see
// `foliage_light.wesl`).
//
// Leaves point everywhere and are lit on both sides. A probe gathers over the
// hemisphere of its own surface, and says nothing about light from behind it: a leaf
// that faced the other way got none at all, and crowns and meadows were full of
// black specks. On a leaf the rays of a probe go all around instead.
fn leaf_transmission(pixel: vec2<i32>) -> f32 {
    return f32(textureLoad(gbuffer, pixel, 0).w >> 28u) / 15.0;
}

fn on_leaf(probe: Probe) -> bool {
    return dot(probe.normal.xyz, probe.normal.xyz) < 0.5;
}

// Weight of two points of foliage at these depths: there is no plane to stay on.
fn foliage_weight(depth: f32, other: f32) -> f32 {
    let relative = abs(depth - other) / depth;
    return exp2(-300.0 * relative * relative);
}

fn world_position(pixel: vec2<i32>, depth: f32) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_buffer));
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let clip = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let w = view.world_from_clip * clip;
    return w.xyz / w.w;
}

fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// Jitter of the probe inside the tile: common to all tiles, changes every frame (R07-01).
fn probe_jitter() -> vec2<u32> {
    let h = hash(params.size.z % 8u);
    return vec2(h % TILE, (h >> 8u) % TILE);
}

@compute @workgroup_size(8, 8, 1)
fn place(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size.xy) {
        return;
    }
    let screen = vec2<u32>(textureDimensions(depth_buffer));
    let pixel = min(id.xy * TILE + probe_jitter(), screen - 1u);
    let index = id.y * params.size.x + id.x;
    let depth = textureLoad(depth_buffer, vec2<i32>(pixel), 0);
    if depth <= 0.0 {
        probes[index] = Probe(vec4(0.0, 0.0, 0.0, -1.0), vec4(0.0));
        return;
    }
    let p = world_position(vec2<i32>(pixel), depth);
    let n = select(gbuffer_normal(vec2<i32>(pixel)), vec3(0.0), leaf_transmission(vec2<i32>(pixel)) > 0.0);
    let linear_depth = view.clip_from_view[3][2] / depth;
    probes[index] = Probe(vec4(p, linear_depth), vec4(n, bitcast<f32>(pixel.x + pixel.y * 65536u)));
}

// Radiance along a probe ray (R07-07): SDF meshes of its froxel up to the
// mesh distance, then global SDF, then radiance cache, then sky. Light
// from the surface cache, and from the sky itself for a ray that nothing stops: what
// is in the way of the sky takes exactly its own part of it away. `a`: 1 if the ray
// reaches the sky, 0 if the scene stops it (what the radiance cache saw, past the handoff).
fn trace_radiance(probe: Probe, dir: vec3<f32>) -> vec4<f32> {
    let packed = bitcast<u32>(probe.normal.w);
    let pixel = vec2(packed & 0xFFFFu, packed >> 16u);
    var origin = probe.position.xyz + probe.normal.xyz * 0.05;
    if on_leaf(probe) {
        // The distance field of a crown is a cloud with voxels of half a metre: a
        // ray that starts inside it would stop at once. What is nearer than this
        // is in the occlusion of the plant. Downwards the ground may be close.
        origin += dir * mix(0.1, 1.0, smoothstep(-0.4, 0.1, dir.z));
    }
    // With the radiance cache the ray stops at about two cells (§2.4):
    // the cache covers the rest. Same clipmap chosen by the marking.
    let level = radiance_cache_level(probe.position.xyz);
    var max_distance = params.values.z;
    if level >= 0 {
        max_distance = min(radiance_cache_min_distance(level), max_distance);
    }
    @if(HARDWARE_RT)
    {
        let screen = textureDimensions(depth_buffer);
        if params.size.w == 1u || (params.size.w == 2u && pixel.x >= screen.x / 2u) {
            return trace_radiance_hw(probe.position.xyz, origin, dir, level, max_distance);
        }
    }
    let mesh_distance = min(params.values.y, max_distance);
    let cell = cull_cell(pixel, cull_slice(probe.position.w));
    var best = MeshSdfHit(false, mesh_distance, vec3(0.0), 0u, 0u);
    for (var i = 0u; i < min(cell.y, 64u); i++) {
        let hit = trace_mesh_sdf(cull_objects[cell.x + i], origin, dir, best.t);
        if hit.hit && hit.t < best.t {
            best = hit;
        }
    }
    if best.hit {
        return vec4(light_of_hit(sample_mesh_hit(best.object, origin + dir * best.t, best.normal), dir, SKY_BLUR), 0.0);
    }
    // Without SDF meshes (Medium) the global SDF starts at two voxels of the finest
    // clipmap: closer it would hit the surface the ray starts from.
    let global_start = max(mesh_distance - 0.1, 2.0 * global_voxel_size(0u));
    let global = trace_global_sdf(origin, dir, global_start, max_distance);
    if global.hit {
        return vec4(light_of_hit(sample_global_hit(global.clipmap, origin + dir * global.t, global.normal), dir, SKY_BLUR), 0.0);
    }
    if level >= 0 {
        let cached = sample_radiance_cache_sky(level, probe.position.xyz, dir);
        if cached.weight > 0.0 {
            return vec4(cached.radiance, cached.sky);
        }
        // Probes still empty: the ray continues all the way.
        let far = trace_global_sdf(origin, dir, max_distance, params.values.z);
        if far.hit {
            return vec4(light_of_hit(sample_global_hit(far.clipmap, origin + dir * far.t, far.normal), dir, SKY_BLUR), 0.0);
        }
    }
    return vec4(sky_light(dir, SKY_BLUR), 1.0);
}

// The same ray against the TLAS (F7): hardware hit up to the handoff to the
// radiance cache, then the cache, then the rest of the ray.
@if(HARDWARE_RT)
fn trace_radiance_hw(probe_position: vec3<f32>, origin: vec3<f32>, dir: vec3<f32>, level: i32, max_distance: f32) -> vec4<f32> {
    let near = hw_trace(origin, dir, 0.0, max_distance);
    if near.hit {
        return vec4(light_of_hit(hw_sample(near), dir, SKY_BLUR), 0.0);
    }
    if level >= 0 {
        let cached = sample_radiance_cache_sky(level, probe_position, dir);
        if cached.weight > 0.0 {
            return vec4(cached.radiance, cached.sky);
        }
        let far = hw_trace(origin, dir, max_distance, params.values.z);
        if far.hit {
            return vec4(light_of_hit(hw_sample(far), dir, SKY_BLUR), 0.0);
        }
    }
    return vec4(sky_light(dir, SKY_BLUR), 1.0);
}

var<workgroup> sh_r: array<vec4<f32>, 64>;
var<workgroup> sh_g: array<vec4<f32>, 64>;
var<workgroup> sh_b: array<vec4<f32>, 64>;
var<workgroup> sh_sky: array<vec4<f32>, 64>;

@compute @workgroup_size(8, 8, 1)
fn trace(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = group.y * params.size.x + group.x;
    let thread = local.y * 8u + local.x;
    let probe = probes[index];
    var radiance = vec3(0.0);
    var open_sky = 1.0;
    var dir = vec3(0.0, 1.0, 0.0);
    if probe.position.w > 0.0 {
        // 64 directions on an equal-area octahedron, with a jitter per probe and frame (R07-05);
        // those below the surface are reflected into the hemisphere of the normal.
        let j = hash(index * 9781u + params.size.z * 6271u);
        let jitter = vec2(f32(j & 0xFFFFu), f32(j >> 16u)) / 65536.0;
        dir = rc_square_to_sphere((vec2<f32>(local.xy) + jitter) / 8.0);
        let n = probe.normal.xyz;
        let below = dot(dir, n);
        if below < 0.0 && !on_leaf(probe) {
            dir = dir - 2.0 * below * n;
        }
        let traced = storable(trace_radiance(probe, dir));
        radiance = traced.rgb;
        open_sky = traced.a;
        // Intensity limit of the rays before accumulation (R07-09).
        let peak = max(max(radiance.r, radiance.g), radiance.b);
        radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
    }
    textureStore(probe_radiance, vec2<i32>(group.xy * 8u + local.xy), vec4(radiance, 1.0));
    // Projection onto SH L1: uniform samples on the hemisphere, weight 2π/64, or on
    // the whole sphere.
    let weight = select(2.0, 4.0, on_leaf(probe)) * PI / 64.0;
    let basis = vec4(0.282095, 0.488603 * dir.y, 0.488603 * dir.z, 0.488603 * dir.x) * weight;
    sh_r[thread] = basis * radiance.r;
    sh_g[thread] = basis * radiance.g;
    sh_b[thread] = basis * radiance.b;
    sh_sky[thread] = basis * open_sky;
    workgroupBarrier();
    if thread == 0u {
        var r = vec4(0.0);
        var g = vec4(0.0);
        var b = vec4(0.0);
        var s = vec4(0.0);
        for (var i = 0u; i < 64u; i++) {
            r += sh_r[i];
            g += sh_g[i];
            b += sh_b[i];
            s += sh_sky[i];
        }
        probe_sh[index * SH_STRIDE] = r;
        probe_sh[index * SH_STRIDE + 1u] = g;
        probe_sh[index * SH_STRIDE + 2u] = b;
        probe_sh[index * SH_STRIDE + 3u] = s;
    }
}

// Spatial filter between screen probes (R07-10): one 3×3 pass from `probe_sh`
// into `probe_sh_out`. A neighbour counts if it lies near the plane of this
// probe and faces less than 90° away, so light does not leak across depth
// edges or around sharp corners. Several passes widen the filter.
@compute @workgroup_size(8, 8, 1)
fn filter_probes(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.size.xy) {
        return;
    }
    let index = id.y * params.size.x + id.x;
    let center = probes[index];
    var r = probe_sh[index * SH_STRIDE];
    var g = probe_sh[index * SH_STRIDE + 1u];
    var b = probe_sh[index * SH_STRIDE + 2u];
    var s = probe_sh[index * SH_STRIDE + 3u];
    if center.position.w > 0.0 {
        var total = 1.0;
        for (var k = 0u; k < 9u; k++) {
            let offset = vec2<i32>(i32(k % 3u) - 1, i32(k / 3u) - 1);
            let t = vec2<i32>(id.xy) + offset;
            if k == 4u || any(t < vec2(0)) || any(t >= vec2<i32>(params.size.xy)) {
                continue;
            }
            let neighbor_index = u32(t.y) * params.size.x + u32(t.x);
            let neighbor = probes[neighbor_index];
            if neighbor.position.w <= 0.0 {
                continue;
            }
            // Up to 90° apart: the SH of a neighbour holds light from all
            // around it, and on rock or foliage the normals of nearby probes
            // rarely agree, so a narrow cone would leave them unfiltered.
            let facing = smoothstep(0.0, 0.75, dot(center.normal.xyz, neighbor.normal.xyz));
            var weight = facing
                * plane_weight_with(center.position.xyz, center.normal.xyz, center.position.w, neighbor.position.xyz, PROBE_FILTER_PLANE_WEIGHT);
            // A hemisphere and a sphere of rays do not mix.
            if on_leaf(center) || on_leaf(neighbor) {
                weight = select(0.0, foliage_weight(center.position.w, neighbor.position.w), on_leaf(center) && on_leaf(neighbor));
            }
            r += probe_sh[neighbor_index * SH_STRIDE] * weight;
            g += probe_sh[neighbor_index * SH_STRIDE + 1u] * weight;
            b += probe_sh[neighbor_index * SH_STRIDE + 2u] * weight;
            s += probe_sh[neighbor_index * SH_STRIDE + 3u] * weight;
            total += weight;
        }
        r /= total;
        g /= total;
        b /= total;
        s /= total;
    }
    probe_sh_out[index * SH_STRIDE] = r;
    probe_sh_out[index * SH_STRIDE + 1u] = g;
    probe_sh_out[index * SH_STRIDE + 2u] = b;
    probe_sh_out[index * SH_STRIDE + 3u] = s;
}

// What the sky gives a surface with normal `n` that nothing shades: the widest reading
// of the sky along the normal, as if it filled the hemisphere. For the pixels that have
// neither a probe nor the irradiance field to ask.
fn open_sky_irradiance(n: vec3<f32>) -> vec3<f32> {
    return PI * sky_light(n, 1.0);
}

// Irradiance from SH L1 for a normal (convolution with the cosine: π and 2π/3).
fn sh_irradiance(probe: u32, n: vec3<f32>) -> vec3<f32> {
    let basis = vec4(0.282095 * PI, 0.488603 * n.y * 2.0 * PI / 3.0, 0.488603 * n.z * 2.0 * PI / 3.0, 0.488603 * n.x * 2.0 * PI / 3.0);
    let e = vec3(dot(probe_sh[probe * SH_STRIDE], basis), dot(probe_sh[probe * SH_STRIDE + 1u], basis), dot(probe_sh[probe * SH_STRIDE + 2u], basis));
    return max(e, vec3(0.0));
}

// How much of the sky a surface with normal `n` sees, from the probe's SH of the
// open sky: 1 = all of it. The rays of a probe cover the hemisphere of its own
// normal `probe_normal`, so the answer is what they found over what the same
// rays would give with nothing in the way; a surface that faces another way
// than the probe is judged on the part of the sky the two share.
fn sky_visibility(probe: u32, n: vec3<f32>, probe_normal: vec3<f32>) -> f32 {
    let basis = vec4(0.282095 * PI, 0.488603 * n.y * 2.0 * PI / 3.0, 0.488603 * n.z * 2.0 * PI / 3.0, 0.488603 * n.x * 2.0 * PI / 3.0);
    let seen = dot(probe_sh[probe * SH_STRIDE + 3u], basis);
    let open = PI * coverage(n, probe_normal);
    return saturate(seen / max(open, 0.25 * PI));
}

// How much of what a surface with normal `n` sees is among the rays of a probe.
fn coverage(n: vec3<f32>, probe_normal: vec3<f32>) -> f32 {
    return select(0.5 * (1.0 + dot(n, probe_normal)), 1.0, dot(probe_normal, probe_normal) < 0.5);
}

// Irradiance of one side of a leaf from a probe. Where the probe did not look, the
// mean of what it saw stands in.
fn leaf_side(probe: u32, n: vec3<f32>, probe_normal: vec3<f32>) -> vec3<f32> {
    let covered = coverage(n, probe_normal);
    if covered > 0.99 {
        return sh_irradiance(probe, n);
    }
    let mean = 2.0 * 0.282095 * PI * vec3(probe_sh[probe * SH_STRIDE].x, probe_sh[probe * SH_STRIDE + 1u].x, probe_sh[probe * SH_STRIDE + 2u].x);
    return mix(max(mean, vec3(0.0)), sh_irradiance(probe, n) / max(covered, 0.25), smoothstep(0.1, 0.5, covered));
}


@compute @workgroup_size(8, 8, 1)
fn integrate(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if any(id.xy >= size) {
        return;
    }
    let pixel = vec2<i32>(id.xy);
    let depth = textureLoad(depth_buffer, pixel, 0);
    if depth <= 0.0 {
        textureStore(history_out, pixel, vec4(0.0));
        textureStore(frames_out, pixel, vec4(0.0));
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(pixel);
    let linear_depth = view.clip_from_view[3][2] / depth;

    // The four probes around the pixel: bilinear × plane weight (R07-04).
    let f = (vec2<f32>(id.xy) + 0.5) / f32(TILE) - 0.5;
    let base = vec2<i32>(floor(f));
    let frac = f - floor(f);
    var irradiance = vec3(0.0);
    var total = 0.0;
    var fallback = vec3(0.0);
    var fallback_weight = 0.0;
    var sky = 0.0;
    var fallback_sky = 0.0;
    let through = leaf_transmission(pixel);
    for (var k = 0u; k < 4u; k++) {
        let o = vec2<i32>(i32(k & 1u), i32(k >> 1u));
        let t = clamp(base + o, vec2(0), vec2<i32>(params.size.xy) - 1);
        let index = u32(t.y) * params.size.x + u32(t.x);
        let probe = probes[index];
        if probe.position.w <= 0.0 {
            continue;
        }
        let bilinear = select(1.0 - frac.x, frac.x, o.x == 1) * select(1.0 - frac.y, frac.y, o.y == 1) + 1e-4;
        var plane = plane_weight(p, n, linear_depth, probe.position.xyz);
        var e = sh_irradiance(index, n);
        if through > 0.0 {
            // Both sides of a leaf are lit, and part of the light goes through.
            plane = foliage_weight(linear_depth, probe.position.w) * select(0.1, 1.0, on_leaf(probe));
            e = leaf_side(index, n, probe.normal.xyz) + leaf_side(index, -n, probe.normal.xyz) * through;
        }
        let open = sky_visibility(index, n, probe.normal.xyz);
        irradiance += e * bilinear * plane;
        sky += open * bilinear * plane;
        total += bilinear * plane;
        fallback += e * bilinear;
        fallback_sky += open * bilinear;
        fallback_weight += bilinear;
    }
    if total > 1e-3 {
        irradiance /= total;
        sky /= total;
    } else if fallback_weight > 0.0 {
        irradiance = fallback / fallback_weight;
        sky = fallback_sky / fallback_weight;
    } else {
        // No probe to ask: the sky as an open surface would have it.
        irradiance = open_sky_irradiance(n);
        sky = 1.0;
    }

    accumulate(id.xy, size, irradiance, sky, linear_depth);
}

// Temporal accumulation with reprojection from the motion vectors (R07-16).
// The history is read bilinearly from the four texels around the previous
// position, skipping those whose depth does not match (disocclusion). The new
// frame weighs 1 / frames: a pixel with no history takes the new value, one
// with a steady history averages over up to `params.values.w` frames.
fn accumulate(id: vec2<u32>, size: vec2<u32>, irradiance: vec3<f32>, sky: f32, linear_depth: f32) {
    let pixel = vec2<i32>(id);
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let previous_uv = uv - textureLoad(motion_vectors, pixel, 0).xy;
    var history = vec3(0.0);
    var history_frames = 0.0;
    var history_sky = 0.0;
    var total = 0.0;
    if all(previous_uv >= vec2(0.0)) && all(previous_uv < vec2(1.0)) {
        let f = previous_uv * vec2<f32>(size) - 0.5;
        let base = vec2<i32>(floor(f));
        let frac = f - floor(f);
        for (var k = 0u; k < 4u; k++) {
            let o = vec2<i32>(i32(k & 1u), i32(k >> 1u));
            let t = base + o;
            if any(t < vec2(0)) || any(t >= vec2<i32>(size)) {
                continue;
            }
            let texel = textureLoad(history_in, t, 0);
            if texel.a <= 0.0 || abs(texel.a - linear_depth) >= HISTORY_DEPTH_TOLERANCE * linear_depth {
                continue;
            }
            let weight = select(1.0 - frac.x, frac.x, o.x == 1) * select(1.0 - frac.y, frac.y, o.y == 1);
            history += texel.rgb * weight;
            let accumulated = textureLoad(frames_in, t, 0);
            history_frames += accumulated.r * weight;
            history_sky += accumulated.g * weight;
            total += weight;
        }
    }
    var result = irradiance;
    var result_sky = sky;
    var frames = 1.0;
    // Below this the valid texels are slivers at the edge of a disocclusion.
    if total > 0.05 {
        history /= total;
        frames = min(history_frames / total + 1.0, max(params.values.w, 1.0));
        result = mix(history, irradiance, 1.0 / frames);
        result_sky = mix(history_sky / total, sky, 1.0 / frames);
    }
    textureStore(history_out, pixel, storable(vec4(result, linear_depth)));
    textureStore(frames_out, pixel, storable(vec4(frames, result_sky, 0.0, 0.0)));
}

// Gather as an irradiance field (Low quality, R09-18…21): no rays per pixel or
// per screen probe, the irradiance comes from the radiance cache probes.
@compute @workgroup_size(8, 8, 1)
fn integrate_field(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if any(id.xy >= size) {
        return;
    }
    let pixel = vec2<i32>(id.xy);
    let depth = textureLoad(depth_buffer, pixel, 0);
    if depth <= 0.0 {
        textureStore(history_out, pixel, vec4(0.0));
        textureStore(frames_out, pixel, vec4(0.0));
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(pixel);
    let linear_depth = view.clip_from_view[3][2] / depth;
    // The probes of the field see the sky where nothing is in their way, so the field
    // has its light and its shade; where there is no field yet, the open sky.
    var irradiance = open_sky_irradiance(n);
    let level = radiance_cache_level(p);
    if level >= 0 {
        let field = sample_radiance_cache_irradiance(level, p + n * 0.05, n);
        if field.w > 0.0 {
            irradiance = field.rgb;
        }
    }
    accumulate(id.xy, size, irradiance, 1.0, linear_depth);
}

// Spatial denoise of the accumulated irradiance, one axis per pass: nine taps
// `DENOISE_STRIDE` pixels apart (wider than a probe tile, whose error is shared), weighted by the distance from the plane of the
// pixel and by the difference of the normals. The neighbours weigh more where
// the history is short (motion, disocclusions: the irradiance is the noisy
// value of few frames) and little where it is steady, so a still image keeps
// its detail.
fn denoise(id: vec2<u32>, axis: vec2<i32>, from_history: bool) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if any(id >= size) {
        return;
    }
    let pixel = vec2<i32>(id);
    let center = select(textureLoad(denoise_in, pixel, 0), textureLoad(history_in, pixel, 0), from_history);
    let depth = textureLoad(depth_buffer, pixel, 0);
    if depth <= 0.0 || params.denoise.x <= 0.0 {
        textureStore(denoise_out, pixel, center);
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(pixel);
    let linear_depth = center.a;
    let frames = max(textureLoad(frames_in, pixel, 0).r, 1.0);
    let strength = params.denoise.x / sqrt(frames);
    let leaf = leaf_transmission(pixel) > 0.0;
    var sum = center.rgb;
    var total = 1.0;
    for (var i = -4; i <= 4; i++) {
        if i == 0 {
            continue;
        }
        let t = pixel + axis * i * DENOISE_STRIDE;
        if any(t < vec2(0)) || any(t >= vec2<i32>(size)) {
            continue;
        }
        let tap_depth = textureLoad(depth_buffer, t, 0);
        if tap_depth <= 0.0 {
            continue;
        }
        let tap = select(textureLoad(denoise_in, t, 0), textureLoad(history_in, t, 0), from_history);
        var facing = pow(saturate(dot(n, gbuffer_normal(t))), 4.0);
        var plane = plane_weight_with(p, n, linear_depth, world_position(t, tap_depth), DENOISE_PLANE_WEIGHT);
        if leaf && leaf_transmission(t) > 0.0 {
            facing = max(facing, 0.3);
            plane = foliage_weight(linear_depth, view.clip_from_view[3][2] / tap_depth);
        }
        let weight = strength * exp2(-f32(i * i) / 8.0) * facing * plane;
        sum += tap.rgb * weight;
        total += weight;
    }
    textureStore(denoise_out, pixel, vec4(sum / total, center.a));
}

@compute @workgroup_size(8, 8, 1)
fn denoise_horizontal(@builtin(global_invocation_id) id: vec3<u32>) {
    denoise(id.xy, vec2(1, 0), true);
}

@compute @workgroup_size(8, 8, 1)
fn denoise_vertical(@builtin(global_invocation_id) id: vec3<u32>) {
    denoise(id.xy, vec2(0, 1), false);
}
