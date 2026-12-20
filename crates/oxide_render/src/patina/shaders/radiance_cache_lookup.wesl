// Radiance cache lookup (ch. 06 §2.4), for the consumers: group 4.

import package::patina::shaders::radiance_cache_common::{
    CacheParams, ProbeRecord, RC_CLIPMAPS, RC_GRID, RC_RES, RC_FINAL_RES, RC_EMPTY, RC_USED,
    RC_FLAG_ENABLED, RC_SH_STRIDE, RC_PI, RC_SQRT3, rc_grid_position, rc_fade, rc_texel_index, rc_probe_center, rc_probe_t_min,
    rc_atlas_origin, rc_sphere_to_square,
};

@group(4) @binding(0) var<uniform> rc_params: CacheParams;
@group(4) @binding(1) var<storage, read> rc_indirection: array<u32>;
@group(4) @binding(2) var<storage, read> rc_records: array<ProbeRecord>;
@group(4) @binding(3) var rc_atlas: texture_2d<f32>;
@group(4) @binding(4) var rc_sampler: sampler;
// Irradiance SH and validity per probe (only the irradiance field instance writes them).
@group(4) @binding(5) var<storage, read> rc_probe_sh: array<vec4<f32>>;

// The finest clipmap that covers the point (same choice as the marking, without
// dither), or -1 if the cache is off or the point is outside.
fn radiance_cache_level(p: vec3<f32>) -> i32 {
    if (rc_params.info.z & RC_FLAG_ENABLED) == 0u {
        return -1;
    }
    for (var level = 0u; level < RC_CLIPMAPS; level++) {
        if rc_fade(rc_grid_position(rc_params.clipmaps[level], p)) > 0.0 {
            return i32(level);
        }
    }
    return -1;
}

// The handoff (§2.4): the consumer traces up to here, the rest belongs
// to the cache. `ProbeTMin + √3 · cell`.
fn radiance_cache_min_distance(level: i32) -> f32 {
    let cell = rc_params.clipmaps[u32(level)].w;
    return rc_probe_t_min(cell) + RC_SQRT3 * cell;
}

// The index of the probe in a cell, or RC_EMPTY if it is missing or was never traced.
fn radiance_cache_probe(coord: vec3<u32>, level: u32) -> u32 {
    let value = rc_indirection[rc_texel_index(coord, level)];
    if value >= RC_USED {
        return RC_EMPTY;
    }
    let probe = value & 0xFFFFu;
    if rc_records[probe].last_traced == 0u {
        return RC_EMPTY;
    }
    return probe;
}

// Radiance of a probe in a direction, from the final atlas with the border.
// `a`: how much of the sky the probe sees that way (1 = open).
fn radiance_cache_probe_radiance(probe: u32, dir: vec3<f32>) -> vec4<f32> {
    let uv = rc_sphere_to_square(dir);
    let texel = vec2<f32>(rc_atlas_origin(probe, RC_FINAL_RES)) + 1.0 + uv * f32(RC_RES);
    let size = vec2<f32>(textureDimensions(rc_atlas));
    return textureSampleLevel(rc_atlas, rc_sampler, texel / size, 0.0);
}

// What the cache knows along a ray.
struct CacheSample {
    // Pre-exposed radiance.
    radiance: vec3<f32>,
    // Sum of the trilinear weights of the probes present (1 = all eight, 0 = none).
    weight: f32,
    // How much of the sky is open along the ray (1 = all of it).
    sky: f32,
}

// Pre-exposed radiance along a ray starting at `p` (§2.4): eight trilinear
// probes, each with parallax correction on a sphere of radius
// 1.5 · TMin. Missing probes do not count and the weights are renormalized.
// `w` = sum of the trilinear weights of the probes present (1 = all eight).
fn sample_radiance_cache(level: i32, p: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    let s = sample_radiance_cache_sky(level, p, dir);
    return vec4(s.radiance, s.weight);
}

// `sample_radiance_cache`, with the open sky along the ray.
fn sample_radiance_cache_sky(level: i32, p: vec3<f32>, dir: vec3<f32>) -> CacheSample {
    let clipmap = rc_params.clipmaps[u32(level)];
    let coord = rc_grid_position(clipmap, p) - 0.5;
    let base = vec3<i32>(floor(coord));
    let f = coord - floor(coord);
    let radius = 1.5 * rc_probe_t_min(clipmap.w);
    var radiance = vec4(0.0);
    var total = 0.0;
    for (var k = 0u; k < 8u; k++) {
        let o = vec3<i32>(i32(k & 1u), i32((k >> 1u) & 1u), i32(k >> 2u));
        let t = base + o;
        if any(t < vec3(0)) || any(t >= vec3(i32(RC_GRID))) {
            continue;
        }
        let probe = radiance_cache_probe(vec3<u32>(t), u32(level));
        if probe == RC_EMPTY {
            continue;
        }
        let w3 = select(1.0 - f, f, o == vec3(1));
        let weight = w3.x * w3.y * w3.z;
        if weight <= 0.0 {
            continue;
        }
        let center = rc_probe_center(clipmap, vec3<u32>(t));
        let oc = p - center;
        let b = dot(oc, dir);
        let c = dot(oc, oc) - radius * radius;
        let s = -b + sqrt(max(b * b - c, 0.0));
        let reprojected = normalize(oc + dir * s);
        radiance += radiance_cache_probe_radiance(probe, reprojected) * weight;
        total += weight;
    }
    if total > 0.0 {
        radiance /= total;
    }
    return CacheSample(radiance.rgb, total, radiance.a);
}

// Irradiance for a normal from the eight probes around the point (irradiance
// field gather, R09-18…21): trilinear weights × back-face weight
// (squared wrap, like DDGI probes), invalid probes excluded, weights
// renormalized. `w` = sum of the weights used (0 = no probe).
fn sample_radiance_cache_irradiance(level: i32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let clipmap = rc_params.clipmaps[u32(level)];
    let coord = rc_grid_position(clipmap, p) - 0.5;
    let base = vec3<i32>(floor(coord));
    let f = coord - floor(coord);
    // Cosine convolution of the SH L1: π and 2π/3.
    let cosine = vec4(0.282095 * RC_PI, vec3(0.488603 * 2.0 * RC_PI / 3.0) * vec3(n.y, n.z, n.x));
    var irradiance = vec3(0.0);
    var total = 0.0;
    for (var k = 0u; k < 8u; k++) {
        let o = vec3<i32>(i32(k & 1u), i32((k >> 1u) & 1u), i32(k >> 2u));
        let t = base + o;
        if any(t < vec3(0)) || any(t >= vec3(i32(RC_GRID))) {
            continue;
        }
        let probe = radiance_cache_probe(vec3<u32>(t), u32(level));
        if probe == RC_EMPTY {
            continue;
        }
        let sh = probe * RC_SH_STRIDE;
        if rc_probe_sh[sh + 3u].x <= 0.0 {
            continue;
        }
        let w3 = select(1.0 - f, f, o == vec3(1));
        let to_probe = normalize(rc_probe_center(clipmap, vec3<u32>(t)) - p);
        let wrap = dot(to_probe, n) * 0.5 + 0.5;
        let weight = w3.x * w3.y * w3.z * (wrap * wrap + 0.05);
        if weight <= 0.0 {
            continue;
        }
        let e = vec3(dot(rc_probe_sh[sh], cosine), dot(rc_probe_sh[sh + 1u], cosine), dot(rc_probe_sh[sh + 2u], cosine));
        irradiance += max(e, vec3(0.0)) * weight;
        total += weight;
    }
    if total > 0.0 {
        irradiance /= total;
    }
    return vec4(irradiance, total);
}
