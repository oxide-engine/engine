// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// What the programs of FSR share (`ffx_fsr3upscaler_common.h`). The motion goes from now to
// the frame before, in UV; the depth is reversed and without an end; lengths are in metres.

/// `GpuConstants` in `constants.rs`.
struct FsrConstants {
    /// The pixels drawn, now and in the frame before, and those of the window.
    render_size: vec2<i32>,
    previous_render_size: vec2<i32>,
    output_size: vec2<i32>,
    /// What takes a depth to metres from the camera: `y / (depth - x)`.
    device_to_view: vec2<f32>,
    /// How far the picture was shifted by the jitter, in pixels drawn.
    jitter: vec2<f32>,
    previous_jitter: vec2<f32>,
    /// What takes the motion vectors of the engine to the ones here.
    motion_scale: vec2<f32>,
    /// Pixels drawn for a pixel of the window.
    downscale: vec2<f32>,
    /// After how many frames the jitter starts again.
    jitter_phases: f32,
    /// The exposure of the camera, in times that of the frame before.
    exposure_change: f32,
    /// How much what is see-through counts (`r.fsr.reactive_mask`); 0: there is no mask.
    reactive_scale: f32,
    /// 1: nothing of the frames before can be used.
    reset: u32,
}

@group(0) @binding(0) var<uniform> fsr: FsrConstants;
/// What the tone mapping of the frame before multiplied the picture by (`exposure.wesl`).
@group(0) @binding(1) var<storage, read> tone_exposure: f32;
@group(0) @binding(2) var linear_clamp: sampler;

const FP16_MIN: f32 = 6.10e-05;
const FP16_MAX: f32 = 65504.0;
const FP32_MIN: f32 = 1.175494351e-38;
const FP32_MAX: f32 = 3.402823466e+38;
const EPSILON: f32 = FP16_MIN;

/// What falls on a pixel by less than this is not there.
const BILINEAR_THRESHOLD: f32 = EPSILON * 10.0;

/// The lanes of the dilated reactive masks.
const REACTIVE: u32 = 0u;
const DISOCCLUSION: u32 = 1u;
const SHADING_CHANGE: u32 = 2u;
const ACCUMULATION: u32 = 3u;

/// The first frame has none yet.
fn exposure() -> f32 {
    return select(tone_exposure, 1.0, tone_exposure == 0.0);
}

/// A motion shorter than this, in pixels of a 4K screen, is none.
fn motion_threshold(nearest_metres: f32) -> f32 {
    return mix(0.25, 0.75, saturate(nearest_metres / 100.0));
}

/// The length of a motion, in pixels of a 4K screen.
fn velocity_4k(motion: vec2<f32>) -> f32 {
    return length(motion * vec2(3840.0, 2160.0));
}

/// The smaller of two over the larger; `both_zero` when there is no larger.
fn min_over_max(a: f32, b: f32, both_zero: f32) -> f32 {
    let larger = max(a, b);
    if larger == 0.0 {
        return both_zero;
    }
    return min(a, b) / larger;
}

fn ycocg_to_rgb(c: vec3<f32>) -> vec3<f32> {
    return vec3(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z);
}

fn rgb_to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3(0.25 * c.r + 0.5 * c.g + 0.25 * c.b, 0.5 * c.r - 0.5 * c.b, -0.25 * c.r + 0.5 * c.g - 0.25 * c.b);
}

fn rgb_to_luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

fn tonemap(c: vec3<f32>) -> vec3<f32> {
    return c / (max(max(0.0, c.r), max(c.g, c.b)) + 1.0);
}

fn inverse_tonemap(c: vec3<f32>) -> vec3<f32> {
    return c / max(EPSILON, 1.0 - max(c.r, max(c.g, c.b)));
}

/// The colour of a pixel that a half float holds: one that it does not would stay in the
/// history for good.
fn valid_color(c: vec3<f32>) -> vec3<f32> {
    return clamp(c, vec3(0.0), vec3(FP16_MAX));
}

fn uv_inside(uv: vec2<f32>) -> bool {
    return all(uv >= vec2(0.0)) && all(uv <= vec2(1.0));
}

fn on_screen(pixel: vec2<i32>, size: vec2<i32>) -> bool {
    return all(pixel >= vec2(0)) && all(pixel < size);
}

fn clamp_pixel(pixel: vec2<i32>, size: vec2<i32>) -> vec2<i32> {
    return clamp(pixel, vec2(0), size - 1);
}

/// Where to read a texture of this size without going half a texel past its edge.
fn clamp_uv(uv: vec2<f32>, size: vec2<i32>) -> vec2<f32> {
    let texels = vec2<f32>(size);
    return clamp(uv * texels, vec2(0.5), texels - 0.5) / texels;
}

/// The picture halved this many times.
fn mip_size(times: u32) -> vec2<i32> {
    return max(fsr.render_size >> vec2(times), vec2(1));
}

/// The metres from the camera of a depth.
fn view_depth(depth: f32) -> f32 {
    return fsr.device_to_view.y / (depth - fsr.device_to_view.x);
}

/// The four pixels around a place, and how much of it falls on each.
struct Bilinear {
    base: vec2<i32>,
    weights: vec4<f32>,
}

fn bilinear(uv: vec2<f32>, size: vec2<i32>) -> Bilinear {
    let place = uv * vec2<f32>(size) - 0.5;
    let f = fract(place);
    return Bilinear(
        vec2<i32>(floor(place)),
        vec4((1.0 - f.x) * (1.0 - f.y), f.x * (1.0 - f.y), (1.0 - f.x) * f.y, f.x * f.y),
    );
}

/// The offset of each of the four.
fn bilinear_offset(index: u32) -> vec2<i32> {
    return vec2<i32>(vec2(index & 1u, index >> 1u));
}
