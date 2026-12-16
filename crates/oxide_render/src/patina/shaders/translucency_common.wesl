// The froxel volume of light for translucents and fog (ch. 09 §4.1):
// cells of 32 pixels in XY and exponential slices in Z,
// `slice(d) = log2(d · S + O) · Z` with (S, O, Z) = (1/m, 1, 4) in metres.

import bevy_render::view::View;

struct VolumeParams {
    previous_clip_from_world: mat4x4<f32>,
    // x: frame; y: 1 if the history is valid; z: number of slices; w: 0.
    info: vec4<u32>,
    // x: pre-exposure; y: maximum ray distance; z: weight of the history; w: end distance.
    values: vec4<f32>,
    // Distribution in Z: S, O, Z, 0.
    distribution: vec4<f32>,
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
};

fn froxel_depth(params: VolumeParams, slice: f32) -> f32 {
    let d = params.distribution;
    return (exp2(slice / d.z) - d.y) / d.x;
}

fn froxel_slice(params: VolumeParams, depth: f32) -> f32 {
    let d = params.distribution;
    return log2(max(depth * d.x + d.y, 1e-6)) * d.z;
}

// World position of a screen point (uv) at a linear depth.
fn froxel_world_position(view: View, uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let view_position = vec3(ndc.x / view.clip_from_view[0][0] * depth, ndc.y / view.clip_from_view[1][1] * depth, -depth);
    return (view.world_from_view * vec4(view_position, 1.0)).xyz;
}
