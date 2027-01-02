// Ported from AMD FidelityFX Super Resolution 3.1.6 (FidelityFX SDK 2.4.0).
// Copyright (C) 2026 Advanced Micro Devices, Inc.
// Copyright (c) 2026 georgevibing and contributors (the port to Slang this one comes from)
// SPDX-License-Identifier: MIT. The whole notice, and what changed, are in NOTICE.txt.

// Where the light of a pixel goes up and down and comes back to what it was some frames ago,
// as thin things do under the jitter: there the history is kept although it looks wrong
// (`ffx_fsr3upscaler_luma_instability.h`).

import package::fsr::common::{
    clamp_uv, exposure, fsr, linear_clamp, min_over_max, on_screen, uv_inside, velocity_4k,
    ACCUMULATION, DISOCCLUSION, FP16_MAX, REACTIVE, SHADING_CHANGE,
};

@group(0) @binding(3) var dilated_reactive: texture_2d<f32>;
@group(0) @binding(4) var dilated_motion: texture_2d<f32>;
@group(0) @binding(5) var previous_lumas: texture_2d<f32>;
@group(0) @binding(6) var luma: texture_2d<f32>;
/// The light of the last four frames, the newest first.
@group(0) @binding(7) var lumas_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var instability_out: texture_storage_2d<r16float, write>;

/// 1 when the light is more like that of an older frame, on the same side, than like the last.
fn comes_back(now: f32, lumas: vec4<f32>) -> f32 {
    let last = min_over_max(now, lumas.x, 1.0);
    if last >= 1.0 {
        return 0.0;
    }
    var before = lumas;
    var most = last;
    for (var i = 1u; i < 4u; i++) {
        if sign(now - lumas.x) == sign(now - before[i]) {
            most = max(most, min_over_max(now, before[i], 0.0));
        }
    }
    return select(0.0, 1.0, most > last);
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
    let before = uv + fsr.previous_jitter / vec2<f32>(fsr.previous_render_size) + motion;
    var lumas = vec4(0.0);
    var instability = 0.0;
    if fsr.reset == 0u && uv_inside(before) {
        let at = clamp_uv(uv + fsr.jitter / size, fsr.render_size);
        let masks = saturate(textureSampleLevel(dilated_reactive, linear_clamp, at, 0.0));
        if masks[ACCUMULATION] > 0.9 {
            let light = exposure();
            let now = textureSampleLevel(luma, linear_clamp, at, 0.0).x * light;
            let history = textureSampleLevel(previous_lumas, linear_clamp, clamp_uv(before, fsr.previous_render_size), 0.0);
            let old = history * fsr.exposure_change * light;
            instability = comes_back(now, old);
            lumas = min(vec4(now, old.xyz) / light, vec4(FP16_MAX));
            let still = 1.0 - saturate(velocity_4k(motion) / 20.0);
            instability *= select(0.0, 1.0, lumas.w != 0.0) * still
                * (1.0 - masks[DISOCCLUSION]) * (1.0 - masks[REACTIVE]) * (1.0 - masks[SHADING_CHANGE]);
        }
    }
    textureStore(lumas_out, pixel, lumas);
    textureStore(instability_out, pixel, vec4(instability, 0.0, 0.0, 0.0));
}
