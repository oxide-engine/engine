// The full-screen passes of the Shader Complexity view (`shader_complexity/mod.rs`).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var source: texture_2d<f32>;

// Where there is no geometry: no cost (the pipeline's depth test keeps only those pixels).
@fragment
fn clear_sky(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return vec4(0.0);
}

// The costs, written in red by the materials, copied aside before particles
// and post-processing.
@fragment
fn copy(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return textureLoad(source, vec2<i32>(in.position.xy), 0);
}

// The colour of a cost (fraction of the scale): the same stops as
// `shader_cost::cost_color`, which the legend uses.
fn cost_color(t: f32) -> vec3<f32> {
    let stops = array<vec4<f32>, 6>(
        vec4(0.0, 0.0, 0.18, 0.0),
        vec4(0.25, 0.0, 0.85, 0.0),
        vec4(0.5, 0.95, 0.9, 0.0),
        vec4(0.75, 1.0, 0.1, 0.0),
        vec4(1.0, 1.0, 0.25, 0.6),
        vec4(1.5, 1.0, 1.0, 1.0),
    );
    let x = max(t, 0.0);
    for (var i = 1; i < 6; i++) {
        if x <= stops[i].x {
            let a = stops[i - 1];
            let b = stops[i];
            return mix(a.yzw, b.yzw, (x - a.x) / (b.x - a.x));
        }
    }
    return vec3(1.0);
}

// After tonemapping: the image becomes the colours of the scale. The values are
// linear, as the view's target expects after tonemapping; black where nothing
// was drawn.
@fragment
fn show(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // The costs are as large as what was drawn: under a temporal upscaling the view is larger.
    let size = vec2<f32>(textureDimensions(source));
    let costs = textureLoad(source, vec2<i32>(min(in.uv * size, size - 1.0)), 0);
    let cost = costs.r;
    if cost <= 0.0 {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    // The shape of the opaque surface (1 where there is none: translucent over the sky).
    let shade = select(1.0, clamp(costs.g, 0.0, 1.0), costs.g > 0.0);
    return vec4(cost_color(cost) * shade, 1.0);
}
