// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// How much the light of each pixel changed since the frame before, for reasons that are not
// its motion, averaged over 2, 4 and 8 pixels (`ffx_fsr3upscaler_shading_change_pyramid.h`);
// and the far depth averaged over 2 (`ffx_fsr3upscaler_luma_pyramid.h`).

import package::fsr::common::{
    clamp_pixel, exposure, fsr, min_over_max, mip_size, on_screen, uv_inside, EPSILON, FP16_MAX, FP16_MIN, FP32_MIN,
};

@group(0) @binding(3) var luma: texture_2d<f32>;
@group(0) @binding(4) var previous_luma: texture_2d<f32>;
@group(0) @binding(5) var dilated_motion: texture_2d<f32>;
@group(0) @binding(6) var farthest_depth: texture_2d<f32>;
@group(0) @binding(7) var change_2_out: texture_storage_2d<rg16float, write>;
@group(0) @binding(8) var change_4_out: texture_storage_2d<rg16float, write>;
@group(0) @binding(9) var change_8_out: texture_storage_2d<rg16float, write>;
@group(0) @binding(10) var farthest_half_out: texture_storage_2d<r16float, write>;

const CROSS: array<vec2<i32>, 5> = array(vec2(0, 0), vec2(-1, 0), vec2(1, 0), vec2(0, -1), vec2(0, 1));

alias Five = array<f32, 5>;

/// The comparisons that sort five numbers.
const SWAPS: array<vec2<u32>, 9> =
    array(vec2(0u, 3u), vec2(1u, 4u), vec2(0u, 2u), vec2(1u, 3u), vec2(0u, 1u), vec2(2u, 4u), vec2(1u, 2u), vec2(3u, 4u), vec2(2u, 3u));

fn sorted(unsorted: Five) -> Five {
    var swaps = SWAPS;
    var s = unsorted;
    for (var i = 0u; i < 9u; i++) {
        let pair = swaps[i];
        let smaller = min(s[pair.x], s[pair.y]);
        s[pair.y] = max(s[pair.x], s[pair.y]);
        s[pair.x] = smaller;
    }
    return s;
}

/// The least difference between a light of one set and a light of the other, as a share of
/// the larger, with its sign: 0 when two are the same.
fn least_difference(now_set: Five, before_set: Five) -> f32 {
    var now = sorted(now_set);
    var before = sorted(before_set);
    if min(now[4], before[4]) <= FP32_MIN {
        return 0.0;
    }
    var least = FP16_MAX;
    var a = 0u;
    var b = 0u;
    for (var i = 0u; i < 5u; i++) {
        let difference = now[a] - before[b];
        if abs(difference) <= FP16_MIN {
            return 0.0;
        }
        let share = sign(difference) * (1.0 - min_over_max(now[a], before[b], 0.0));
        least = select(least, share, abs(share) < abs(least));
        a += u32(now[a] < before[b]);
        if a == 5u {
            break;
        }
        b += u32(now[a] >= before[b]);
        if b == 5u {
            break;
        }
    }
    return select(0.0, least, least < FP16_MAX - 1.0);
}

/// What changed in the light of a pixel drawn.
fn change_at(pixel: vec2<i32>) -> f32 {
    let size = vec2<f32>(fsr.render_size);
    let previous_size = vec2<f32>(fsr.previous_render_size);
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let before_uv = uv + fsr.previous_jitter / previous_size + textureLoad(dilated_motion, pixel, 0).xy;
    if fsr.reset == 1u || !uv_inside(before_uv) {
        return 0.0;
    }
    let now_base = vec2<i32>(floor((uv + fsr.jitter / size) * size));
    let before_base = vec2<i32>(floor(before_uv * previous_size));
    let light = exposure();
    var cross = CROSS;
    var now: Five;
    var before: Five;
    for (var i = 0u; i < 5u; i++) {
        let now_luma = textureLoad(luma, clamp_pixel(now_base + cross[i], fsr.render_size), 0).x;
        let before_luma = textureLoad(previous_luma, clamp_pixel(before_base + cross[i], fsr.previous_render_size), 0).x;
        now[i] = max(now_luma * light, EPSILON);
        before[i] = max(before_luma * fsr.exposure_change * light, EPSILON);
    }
    return least_difference(now, before);
}

var<workgroup> halves: array<array<vec2<f32>, 8>, 8>;
var<workgroup> quarters: array<array<vec2<f32>, 4>, 4>;

/// A group covers 16 by 16 pixels drawn. The original goes on to a single pixel, for an
/// exposure of its own and for levels that nothing reads.
@compute @workgroup_size(8, 8, 1)
fn main(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let half_pixel = vec2<i32>(group.xy * 8u + local.xy);
    var change = vec2(0.0);
    var farthest = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let pixel = clamp_pixel(half_pixel * 2 + vec2<i32>(vec2(i >> 1u, i & 1u)), fsr.render_size);
        let here = change_at(pixel);
        change += vec2(here, sign(here)) * 0.25;
        farthest += textureLoad(farthest_depth, pixel, 0).x * 0.25;
    }
    if on_screen(half_pixel, mip_size(1u)) {
        textureStore(change_2_out, half_pixel, vec4(change, 0.0, 0.0));
        textureStore(farthest_half_out, half_pixel, vec4(farthest, 0.0, 0.0, 0.0));
    }
    halves[local.y][local.x] = change;
    workgroupBarrier();

    if all(local.xy < vec2(4u)) {
        let corner = local.xy * 2u;
        change = (halves[corner.y][corner.x] + halves[corner.y][corner.x + 1u] + halves[corner.y + 1u][corner.x] + halves[corner.y + 1u][corner.x + 1u]) * 0.25;
        let pixel = vec2<i32>(group.xy * 4u + local.xy);
        if on_screen(pixel, mip_size(2u)) {
            textureStore(change_4_out, pixel, vec4(change, 0.0, 0.0));
        }
        quarters[local.y][local.x] = change;
    }
    workgroupBarrier();

    if all(local.xy < vec2(2u)) {
        let corner = local.xy * 2u;
        change = (quarters[corner.y][corner.x] + quarters[corner.y][corner.x + 1u] + quarters[corner.y + 1u][corner.x] + quarters[corner.y + 1u][corner.x + 1u]) * 0.25;
        let pixel = vec2<i32>(group.xy * 2u + local.xy);
        if on_screen(pixel, mip_size(3u)) {
            textureStore(change_8_out, pixel, vec4(change, 0.0, 0.0));
        }
    }
}
