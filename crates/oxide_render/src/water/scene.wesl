// The scene around the water (see `water/scene.rs`).
//
// `copy`: the main view's colour and depth after the opaque objects, texel
// for texel, and 1 in the alpha of the colour: it is 0 where nothing was
// copied. `water_depth`: after the transparent pass, the depth where the
// water drew (the depth then differs from the opaque one), 0 elsewhere.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var color_or_opaque: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;

struct Copied {
    @location(0) color: vec4<f32>,
    @location(1) depth: vec4<f32>,
}

@fragment
fn copy(in: FullscreenVertexOutput) -> Copied {
    let pixel = vec2<i32>(in.position.xy);
    var out: Copied;
    out.color = vec4<f32>(textureLoad(color_or_opaque, pixel, 0).rgb, 1.0);
    out.depth = vec4<f32>(textureLoad(depth, pixel, 0), 0.0, 0.0, 0.0);
    return out;
}

@fragment
fn water_depth(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let now = textureLoad(depth, pixel, 0);
    let opaque = textureLoad(color_or_opaque, pixel, 0).r;
    // Reverse Z: the water is closer, so its depth is larger.
    return vec4<f32>(select(0.0, now, now > opaque + 1.0e-7), 0.0, 0.0, 0.0);
}
