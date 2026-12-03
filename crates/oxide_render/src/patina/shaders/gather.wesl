// Final gather a screen probe (cap. 07), versione semplificata: un probe per
// tile di 16×16 pixel, 8×8 raggi per probe, SH L1 per l'irradianza,
// interpolazione per pixel con pesi di piano e accumulo temporale.

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, MeshSdfHit, trace_global_sdf, shade_global_hit, shade_mesh_hit, global_voxel_size,
    cull_slice, cull_cell, cull_objects,
};
import package::patina::shaders::radiance_cache_lookup::{
    radiance_cache_level, radiance_cache_min_distance, sample_radiance_cache, sample_radiance_cache_irradiance,
};
import package::patina::shaders::radiance_cache_common::rc_square_to_sphere;
@if(HARDWARE_RT)
import package::patina::shaders::hardware_rt::{hw_trace, hw_shade};

struct GatherParams {
    // x, y: probe per asse; z: frame; w: ray tracing hardware (0 no, 1 sì,
    // 2 solo la metà destra dello schermo, per `rt_compare`).
    size: vec4<u32>,
    // x: pre-esposizione; y: distanza delle mesh SDF; z: distanza massima; w: peso del frame nuovo.
    values: vec4<f32>,
    // Radianza del cielo (lineare).
    // w: radianza massima di un raggio (non pre-esposta).
    sky: vec4<f32>,
};

struct Probe {
    // xyz: posizione; w: profondità lineare (≤ 0: probe non valido).
    position: vec4<f32>,
    // xyz: normale; w: pixel del probe (x + y · 65536).
    normal: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: GatherParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var gbuffer: texture_2d<u32>;
@group(0) @binding(4) var motion_vectors: texture_2d<f32>;
@group(0) @binding(5) var<storage, read_write> probes: array<Probe>;
// Per probe tre vec4: SH L1 di r, g, b (L00, L1-1, L10, L11).
@group(0) @binding(6) var<storage, read_write> probe_sh: array<vec4<f32>>;
@group(0) @binding(7) var probe_radiance: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var history_in: texture_2d<f32>;
@group(0) @binding(9) var history_out: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;
const TILE: u32 = 16u;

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

// Jitter del probe dentro la tile: comune a tutte le tile, cambia ogni frame (R07-01).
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
    let n = gbuffer_normal(vec2<i32>(pixel));
    let linear_depth = view.clip_from_view[3][2] / depth;
    probes[index] = Probe(vec4(p, linear_depth), vec4(n, bitcast<f32>(pixel.x + pixel.y * 65536u)));
}

// Radianza lungo un raggio del probe (R07-07): mesh SDF del suo froxel fino alla
// distanza delle mesh, poi global SDF, poi radiance cache, poi cielo. Luce
// dalla surface cache.
fn trace_radiance(probe: Probe, dir: vec3<f32>) -> vec3<f32> {
    let packed = bitcast<u32>(probe.normal.w);
    let pixel = vec2(packed & 0xFFFFu, packed >> 16u);
    let origin = probe.position.xyz + probe.normal.xyz * 0.05;
    // Con la radiance cache il raggio si ferma a circa due celle (§2.4):
    // il resto lo copre la cache. Stessa clipmap scelta dalla marcatura.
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
        return shade_mesh_hit(best.object, origin + dir * best.t, best.normal).rgb;
    }
    // Senza mesh SDF (Medium) il global SDF parte a due voxel della clipmap più
    // fine: più vicino colpirebbe la superficie da cui parte il raggio.
    let global_start = max(mesh_distance - 0.1, 2.0 * global_voxel_size(0u));
    let global = trace_global_sdf(origin, dir, global_start, max_distance);
    if global.hit {
        let shaded = shade_global_hit(global.clipmap, origin + dir * global.t, global.normal);
        return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
    }
    if level >= 0 {
        let cached = sample_radiance_cache(level, probe.position.xyz, dir);
        if cached.w > 0.0 {
            return cached.rgb;
        }
        // Probe ancora vuoti: il raggio continua fino in fondo.
        let far = trace_global_sdf(origin, dir, max_distance, params.values.z);
        if far.hit {
            let shaded = shade_global_hit(far.clipmap, origin + dir * far.t, far.normal);
            return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
        }
    }
    return params.sky.rgb * params.values.x;
}

// Lo stesso raggio contro la TLAS (F7): hit hardware fino alla consegna alla
// radiance cache, poi la cache, poi il resto del raggio.
@if(HARDWARE_RT)
fn trace_radiance_hw(probe_position: vec3<f32>, origin: vec3<f32>, dir: vec3<f32>, level: i32, max_distance: f32) -> vec3<f32> {
    let near = hw_trace(origin, dir, 0.0, max_distance);
    if near.hit {
        let shaded = hw_shade(near);
        return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
    }
    if level >= 0 {
        let cached = sample_radiance_cache(level, probe_position, dir);
        if cached.w > 0.0 {
            return cached.rgb;
        }
        let far = hw_trace(origin, dir, max_distance, params.values.z);
        if far.hit {
            let shaded = hw_shade(far);
            return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
        }
    }
    return params.sky.rgb * params.values.x;
}

var<workgroup> sh_r: array<vec4<f32>, 64>;
var<workgroup> sh_g: array<vec4<f32>, 64>;
var<workgroup> sh_b: array<vec4<f32>, 64>;

@compute @workgroup_size(8, 8, 1)
fn trace(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = group.y * params.size.x + group.x;
    let thread = local.y * 8u + local.x;
    let probe = probes[index];
    var radiance = vec3(0.0);
    var dir = vec3(0.0, 1.0, 0.0);
    if probe.position.w > 0.0 {
        // 64 direzioni su un ottaedro equi-area, con un jitter per probe e frame (R07-05);
        // quelle sotto la superficie si riflettono nell'emisfero della normale.
        let j = hash(index * 9781u + params.size.z * 6271u);
        let jitter = vec2(f32(j & 0xFFFFu), f32(j >> 16u)) / 65536.0;
        dir = rc_square_to_sphere((vec2<f32>(local.xy) + jitter) / 8.0);
        let n = probe.normal.xyz;
        let below = dot(dir, n);
        if below < 0.0 {
            dir = dir - 2.0 * below * n;
        }
        radiance = trace_radiance(probe, dir);
        // Limite d'intensità dei raggi prima dell'accumulo (R07-09).
        let peak = max(max(radiance.r, radiance.g), radiance.b);
        radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
    }
    textureStore(probe_radiance, vec2<i32>(group.xy * 8u + local.xy), vec4(radiance, 1.0));
    // Proiezione su SH L1: campioni uniformi sull'emisfero, peso 2π/64.
    let weight = 2.0 * PI / 64.0;
    let basis = vec4(0.282095, 0.488603 * dir.y, 0.488603 * dir.z, 0.488603 * dir.x) * weight;
    sh_r[thread] = basis * radiance.r;
    sh_g[thread] = basis * radiance.g;
    sh_b[thread] = basis * radiance.b;
    workgroupBarrier();
    if thread == 0u {
        var r = vec4(0.0);
        var g = vec4(0.0);
        var b = vec4(0.0);
        for (var i = 0u; i < 64u; i++) {
            r += sh_r[i];
            g += sh_g[i];
            b += sh_b[i];
        }
        probe_sh[index * 3u] = r;
        probe_sh[index * 3u + 1u] = g;
        probe_sh[index * 3u + 2u] = b;
    }
}

// Irradianza da SH L1 per una normale (convoluzione col coseno: π e 2π/3).
fn sh_irradiance(probe: u32, n: vec3<f32>) -> vec3<f32> {
    let basis = vec4(0.282095 * PI, 0.488603 * n.y * 2.0 * PI / 3.0, 0.488603 * n.z * 2.0 * PI / 3.0, 0.488603 * n.x * 2.0 * PI / 3.0);
    let e = vec3(dot(probe_sh[probe * 3u], basis), dot(probe_sh[probe * 3u + 1u], basis), dot(probe_sh[probe * 3u + 2u], basis));
    return max(e, vec3(0.0));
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
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(pixel);
    let linear_depth = view.clip_from_view[3][2] / depth;

    // I quattro probe attorno al pixel: bilineare × peso di piano (R07-04).
    let f = (vec2<f32>(id.xy) + 0.5) / f32(TILE) - 0.5;
    let base = vec2<i32>(floor(f));
    let frac = f - floor(f);
    var irradiance = vec3(0.0);
    var total = 0.0;
    var fallback = vec3(0.0);
    var fallback_weight = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let o = vec2<i32>(i32(k & 1u), i32(k >> 1u));
        let t = clamp(base + o, vec2(0), vec2<i32>(params.size.xy) - 1);
        let index = u32(t.y) * params.size.x + u32(t.x);
        let probe = probes[index];
        if probe.position.w <= 0.0 {
            continue;
        }
        let bilinear = select(1.0 - frac.x, frac.x, o.x == 1) * select(1.0 - frac.y, frac.y, o.y == 1) + 1e-4;
        let plane_distance = abs(dot(probe.position.xyz - p, n));
        let plane = exp2(-10000.0 * (plane_distance / linear_depth) * (plane_distance / linear_depth));
        let e = sh_irradiance(index, n);
        irradiance += e * bilinear * plane;
        total += bilinear * plane;
        fallback += e * bilinear;
        fallback_weight += bilinear;
    }
    if total > 1e-3 {
        irradiance /= total;
    } else if fallback_weight > 0.0 {
        irradiance = fallback / fallback_weight;
    }

    accumulate(id.xy, size, irradiance, linear_depth);
}

// Accumulo temporale con riproiezione dai motion vector (R07-16), rifiutando
// la storia quando la profondità non torna (disocclusione).
fn accumulate(id: vec2<u32>, size: vec2<u32>, irradiance: vec3<f32>, linear_depth: f32) {
    let pixel = vec2<i32>(id);
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let previous_uv = uv - textureLoad(motion_vectors, pixel, 0).xy;
    var result = irradiance;
    if all(previous_uv >= vec2(0.0)) && all(previous_uv < vec2(1.0)) {
        let history = textureLoad(history_in, vec2<i32>(previous_uv * vec2<f32>(size)), 0);
        if history.a > 0.0 && abs(history.a - linear_depth) < 0.1 * linear_depth {
            result = mix(history.rgb, irradiance, params.values.w);
        }
    }
    textureStore(history_out, pixel, vec4(result, linear_depth));
}

// Gather a irradiance field (qualità Low, R09-18…21): niente raggi per pixel o
// per screen probe, l'irradianza viene dai probe della radiance cache.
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
        return;
    }
    let p = world_position(pixel, depth);
    let n = gbuffer_normal(pixel);
    let linear_depth = view.clip_from_view[3][2] / depth;
    var irradiance = vec3(0.0);
    let level = radiance_cache_level(p);
    if level >= 0 {
        let field = sample_radiance_cache_irradiance(level, p + n * 0.05, n);
        if field.w > 0.0 {
            irradiance = field.rgb;
        }
    }
    accumulate(id.xy, size, irradiance, linear_depth);
}
