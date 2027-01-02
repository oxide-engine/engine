// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// Last: each pixel of the window takes the samples of this frame around it, and adds them to
// its history, followed along the motion and kept within the colours that are around it now
// (`ffx_fsr3upscaler_accumulate.h`, `_upsample.h`, `_reproject.h` and `_sample.h`).

import package::fsr::common::{
    clamp_pixel, clamp_uv, exposure, fsr, inverse_tonemap, linear_clamp, mip_size, on_screen, rgb_to_ycocg, tonemap, uv_inside,
    valid_color, velocity_4k, ycocg_to_rgb, ACCUMULATION, DISOCCLUSION, EPSILON, FP16_MAX, FP16_MIN, FP32_MAX, FP32_MIN, REACTIVE,
    SHADING_CHANGE,
};

@group(0) @binding(3) var dilated_reactive: texture_2d<f32>;
@group(0) @binding(4) var dilated_motion: texture_2d<f32>;
/// The picture so far, and in the alpha how long the lock of the pixel still lasts.
@group(0) @binding(5) var previous_history: texture_2d<f32>;
@group(0) @binding(6) var farthest_half: texture_2d<f32>;
@group(0) @binding(7) var luma_instability: texture_2d<f32>;
@group(0) @binding(8) var color: texture_2d<f32>;
@group(0) @binding(9) var history_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var<storage, read> new_locks: array<u32>;

const PI: f32 = 3.141592653589793;
/// What the samples of a frame weigh together, on average, in the history.
const AVERAGE_WEIGHT: f32 = 0.74 / 16.0;
const LOCK_THRESHOLD: f32 = 1.0;
const LOCK_MAX: f32 = 2.0;

/// What is known of a pixel of the window.
struct Pixel {
    at: vec2<i32>,
    uv: vec2<f32>,
    motion: vec2<f32>,
    before_uv: vec2<f32>,
    velocity: f32,
    disocclusion: f32,
    reactive: f32,
    shading_change: f32,
    accumulation: f32,
    instability: f32,
    farthest_metres: f32,
    is_new: bool,
}

/// What the colours of this frame around a pixel say: their weighted mean, how far they go
/// from it, and the least and the most.
struct Around {
    center: vec3<f32>,
    deviation: vec3<f32>,
    lowest: vec3<f32>,
    highest: vec3<f32>,
}

/// What this frame adds.
struct Upsampled {
    color: vec3<f32>,
    weight: f32,
    around: Around,
}

fn lanczos2(x: f32) -> f32 {
    let a = min(abs(x), 2.0);
    if a < EPSILON {
        return 1.0;
    }
    return (sin(PI * a) / (PI * a)) * (sin(0.5 * PI * a) / (0.5 * PI * a));
}

/// The same without sines, from the square of the distance.
fn lanczos2_of_square(square: f32) -> f32 {
    let x2 = min(square, 4.0);
    let a = (2.0 / 5.0) * x2 - 1.0;
    let b = (1.0 / 4.0) * x2 - 1.0;
    return ((25.0 / 16.0) * a * a - (25.0 / 16.0 - 1.0)) * (b * b);
}

/// The weights of four pixels in a row, for a place between the two in the middle.
fn lanczos2_row(t: f32) -> vec4<f32> {
    let weights = vec4(lanczos2(-1.0 - t), lanczos2(-t), lanczos2(1.0 - t), lanczos2(2.0 - t));
    return weights / (weights.x + weights.y + weights.z + weights.w);
}

/// The history at a place, sharp, and never beyond the four pixels around it.
fn history_at(uv: vec2<f32>) -> vec4<f32> {
    let size = fsr.output_size;
    let place = uv * vec2<f32>(size) - 0.5;
    let wide = lanczos2_row(fract(place.x));
    let high = lanczos2_row(fract(place.y));
    let base = vec2<i32>(floor(clamp(place, vec2(0.0), vec2<f32>(size - 1))));
    var sum = vec4(0.0);
    var lowest = vec4(FP16_MAX);
    var highest = vec4(-FP16_MAX);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let here = textureLoad(previous_history, clamp(base + vec2(x, y) - 1, vec2(1), size - 2), 0);
            sum += here * wide[x] * high[y];
            if (x == 1 || x == 2) && (y == 1 || y == 2) {
                lowest = min(lowest, here);
                highest = max(highest, here);
            }
        }
    }
    return clamp(sum, lowest, highest);
}

fn pixel_at(at: vec2<i32>) -> Pixel {
    let size = vec2<f32>(fsr.render_size);
    var p: Pixel;
    p.at = at;
    p.uv = (vec2<f32>(at) + 0.5) / vec2<f32>(fsr.output_size);
    let jittered = p.uv + fsr.jitter / size;
    p.motion = textureLoad(dilated_motion, clamp_pixel(vec2<i32>(p.uv * size), fsr.render_size), 0).xy;
    p.velocity = velocity_4k(p.motion);
    p.before_uv = p.uv + p.motion;
    p.is_new = fsr.reset == 1u || !uv_inside(p.before_uv);
    p.instability = textureSampleLevel(luma_instability, linear_clamp, clamp_uv(p.uv, fsr.render_size), 0.0).x;
    p.farthest_metres = textureSampleLevel(farthest_half, linear_clamp, clamp_uv(jittered, mip_size(1u)), 0.0).x;
    let masks = saturate(textureSampleLevel(dilated_reactive, linear_clamp, clamp_uv(jittered, fsr.render_size), 0.0));
    p.reactive = masks[REACTIVE];
    p.disocclusion = masks[DISOCCLUSION];
    p.shading_change = masks[SHADING_CHANGE];
    p.accumulation = select(0.0, masks[ACCUMULATION], round(masks[ACCUMULATION] * 100.0) > 1.0);
    return p;
}

/// How much the lock that the pixel had helps in this frame (x), and what stays of it (y).
fn update_lock(p: Pixel, had: f32) -> vec2<f32> {
    let index = u32(p.at.y * fsr.output_size.x + p.at.x);
    let fresh = f32((new_locks[index >> 2u] >> (8u * (index & 3u))) & 255u) / 255.0;
    let wear = max(p.shading_change, max(p.reactive, p.disocclusion));
    var lock = max(0.0, select(had, 0.0, p.is_new) - wear * LOCK_MAX);
    let helps = saturate(saturate(lock - LOCK_THRESHOLD) * (LOCK_MAX - LOCK_THRESHOLD));
    lock = clamp(lock + fresh * (1.0 - p.reactive), 0.0, LOCK_MAX);
    lock = max(0.0, lock - (0.1 / fsr.jitter_phases) * (1.0 - wear));
    // If it goes on like this, in the next frame it is off the screen: a lock would stay on the edge.
    return vec2(helps, select(0.0, lock, uv_inside(p.uv - p.motion)));
}

/// A colour of this frame as it is worked with.
fn prepared_color(pixel: vec2<i32>, light: f32) -> vec3<f32> {
    return rgb_to_ycocg(valid_color(textureLoad(color, pixel, 0).rgb) * light);
}

/// Bright samples must not win over all the others.
fn compress(c: vec3<f32>) -> vec3<f32> {
    return rgb_to_ycocg(tonemap(ycocg_to_rgb(c)));
}

/// The pixel from the samples of this frame alone.
fn upsample(p: Pixel, history_weight: f32, light: f32) -> Upsampled {
    // Where the pixel is among the pixels drawn, and the sample nearest to it.
    let place = (vec2<f32>(p.at) + 0.5) * fsr.downscale;
    let nearest = vec2<i32>(floor(place));
    let sampled = vec2<f32>(nearest) + 0.5 - fsr.jitter;
    let starts = p.accumulation == 0.0;

    // A kernel as narrow as the pixels of the window, wider where there is little history.
    let widest = min(1.99, 1.0 / fsr.downscale.x);
    let least = max(1.0, (1.0 + widest) * 0.3);
    let trust = min(1.0 - p.disocclusion * 0.5, min(1.0 - p.shading_change, saturate(history_weight * 5.0)));
    let kernel = mix(least, widest, trust);

    var out: Upsampled;
    out.around.lowest = vec3(FP32_MAX);
    out.around.highest = vec3(-FP32_MAX);
    var weights = 0.0;
    var squares = vec3(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let offset = vec2(x, y);
            let pixel = nearest + offset;
            var sample = prepared_color(clamp_pixel(pixel, fsr.render_size), light);
            if starts {
                sample = compress(sample);
            }
            let away = sampled - place + vec2<f32>(offset);
            let there = select(0.0, 1.0, on_screen(pixel, fsr.render_size));
            if !starts {
                let narrowed = away * kernel;
                let weight = there * lanczos2_of_square(dot(narrowed, narrowed));
                out.color += sample * weight;
                out.weight += weight;
            }
            let weight = exp(-2.3 * dot(away, away)) * there;
            out.around.lowest = min(out.around.lowest, sample);
            out.around.highest = max(out.around.highest, sample);
            out.around.center += sample * weight;
            squares += sample * sample * weight;
            weights += weight;
        }
    }
    weights = select(1.0, weights, abs(weights) > FP32_MIN);
    out.around.center /= weights;
    out.around.deviation = sqrt(abs(squares / weights - out.around.center * out.around.center));

    if starts {
        out.color = rgb_to_ycocg(inverse_tonemap(ycocg_to_rgb(out.around.center)));
        out.weight = 1.0;
    } else if out.weight > EPSILON {
        out.color = clamp(out.color / out.weight, out.around.lowest, out.around.highest);
        out.weight *= AVERAGE_WEIGHT;
    } else {
        out.weight = 0.0;
    }
    return out;
}

/// The history brought back to the colours that are around now, unless something says that
/// it is right all the same.
fn rectify(p: Pixel, history: vec3<f32>, around: Around, lock_helps: f32) -> vec3<f32> {
    let near = saturate(0.75 - p.farthest_metres / 20.0);
    let strict = max(saturate(p.velocity / 20.0), max(near, max(1.0 - p.accumulation, max(sqrt(p.reactive), p.shading_change))));
    let reach = around.deviation * vec3(1.7, 1.0, 1.0) * mix(3.0, 1.0, strict);
    let off = (history - around.center) / max(reach, vec3(1.193e-7));
    if length(off) <= 1.0 {
        return history;
    }
    let brought_back = normalize(off) * reach + around.center;
    let believed = max(p.instability, lock_helps) * p.accumulation * (1.0 - p.disocclusion);
    return mix(brought_back, history, saturate(believed));
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = vec2<i32>(id.xy);
    if !on_screen(at, fsr.output_size) {
        return;
    }
    let light = exposure();
    let p = pixel_at(at);
    var history = vec4(0.0);
    if !p.is_new {
        history = history_at(p.before_uv);
        history = vec4(rgb_to_ycocg(history.rgb * fsr.exposure_change * light), history.a);
    }
    let lock = update_lock(p, history.a);

    // Where the picture runs the history weighs less.
    var history_weight = min(p.accumulation, mix(p.accumulation, 0.15, saturate(p.velocity / 0.5)));
    let now = upsample(p, history_weight, light);
    if p.accumulation == 0.0 {
        history_weight = 0.0;
    }
    let rectified = rectify(p, history.rgb, now.around, lock.x);

    history_weight = max(EPSILON, select(0.0, history_weight, history_weight > FP16_MIN) + now.weight);
    let mixed = mix(compress(rectified), compress(now.color), saturate(now.weight / history_weight));
    let picture = valid_color(inverse_tonemap(ycocg_to_rgb(mixed)) / light);
    textureStore(history_out, at, vec4(picture, lock.y));
}
