// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// For each pixel drawn, how much its history can be believed: whether it was hidden in the
// frame before, whether its light changed, whether something see-through is on it, and how
// many frames it has. Thin features get a lock, which keeps their history for some frames
// (`ffx_fsr3upscaler_prepare_reactivity.h`).

import package::fsr::common::{
    bilinear, bilinear_offset, clamp_pixel, clamp_uv, exposure, fsr, linear_clamp, min_over_max, mip_size, motion_threshold,
    on_screen, uv_inside, velocity_4k, view_depth, ACCUMULATION, BILINEAR_THRESHOLD, DISOCCLUSION, FP16_MAX, FP32_MAX, FP32_MIN,
    REACTIVE, SHADING_CHANGE,
};

@group(0) @binding(3) var dilated_motion: texture_2d<f32>;
@group(0) @binding(4) var dilated_depth: texture_2d<f32>;
@group(0) @binding(5) var reactive_mask: texture_2d<f32>;
@group(0) @binding(6) var previous_accumulation: texture_2d<f32>;
@group(0) @binding(7) var shading_change: texture_2d<f32>;
@group(0) @binding(8) var luma: texture_2d<f32>;
@group(0) @binding(9) var dilated_reactive_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(10) var accumulation_out: texture_storage_2d<r8unorm, write>;
@group(0) @binding(11) var<storage, read> reconstructed_depth: array<u32>;
/// A byte for each pixel of the window, four in a word: the strength of its new lock.
@group(0) @binding(12) var<storage, read_write> locks: array<atomic<u32>>;

/// How many frames a history is made of, in parts: three more of it and it is whole.
const ADDED_PER_FRAME: f32 = 1.0 / 3.0;
/// What was hidden starts again from before nothing.
const DISOCCLUDED: f32 = -1.0 / 3.0;
/// How far apart two depths must be to be of two surfaces, by their distance and by the size
/// of the picture.
const DEPTH_SEPARATION: f32 = 1.37e-05;

/// 1 where the frame before showed something nearer at the place where this pixel was.
fn disocclusion_at(uv: vec2<f32>, motion: vec2<f32>, metres: f32) -> f32 {
    let threshold = motion_threshold(min(metres, FP16_MAX));
    let moved = select(vec2(0.0), motion, velocity_4k(motion) > threshold);
    let at = bilinear(uv + moved, fsr.render_size);
    let half_diagonal = length(vec2<f32>(fsr.render_size) * 0.5);
    var hidden = 0.0;
    var weights = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let weight = at.weights[i];
        if weight <= BILINEAR_THRESHOLD {
            continue;
        }
        let place = clamp_pixel(at.base + bilinear_offset(i), fsr.render_size);
        let before = view_depth(bitcast<f32>(reconstructed_depth[place.y * fsr.render_size.x + place.x]));
        let behind = metres - before;
        // The same surface, or in front of it, on one of the four: it was seen.
        if behind <= FP32_MIN {
            return 0.0;
        }
        let needed = DEPTH_SEPARATION * half_diagonal * max(metres, before);
        hidden += saturate(needed / behind) * weight;
        weights += weight;
    }
    return select(0.0, saturate(1.0 - hidden / weights), weights > 0.0);
}

/// How much what was at the place this pixel comes from moved in another way.
fn motion_divergence(uv: vec2<f32>, motion: vec2<f32>, depth: f32) -> f32 {
    let velocity = velocity_4k(motion);
    if velocity == 0.0 {
        return 0.0;
    }
    let there = vec2<i32>((uv + motion) * vec2<f32>(fsr.render_size));
    var other_depth = 0.0;
    var other_motion = vec2(0.0);
    if on_screen(there, fsr.render_size) {
        other_depth = textureLoad(dilated_depth, there, 0).x;
        other_motion = textureLoad(dilated_motion, there, 0).xy;
    }
    let as_far = min_over_max(view_depth(other_depth), view_depth(depth), 0.0);
    return (1.0 - saturate(velocity_4k(other_motion) / velocity)) * as_far * saturate(velocity / 10.0);
}

/// The largest of the mask around a pixel. The original has a second mask, for what should
/// lose its locks without losing its history: nothing here makes one.
fn reactive_around(pixel: vec2<i32>) -> f32 {
    if fsr.reactive_scale == 0.0 {
        return 0.0;
    }
    var most = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            most = max(most, textureLoad(reactive_mask, clamp_pixel(pixel + vec2(x, y), fsr.render_size), 0).x);
        }
    }
    return most;
}

/// 1 2 3
/// 4 0 5
/// 6 7 8
const AROUND: array<vec2<i32>, 9> = array(
    vec2(0, 0), vec2(-1, -1), vec2(0, -1), vec2(1, -1), vec2(-1, 0), vec2(1, 0), vec2(-1, 1), vec2(0, 1), vec2(1, 1),
);

/// How much a pixel stands out as something thin: brighter or darker than all that is not
/// like it, with no square of four alike around it.
fn thin_feature(pixel: vec2<i32>) -> f32 {
    var around = AROUND;
    var lights: array<f32, 9>;
    var darkest = FP32_MAX;
    var brightest = FP32_MIN;
    let light = exposure();
    for (var i = 0u; i < 9u; i++) {
        lights[i] = textureLoad(luma, clamp_pixel(pixel + around[i], fsr.render_size), 0).x * light;
        darkest = min(darkest, lights[i]);
        brightest = max(brightest, lights[i]);
    }
    if darkest >= brightest {
        return 0.0;
    }
    var unlike_darkest = FP32_MAX;
    var unlike_brightest = 0.0;
    var alike = 1u;
    for (var i = 1u; i < 9u; i++) {
        if abs(lights[i] - lights[0]) / (brightest - darkest) < 0.9 {
            alike |= 1u << i;
        } else {
            unlike_darkest = min(unlike_darkest, lights[i]);
            unlike_brightest = max(unlike_brightest, lights[i]);
        }
    }
    if !(lights[0] > unlike_brightest || lights[0] < unlike_darkest) {
        return 0.0;
    }
    // The four squares, as bits: 0 1 2 4, 0 2 3 5, 0 4 6 7, 0 5 7 8.
    if (alike & 23u) == 23u || (alike & 45u) == 45u || (alike & 209u) == 209u || (alike & 417u) == 417u {
        return 0.0;
    }
    return 1.0 - darkest / brightest;
}

/// How much history the pixel has, in parts of a whole one, and leaves what it will have.
fn update_accumulation(pixel: vec2<i32>, uv: vec2<f32>, motion: vec2<f32>, disocclusion: f32, change: f32) -> f32 {
    let before = uv + motion;
    var accumulation = 0.0;
    if fsr.reset == 0u && uv_inside(before) {
        let at = clamp_uv(before, fsr.previous_render_size);
        accumulation = saturate(textureSampleLevel(previous_accumulation, linear_clamp, at, 0.0).x);
    }
    accumulation = mix(accumulation, 0.0, change);
    accumulation = mix(accumulation, min(DISOCCLUDED, accumulation), disocclusion);
    accumulation = select(0.0, accumulation, round(accumulation * 100.0) > 1.0);
    textureStore(accumulation_out, pixel, vec4(saturate(accumulation + ADDED_PER_FRAME), 0.0, 0.0, 0.0));
    return accumulation;
}

/// A lock on the pixel of the window where this one was sampled.
fn lock(pixel: vec2<i32>, strength: f32) {
    // In one factor: some rows fall right on a row of the window, and after a division and a
    // product the last bit of some drivers puts the lock on the one before.
    let place = vec2<i32>(floor((vec2<f32>(pixel) + 0.5 - fsr.jitter) * (vec2<f32>(fsr.output_size) / vec2<f32>(fsr.render_size))));
    if !on_screen(place, fsr.output_size) {
        return;
    }
    let index = u32(place.y * fsr.output_size.x + place.x);
    let byte = u32(saturate(strength) * 255.0 + 0.5);
    atomicOr(&locks[index >> 2u], byte << (8u * (index & 3u)));
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy);
    if !on_screen(pixel, fsr.render_size) {
        return;
    }
    let size = vec2<f32>(fsr.render_size);
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let motion = textureLoad(dilated_motion, pixel, 0).xy;
    let depth = textureLoad(dilated_depth, pixel, 0).x;

    let disocclusion = disocclusion_at(uv, motion, view_depth(depth));
    // With the jitter put back, which the last program takes away as it reads this.
    let change_uv = clamp_uv(uv - fsr.jitter / size, mip_size(1u));
    let change = max(reactive_around(pixel), saturate(textureSampleLevel(shading_change, linear_clamp, change_uv, 0.0).x));

    var out = vec4(0.0);
    out[REACTIVE] = motion_divergence(uv, motion, depth);
    out[DISOCCLUSION] = disocclusion;
    out[SHADING_CHANGE] = change;
    out[ACCUMULATION] = update_accumulation(pixel, uv, motion, disocclusion, change);
    textureStore(dilated_reactive_out, pixel, out);

    let thin = thin_feature(pixel);
    if thin > 0.01 {
        lock(pixel, thin);
    }
}
