// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// Of the three averages of what changed, the largest: where all around it changed the same
// way, and not here up and there down as grain does (`ffx_fsr3upscaler_shading_change.h`).

import package::fsr::common::{clamp_uv, fsr, linear_clamp, mip_size, on_screen};

@group(0) @binding(3) var changes: texture_2d<f32>;
@group(0) @binding(4) var shading_change_out: texture_storage_2d<r8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy);
    let size = mip_size(1u);
    if !on_screen(pixel, size) {
        return;
    }
    let uv = (vec2<f32>(pixel) + 0.5) / vec2<f32>(size) + fsr.jitter / vec2<f32>(fsr.render_size);
    let at = clamp_uv(uv, size);
    var change = 0.0;
    for (var level = 0; level < 3; level++) {
        let here = textureSampleLevel(changes, linear_clamp, at, f32(level)).xy;
        change = max(change, abs(here.x * here.y));
    }
    textureStore(shading_change_out, pixel, vec4(saturate(change), 0.0, 0.0, 0.0));
}
