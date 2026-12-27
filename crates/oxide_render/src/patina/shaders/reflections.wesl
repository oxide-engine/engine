// Patina reflections (ch. 08), simplified version: one GGX ray per
// 2×2 block on the pixels below the maximum roughness, SDF meshes then global SDF,
// radiance from the surface cache; full-resolution reconstruction and temporal
// accumulation.
//
// Steadiness: the GGX samples of a pixel follow a low-discrepancy sequence
// over the frames (not white noise), the reconstruction takes only the rays
// of nearby pixels on the same surface, and the history averages over up to
// `params.temporal.x` frames, held within the spread of this frame's rays
// (tighter while the view moves) so a reflection does not trail behind.
// Last, a spatial filter in two passes (horizontal, vertical) averages each
// pixel with its neighbours on the same surface over the screen footprint of
// its specular lobe: wide on rough surfaces with distant hits, nothing on a
// mirror or at a contact.
//
// Each ray is first marched on the depth buffer (screen trace, ch. 08 §3):
// what it hits on screen takes its light from the previous frame, reprojected
// with the motion vectors, so the objects in view reflect with their real
// shape and material (a chrome sphere stays chrome in a mirror floor). Rays that
// leave the screen or pass behind everything go on to the distance fields.
//
// With an environment map on the view (the sky of the atmosphere) Bevy already
// adds its specular: then a ray that reaches the sky brings no light. Next to
// the light of the hits goes the share of the rays that hit something (`covered`):
// the composite takes that share away from the sky Bevy added, read as Bevy reads
// it, so the object takes the place of the sky behind it. Subtracting the sky here,
// ray by ray, took away more than there was: the map it was read from is not the one
// Bevy lights with, and reflections went below zero (yellow, red, black).

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, MeshSdfHit, trace_global_sdf, GlobalSdfHit, sample_global_hit, sample_mesh_hit, global_voxel_size,
    cull_slice, cull_cell, cull_objects,
};
@if(HARDWARE_RT)
import package::patina::shaders::hardware_rt::{hw_trace, hw_sample};

struct ReflectionParams {
    // x: frame; y: hardware ray tracing (0 no, 1 yes, 2 right half); z: 1 when
    // Bevy lights the view with an environment map; w: 1 when
    // `scene_history` holds the previous frame.
    counts: vec4<u32>,
    // x: pre-exposure; y: distance of the SDF meshes; z: maximum distance; w: maximum roughness.
    values: vec4<f32>,
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
    // x: frames the history averages over at most; y: strength of the spatial
    // filter; z: intensity of the environment map.
    temporal: vec4<f32>,
    // Rotation of the environment map (quaternion, world to cubemap).
    environment_rotation: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: ReflectionParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var gbuffer: texture_2d<u32>;
@group(0) @binding(4) var motion_vectors: texture_2d<f32>;

@if(PASS_TRACE)
@group(0) @binding(5) var rays_out: texture_storage_2d<rgba16float, write>;
@if(PASS_TRACE)
@group(0) @binding(6) var sky_sampler: sampler;
// The lit scene of the previous frame (Bevy's main texture, view exposure).
@if(PASS_TRACE)
@group(0) @binding(7) var scene_history: texture_2d<f32>;
// Irradiance map of the view's environment (Bevy's diffuse sky light).
@if(PASS_TRACE)
@group(0) @binding(8) var sky_irradiance: texture_cube<f32>;

@if(PASS_RESOLVE)
@group(0) @binding(5) var rays_in: texture_2d<f32>;
@if(PASS_RESOLVE)
@group(0) @binding(6) var history_in: texture_2d<f32>;
@if(PASS_RESOLVE)
@group(0) @binding(7) var history_out: texture_storage_2d<rgba16float, write>;
@if(PASS_RESOLVE)
@group(0) @binding(8) var frames_in: texture_2d<f32>;
@if(PASS_RESOLVE)
@group(0) @binding(9) var frames_out: texture_storage_2d<rgba16float, write>;

@if(PASS_DENOISE)
@group(0) @binding(5) var denoise_in: texture_2d<f32>;
// x: frames accumulated; y: averaged hit distance; z: share of the rays that hit something.
@if(PASS_DENOISE)
@group(0) @binding(6) var frames_now: texture_2d<f32>;
@if(PASS_DENOISE)
@group(0) @binding(7) var denoise_out: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;
// A history texel whose depth differs more than this (relative) is another surface.
const HISTORY_DEPTH_TOLERANCE: f32 = 0.1;
// How fast the weight of a ray falls with its distance from the plane of the
// pixel (relative to the depth): a ray from another surface does not count.
const PLANE_WEIGHT: f32 = 2000.0;
// Taps of the spatial filter on each side of the pixel, and the widest
// footprint it covers, in pixels.
const DENOISE_TAPS: i32 = 4;
const DENOISE_MAX_RADIUS: f32 = 16.0;

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn gbuffer_normal(g: vec4<u32>) -> vec3<f32> {
    return octahedral_decode_unorm(vec2(f32(g.w & 0xFFFu), f32((g.w >> 12u) & 0xFFFu)) / 4095.0);
}

fn world_position(pixel: vec2<i32>, depth: f32) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_buffer));
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return w.xyz / w.w;
}

fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// The `index`-th point of the R2 sequence, shifted by a random offset per pixel
// (Cranley-Patterson rotation). Consecutive samples of one pixel cover the
// square evenly, so the temporal accumulation converges faster than with white
// noise; the offsets keep nearby pixels apart. Fixed point: exact for any index.
fn r2_sample(pixel: vec2<i32>, index: u32) -> vec2<f32> {
    let offset_x = hash(u32(pixel.x) * 1973u + u32(pixel.y) * 9277u);
    let offset_y = hash(offset_x ^ 0x5bd1e995u);
    let x = offset_x + index * 3242174889u;
    let y = offset_y + index * 2447445413u;
    return vec2(f32(x >> 8u), f32(y >> 8u)) / 16777216.0;
}

// GGX sample of the normal (visible, approximated with the D distribution).
fn sample_ggx(n: vec3<f32>, roughness: f32, u: vec2<f32>) -> vec3<f32> {
    let a = roughness * roughness;
    let phi = 2.0 * PI * u.x;
    let cos_theta = sqrt((1.0 - u.y) / (1.0 + (a * a - 1.0) * u.y));
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    let t = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(n.x) > 0.5);
    let b1 = normalize(cross(n, t));
    let b2 = cross(n, b1);
    return normalize(b1 * (sin_theta * cos(phi)) + b2 * (sin_theta * sin(phi)) + n * cos_theta);
}

// The diffuse light Bevy gives a surface with normal `n` from the environment
// map, pre-exposed, for an albedo of 1. The surface cache does not have it (its
// sky is the ambient light), so a hit off screen adds it, or it would look much
// darker than the same surface on screen.
@if(PASS_TRACE)
fn environment_irradiance(n: vec3<f32>) -> vec3<f32> {
    let q = params.environment_rotation;
    let t = 2.0 * cross(q.xyz, n);
    let d = n + q.w * t + cross(q.xyz, t);
    return textureSampleLevel(sky_irradiance, sky_sampler, d.yzx, 0.0).rgb * params.temporal.z * params.values.x;
}

// Screen trace: steps along the ray projected on screen, up to this distance in metres.
const SCREEN_TRACE_DISTANCE: f32 = 40.0;
const SCREEN_TRACE_STEPS: u32 = 48u;
// Screen hits closer than this (metres) are not trusted.
const SCREEN_TRACE_MIN_DISTANCE: f32 = 0.1;
// Voxels a ray may go along its own surface before what it finds counts anyway.
const OWN_SURFACE_STEPS: u32 = 24u;

struct ScreenHit {
    hit: bool,
    pixel: vec2<i32>,
};

// Marches the ray on the depth buffer. The depth of the ray is interpolated in
// screen space (near / depth is linear there); a hit is a step where the ray
// goes behind the surface by less than its assumed thickness, refined by
// bisection. A ray that passes far behind an object goes on, as behind a pillar.
@if(PASS_TRACE)
fn screen_trace(origin: vec3<f32>, dir: vec3<f32>, jitter: f32) -> ScreenHit {
    var result = ScreenHit(false, vec2(0));
    let size = vec2<f32>(textureDimensions(depth_buffer));
    // Perspective only (infinite reverse Z); orthographic views use the distance fields.
    if view.clip_from_view[3][3] == 1.0 {
        return result;
    }
    let near = view.clip_from_view[3][2];
    let start_clip = view.clip_from_world * vec4(origin, 1.0);
    if start_clip.w <= near {
        return result;
    }
    // A ray towards the camera stops just before the near plane.
    var reach = SCREEN_TRACE_DISTANCE;
    let far_clip = view.clip_from_world * vec4(origin + dir * reach, 1.0);
    if far_clip.w < 2.0 * near {
        reach *= (start_clip.w - 2.0 * near) / max(start_clip.w - far_clip.w, 1e-6);
    }
    let end_clip = view.clip_from_world * vec4(origin + dir * reach, 1.0);
    let start = vec3(start_clip.xy / start_clip.w * vec2(0.5, -0.5) + 0.5, start_clip.z / start_clip.w);
    let end = vec3(end_clip.xy / end_clip.w * vec2(0.5, -0.5) + 0.5, end_clip.z / end_clip.w);
    let start_px = start.xy * size;
    let end_px = end.xy * size;
    let span = length(end_px - start_px);
    if span < 2.0 {
        return result;
    }
    let steps = min(SCREEN_TRACE_STEPS, u32(span / 2.0) + 1u);
    // The first sample at least two pixels away: the start is the pixel itself.
    let first = 2.0 / span;
    var previous = 0.0;
    for (var k = 0u; k < steps; k++) {
        let f = mix(first, 1.0, (f32(k) + jitter) / f32(steps));
        let px = mix(start_px, end_px, f);
        if any(px < vec2(0.0)) || any(px >= size) {
            return result;
        }
        let ray_depth = mix(start.z, end.z, f);
        let scene_depth = textureLoad(depth_buffer, vec2<i32>(px), 0);
        // Reverse Z: the ray is behind the surface when its depth is smaller.
        if scene_depth > 0.0 && ray_depth < scene_depth {
            let ray_distance = near / max(ray_depth, 1e-12);
            let scene_distance = near / scene_depth;
            if ray_distance - scene_distance < max(0.2, 0.04 * scene_distance) {
                var lo = previous;
                var hi = f;
                for (var i = 0u; i < 5u; i++) {
                    let mid = 0.5 * (lo + hi);
                    let d = textureLoad(depth_buffer, vec2<i32>(mix(start_px, end_px, mid)), 0);
                    if mix(start.z, end.z, mid) < d {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                result.hit = true;
                result.pixel = vec2<i32>(mix(start_px, end_px, hi));
                return result;
            }
        }
        previous = f;
    }
    return result;
}

// The global SDF, beyond the meshes nearby. A ray that leaves a floor at a low angle
// stays for metres within half a voxel of it, where the field already says "surface":
// the floor would mirror itself, a dark band towards the horizon. Such a hit (low over
// the plane of the pixel, parallel to it: the normal of a hit is turned towards the ray,
// so the floor seen from below its half voxel faces down) is passed over, a voxel at a
// time so that a wall that stands on the floor is still found.
@if(PASS_TRACE)
fn trace_far(p: vec3<f32>, n: vec3<f32>, origin: vec3<f32>, dir: vec3<f32>) -> GlobalSdfHit {
    var start = max(params.values.y - 0.1, 2.0 * global_voxel_size(0u));
    var found = trace_global_sdf(origin, dir, start, params.values.z);
    for (var i = 0u; i < OWN_SURFACE_STEPS && found.hit; i++) {
        let voxel = global_voxel_size(found.clipmap);
        let height = dot(origin + dir * found.t - p, n);
        if height >= voxel || abs(dot(found.normal, n)) < 0.8 {
            break;
        }
        start = found.t + voxel;
        if start >= params.values.z {
            found.hit = false;
            break;
        }
        found = trace_global_sdf(origin, dir, start, params.values.z);
    }
    return found;
}

// The traced pixel in the 2×2 block rotates every frame (rook pattern, R08-05).
fn traced_offset(frame: u32) -> vec2<u32> {
    let i = frame % 4u;
    return vec2(select(0u, 1u, i == 1u || i == 2u), select(0u, 1u, i >= 2u));
}

@if(PASS_TRACE)
@compute @workgroup_size(8, 8, 1)
fn trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    let half = (size + 1u) / 2u;
    if any(id.xy >= half) {
        return;
    }
    let pixel = vec2<i32>(min(id.xy * 2u + traced_offset(params.counts.x), size - 1u));
    let depth = textureLoad(depth_buffer, pixel, 0);
    let g = textureLoad(gbuffer, pixel, 0);
    let roughness = unpack4x8unorm(g.x).a;
    if depth <= 0.0 || roughness >= params.values.w {
        textureStore(rays_out, vec2<i32>(id.xy), vec4(0.0, 0.0, 0.0, -1.0));
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(g);
    let v = normalize(view.world_position - p);
    var h = n;
    // Below 0.001 roughness, the exact mirror (R08-06).
    if roughness > 0.001 {
        // A pixel is traced every fourth frame: frame / 4 is its own sample index.
        let u = r2_sample(pixel, params.counts.x / 4u);
        h = sample_ggx(n, roughness, u * vec2(1.0, 0.7));
    }
    var dir = reflect(-v, h);
    if dot(dir, n) <= 0.0 {
        dir = reflect(-v, n);
    }
    let origin = p + n * 0.05;
    let linear_depth = view.clip_from_view[3][2] / depth;
    let cell = cull_cell(vec2<u32>(pixel), cull_slice(linear_depth));
    var radiance = params.sky.rgb * params.values.x;
    var distance = params.values.z;
    var hit_something = false;
    var on_screen = false;
    if params.counts.w == 1u {
        let jitter = r2_sample(pixel + vec2(7, 3), params.counts.x / 4u).x;
        let screen = screen_trace(origin, dir, jitter);
        if screen.hit {
            let hit_depth = textureLoad(depth_buffer, screen.pixel, 0);
            let hit_point = world_position(screen.pixel, hit_depth);
            let hit_normal = gbuffer_normal(textureLoad(gbuffer, screen.pixel, 0));
            let uv = (vec2<f32>(screen.pixel) + 0.5) / vec2<f32>(size);
            let previous_uv = uv - textureLoad(motion_vectors, screen.pixel, 0).xy;
            // The surface found must be on the ray (not the edge of an object
            // in front of it) and not the surface the ray leaves: under the
            // bulge of a sphere the depth buffer shows the sphere itself, a few
            // centimetres away. Those, back faces and points that were off
            // screen go to the distance fields.
            let along = dot(hit_point - origin, dir);
            let off_ray = length(hit_point - (origin + dir * along));
            let on_ray = along > SCREEN_TRACE_MIN_DISTANCE && off_ray < max(0.05, 0.02 * along);
            if on_ray && dot(hit_normal, dir) < 0.0 && all(previous_uv > vec2(0.0)) && all(previous_uv < vec2(1.0)) {
                let texel = vec2<i32>(previous_uv * vec2<f32>(textureDimensions(scene_history)));
                let lit = textureLoad(scene_history, texel, 0).rgb;
                radiance = lit / max(view.exposure, 1e-12) * params.values.x;
                distance = length(hit_point - origin);
                hit_something = true;
                on_screen = true;
            }
        }
    }
    var hardware = false;
    @if(HARDWARE_RT)
    {
        hardware = !on_screen && (params.counts.y == 1u || (params.counts.y == 2u && u32(pixel.x) >= size.x / 2u));
        if hardware {
            let hit = hw_trace(origin, dir, 0.0, params.values.z);
            if hit.hit {
                let s = hw_sample(hit);
                radiance = select(vec3(0.0), s.lighting + s.albedo * environment_irradiance(hit.normal), s.weight > 0.0);
                distance = hit.t;
                hit_something = true;
            }
        }
    }
    var best = MeshSdfHit(false, params.values.y, vec3(0.0), 0u, 0u);
    for (var i = 0u; i < select(min(cell.y, 64u), 0u, hardware || on_screen); i++) {
        let hit = trace_mesh_sdf(cull_objects[cell.x + i], origin, dir, best.t);
        if hit.hit && hit.t < best.t {
            best = hit;
        }
    }
    if hardware || on_screen {
    } else if best.hit {
        let s = sample_mesh_hit(best.object, origin + dir * best.t, best.normal);
        radiance = s.lighting + s.albedo * environment_irradiance(best.normal);
        distance = best.t;
        hit_something = true;
    } else {
        let global = trace_far(p, n, origin, dir);
        if global.hit {
            let s = sample_global_hit(global.clipmap, origin + dir * global.t, global.normal);
            radiance = select(vec3(0.0), s.lighting + s.albedo * environment_irradiance(global.normal), s.weight > 0.0);
            distance = global.t;
            hit_something = true;
        }
    }
    // Intensity limit of the rays (R08-15).
    let peak = max(max(radiance.r, radiance.g), radiance.b);
    radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
    // Bevy already adds the sky of its environment map: only what covers it.
    if params.counts.z == 1u && !hit_something {
        radiance = vec3(0.0);
    }
    // The distance also says whether the ray hit something: less than the maximum.
    distance = select(params.values.z, min(distance, 0.999 * params.values.z), hit_something);
    textureStore(rays_out, vec2<i32>(id.xy), vec4(radiance, distance));
}

// Weight of a ray traced at `traced` for the pixel at `p` with normal `n`:
// rays of another surface (off the plane of the pixel, or facing elsewhere)
// do not count, and farther ones count less.
@if(PASS_RESOLVE)
fn ray_weight(pixel: vec2<i32>, traced: vec2<i32>, p: vec3<f32>, n: vec3<f32>, linear_depth: f32) -> f32 {
    let depth = textureLoad(depth_buffer, traced, 0);
    if depth <= 0.0 {
        return 0.0;
    }
    let q = world_position(traced, depth);
    let nq = gbuffer_normal(textureLoad(gbuffer, traced, 0));
    let d = vec2<f32>(traced - pixel);
    let spatial = exp2(-dot(d, d) / 4.5);
    let plane = dot(n, q - p) / linear_depth;
    let facing = pow(saturate(dot(n, nq)), 8.0);
    return spatial * facing * exp2(-PLANE_WEIGHT * plane * plane);
}

@if(PASS_RESOLVE)
@compute @workgroup_size(8, 8, 1)
fn resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if any(id.xy >= size) {
        return;
    }
    let pixel = vec2<i32>(id.xy);
    let depth = textureLoad(depth_buffer, pixel, 0);
    let g = textureLoad(gbuffer, pixel, 0);
    let roughness = unpack4x8unorm(g.x).a;
    if depth <= 0.0 || roughness >= params.values.w {
        textureStore(history_out, pixel, vec4(0.0));
        textureStore(frames_out, pixel, vec4(0.0));
        return;
    }
    let linear_depth = view.clip_from_view[3][2] / depth;
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(g);
    // Reconstruction: the valid rays of the nearby 2×2 blocks on the same
    // surface (R08-16, simplified). Also their mean and spread, for the clamp.
    let half = vec2<i32>(textureDimensions(rays_in));
    let center = pixel / 2;
    let offset = vec2<i32>(traced_offset(params.counts.x));
    var sum = vec3(0.0);
    var sum_sq = vec3(0.0);
    var hit_sum = 0.0;
    var covered_sum = 0.0;
    var weight = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let t = clamp(center + vec2(x, y), vec2(0), half - 1);
            let ray = textureLoad(rays_in, t, 0);
            if ray.a < 0.0 {
                continue;
            }
            let traced = min(t * 2 + offset, vec2<i32>(size) - 1);
            let w = ray_weight(pixel, traced, p, n, linear_depth) + 1e-5;
            sum += ray.rgb * w;
            sum_sq += ray.rgb * ray.rgb * w;
            hit_sum += ray.a * w;
            covered_sum += select(0.0, w, ray.a < 0.9995 * params.values.z);
            weight += w;
        }
    }
    let current = select(vec3(0.0), sum / weight, weight > 0.0);
    let hit = select(params.values.z, hit_sum / weight, weight > 0.0);
    let covered = select(0.0, covered_sum / weight, weight > 0.0);
    let spread = sqrt(max(select(vec3(0.0), sum_sq / weight, weight > 0.0) - current * current, vec3(0.0)));

    // Temporal accumulation with reprojection (R08-19): bilinear history,
    // skipping texels of another surface; the new frame weighs 1 / frames.
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let motion = textureLoad(motion_vectors, pixel, 0).xy;
    let previous_uv = uv - motion;
    var history = vec3(0.0);
    var history_frames = 0.0;
    var history_hit = 0.0;
    var history_covered = 0.0;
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
            let w = select(1.0 - frac.x, frac.x, o.x == 1) * select(1.0 - frac.y, frac.y, o.y == 1);
            history += texel.rgb * w;
            let accumulated = textureLoad(frames_in, t, 0);
            history_frames += accumulated.r * w;
            history_hit += accumulated.g * w;
            history_covered += accumulated.b * w;
            total += w;
        }
    }
    var result = current;
    var frames = 1.0;
    var result_hit = hit;
    var result_covered = covered;
    if total > 0.05 && weight > 0.0 {
        history /= total;
        history_hit /= total;
        history_covered /= total;
        // Keep the history within the spread of this frame's rays: loose on a
        // still view (steady, but a light that moves is followed), tight while
        // the view moves, since the surface motion vectors do not follow a
        // reflection.
        let moved = length(motion * vec2<f32>(size));
        let k = 2.0 + 2.0 * (1.0 - saturate(moved * 2.0));
        history = clamp(history, current - k * spread, current + k * spread);
        // The share of hits follows the same rule: its rays are 0 or 1.
        let covered_spread = k * sqrt(max(covered * (1.0 - covered), 0.0));
        history_covered = clamp(history_covered, covered - covered_spread, covered + covered_spread);
        frames = min(history_frames / total + 1.0, max(params.temporal.x, 1.0));
        result = mix(history, current, 1.0 / frames);
        result_hit = mix(history_hit, hit, 1.0 / frames);
        result_covered = mix(history_covered, covered, 1.0 / frames);
    }
    textureStore(history_out, pixel, vec4(result, linear_depth));
    textureStore(frames_out, pixel, vec4(frames, result_hit, result_covered, 0.0));
}

// Spatial filter along `axis` (R08-20, simplified). The footprint is the
// width on screen of the specular lobe: the lobe opens by an angle of about
// roughness² (the GGX alpha), and one pixel further along `axis` turns the
// reflected direction by twice the change of the normal (curvature) plus the
// angle of the pixel itself as seen from the hit, (depth + hit) / (hit · focal).
// So a flat mirror blurs distant reflections and keeps contacts sharp, and a
// convex surface, which shrinks what it reflects, is blurred little. A short
// history (motion, disocclusion) widens the footprint up to twice. Neighbours
// count only on the same surface (plane, normal) and with a similar roughness.
// The result has the light of the hits and, in the alpha, their share.
@if(PASS_DENOISE)
fn denoise_input(pixel: vec2<i32>, axis: vec2<i32>) -> vec4<f32> {
    let texel = textureLoad(denoise_in, pixel, 0);
    // The first pass reads the history, whose alpha is the depth.
    if axis.x == 1 {
        return vec4(texel.rgb, textureLoad(frames_now, pixel, 0).b);
    }
    return texel;
}

@if(PASS_DENOISE)
fn denoise(id: vec2<u32>, axis: vec2<i32>) {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if any(id >= size) {
        return;
    }
    let pixel = vec2<i32>(id);
    let center = denoise_input(pixel, axis);
    let depth = textureLoad(depth_buffer, pixel, 0);
    let g = textureLoad(gbuffer, pixel, 0);
    let roughness = unpack4x8unorm(g.x).a;
    if depth <= 0.0 || roughness >= params.values.w || params.temporal.y <= 0.0 {
        textureStore(denoise_out, pixel, center);
        return;
    }
    let linear_depth = view.clip_from_view[3][2] / depth;
    let accumulated = textureLoad(frames_now, pixel, 0);
    let n = gbuffer_normal(g);
    let alpha = roughness * roughness;
    let focal = abs(view.clip_from_view[1][1]) * f32(size.y) * 0.5;
    let hit = max(accumulated.g, 0.01);
    let before = clamp(pixel - axis, vec2(0), vec2<i32>(size) - 1);
    let after = clamp(pixel + axis, vec2(0), vec2<i32>(size) - 1);
    let curvature = length(
        gbuffer_normal(textureLoad(gbuffer, after, 0)) - gbuffer_normal(textureLoad(gbuffer, before, 0)),
    ) * 0.5;
    let turn_per_pixel = 2.0 * curvature + (linear_depth + hit) / (hit * focal);
    let radius = min(
        params.temporal.y * alpha / turn_per_pixel * (1.0 + 1.0 / max(accumulated.r, 1.0)),
        DENOISE_MAX_RADIUS,
    );
    if radius < 0.5 {
        textureStore(denoise_out, pixel, center);
        return;
    }
    let p = world_position(pixel, depth);
    let step = radius / f32(DENOISE_TAPS);
    var sum = center;
    var total = 1.0;
    for (var i = -DENOISE_TAPS; i <= DENOISE_TAPS; i++) {
        if i == 0 {
            continue;
        }
        let t = pixel + axis * i32(round(f32(i) * step));
        if any(t < vec2(0)) || any(t >= vec2<i32>(size)) || all(t == pixel) {
            continue;
        }
        let t_depth = textureLoad(depth_buffer, t, 0);
        let t_g = textureLoad(gbuffer, t, 0);
        let t_roughness = unpack4x8unorm(t_g.x).a;
        if t_depth <= 0.0 || t_roughness >= params.values.w {
            continue;
        }
        let q = world_position(t, t_depth);
        let plane = dot(n, q - p) / linear_depth;
        let facing = pow(saturate(dot(n, gbuffer_normal(t_g))), 8.0);
        let similar = exp2(-16.0 * abs(t_roughness - roughness));
        let w = exp2(-f32(i * i) / 8.0) * facing * similar * exp2(-PLANE_WEIGHT * plane * plane);
        sum += denoise_input(t, axis) * w;
        total += w;
    }
    textureStore(denoise_out, pixel, sum / total);
}

@if(PASS_DENOISE)
@compute @workgroup_size(8, 8, 1)
fn denoise_horizontal(@builtin(global_invocation_id) id: vec3<u32>) {
    denoise(id.xy, vec2(1, 0));
}

@if(PASS_DENOISE)
@compute @workgroup_size(8, 8, 1)
fn denoise_vertical(@builtin(global_invocation_id) id: vec3<u32>) {
    denoise(id.xy, vec2(0, 1));
}
