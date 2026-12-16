// The view styles that read the G-buffer (`view_style.rs`).

import bevy_render::view::View;
import bevy_pbr::render::rgb9e5::rgb9e5_to_vec3_;

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var gbuffer: texture_2d<u32>;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

// Base color and emission. The sky and what does not go through the G-buffer stay
// as they are.
@fragment
fn unlit(in: FullscreenInput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let g = textureLoad(gbuffer, pixel, 0);
    if textureLoad(depth_buffer, pixel, 0) <= 0.0 || all(g == vec4(0u)) {
        discard;
    }
    // For unlit materials the emission is already their color, and the base is black.
    let base = pow(unpack4x8unorm(g.x).rgb, vec3(2.2));
    return vec4(base + rgb9e5_to_vec3_(g.y), 1.0);
}

// Dark silhouette of the scene, with a hint of shape given by the normal.
@fragment
fn wireframe_base(in: FullscreenInput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let g = textureLoad(gbuffer, pixel, 0);
    let depth = textureLoad(depth_buffer, pixel, 0);
    if depth <= 0.0 || all(g == vec4(0u)) {
        return vec4(0.012, 0.013, 0.015, 1.0);
    }
    let n = octahedral_decode_unorm(vec2(f32(g.w & 0xFFFu), f32((g.w >> 12u) & 0xFFFu)) / 4095.0);
    let ndc = vec2(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let w = view.world_from_clip * vec4(ndc, depth, 1.0);
    let facing = saturate(dot(n, normalize(view.world_position - w.xyz / w.w)));
    return vec4(vec3(0.02, 0.022, 0.026) * (0.6 + 1.4 * facing), 1.0);
}
