// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// First: for each pixel drawn, the motion and the depth of what is nearest around it, the
// depth of what is behind, and its light. The nearest depth is also carried to where it was
// in the frame before, to tell later what was hidden then (`ffx_fsr3upscaler_prepare_inputs.h`).

import package::fsr::common::{
    bilinear, bilinear_offset, fsr, motion_threshold, on_screen, rgb_to_luma, valid_color, velocity_4k, view_depth,
    BILINEAR_THRESHOLD, FP16_MAX,
};

@group(0) @binding(3) var color: texture_2d<f32>;
@group(0) @binding(4) var motion_vectors: texture_2d<f32>;
@group(0) @binding(5) var depth: texture_depth_2d;
@group(0) @binding(6) var dilated_motion_out: texture_storage_2d<rg16float, write>;
@group(0) @binding(7) var dilated_depth_out: texture_storage_2d<r32float, write>;
@group(0) @binding(8) var farthest_depth_out: texture_storage_2d<r16float, write>;
@group(0) @binding(9) var luma_out: texture_storage_2d<r16float, write>;
/// A depth for each pixel drawn of the frame before, as the bits of a float: for what is not
/// negative they are in the same order. Nothing, 0, is the farthest.
@group(0) @binding(10) var<storage, read_write> reconstructed_depth: array<atomic<u32>>;

const AROUND: array<vec2<i32>, 9> = array(
    vec2(0, 0), vec2(1, 0), vec2(0, 1), vec2(0, -1), vec2(-1, 0), vec2(-1, 1), vec2(1, 1), vec2(-1, -1), vec2(1, -1),
);

/// Leaves a depth on every pixel that its place in the frame before falls on.
fn reconstruct_previous_depth(pixel: vec2<i32>, nearest: f32, motion: vec2<f32>) {
    let threshold = motion_threshold(min(view_depth(nearest), FP16_MAX));
    let moved = select(vec2(0.0), motion, velocity_4k(motion) > threshold);
    let uv = (vec2<f32>(pixel) + 0.5) / vec2<f32>(fsr.render_size);
    let at = bilinear(uv + moved, fsr.render_size);
    for (var i = 0u; i < 4u; i++) {
        let place = at.base + bilinear_offset(i);
        if at.weights[i] > BILINEAR_THRESHOLD && on_screen(place, fsr.render_size) {
            atomicMax(&reconstructed_depth[place.y * fsr.render_size.x + place.x], bitcast<u32>(nearest));
        }
    }
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy);
    if !on_screen(pixel, fsr.render_size) {
        return;
    }
    var around = AROUND;
    var nearest = textureLoad(depth, pixel, 0);
    var farthest = nearest;
    var nearest_pixel = pixel;
    for (var i = 1; i < 9; i++) {
        let place = pixel + around[i];
        if on_screen(place, fsr.render_size) {
            let here = textureLoad(depth, place, 0);
            // As in the original: what is farther counts only if it is nearer than what came before it.
            if here > nearest {
                farthest = min(farthest, here);
                nearest = here;
                nearest_pixel = place;
            }
        }
    }
    let motion = textureLoad(motion_vectors, nearest_pixel, 0).xy * fsr.motion_scale;
    reconstruct_previous_depth(pixel, nearest, motion);
    textureStore(dilated_motion_out, pixel, vec4(motion, 0.0, 0.0));
    textureStore(dilated_depth_out, pixel, vec4(nearest, 0.0, 0.0, 0.0));
    textureStore(farthest_depth_out, pixel, vec4(min(view_depth(farthest), FP16_MAX), 0.0, 0.0, 0.0));
    let luma = rgb_to_luma(valid_color(textureLoad(color, pixel, 0).rgb));
    textureStore(luma_out, pixel, vec4(luma, 0.0, 0.0, 0.0));
}
