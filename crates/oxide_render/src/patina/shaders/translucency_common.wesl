// Il volume di froxel della luce per traslucidi e nebbia (cap. 09 §4.1):
// celle di 32 pixel in XY e slice esponenziali in Z,
// `slice(d) = log2(d · S + O) · Z` con (S, O, Z) = (1/m, 1, 4) in metri.

import bevy_render::view::View;

struct VolumeParams {
    previous_clip_from_world: mat4x4<f32>,
    // x: frame; y: 1 se la storia è valida; z: numero di slice; w: 0.
    info: vec4<u32>,
    // x: pre-esposizione; y: distanza massima dei raggi; z: peso della storia; w: distanza finale.
    values: vec4<f32>,
    // Distribuzione in Z: S, O, Z, 0.
    distribution: vec4<f32>,
    // w: radianza massima di un raggio (non pre-esposta).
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

// Posizione nel mondo di un punto dello schermo (uv) a una profondità lineare.
fn froxel_world_position(view: View, uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let view_position = vec3(ndc.x / view.clip_from_view[0][0] * depth, ndc.y / view.clip_from_view[1][1] * depth, -depth);
    return (view.world_from_view * vec4(view_position, 1.0)).xyz;
}
