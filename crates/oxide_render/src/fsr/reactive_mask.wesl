// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// What changed in the picture when the see-through things were drawn, which have neither
// depth nor motion: there the history is believed less (`ffx_fsr3upscaler_autogen_reactive.h`).

import package::fsr::common::{exposure, fsr, on_screen, tonemap, valid_color};

@group(0) @binding(3) var opaque: texture_2d<f32>;
@group(0) @binding(4) var color: texture_2d<f32>;
@group(0) @binding(5) var reactive_mask_out: texture_storage_2d<r8unorm, write>;

/// The most AMD recommends: at 1 a pixel shows the samples of this frame alone.
const MOST: f32 = 0.9;

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy);
    if !on_screen(pixel, fsr.render_size) {
        return;
    }
    let light = exposure();
    let before = tonemap(valid_color(textureLoad(opaque, pixel, 0).rgb) * light);
    let after = tonemap(valid_color(textureLoad(color, pixel, 0).rgb) * light);
    let change = abs(after - before);
    let reactive = min(max(change.r, max(change.g, change.b)) * fsr.reactive_scale, MOST);
    textureStore(reactive_mask_out, pixel, vec4(reactive, 0.0, 0.0, 0.0));
}
