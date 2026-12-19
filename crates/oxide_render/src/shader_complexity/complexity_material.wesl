// The material of the Shader Complexity view (`shader_complexity/mod.rs`): the
// estimated cost of the mesh's real material, as a fraction of the scale, in
// the red channel. Opaque meshes write it; translucent ones (alpha mode Add,
// alpha 0) add it to what is behind, so the layers add up.
//
// Green carries a hint of shape for the opaque meshes (how much the surface
// faces the camera): neighbours with the same cost stay readable. Translucent
// meshes add no green, so the shape is that of the opaque surface behind.

import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::view};

struct Complexity {
    // x: the cost; y: 1 for opaque meshes, 0 for translucent ones.
    value: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> complexity: Complexity;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let to_camera = normalize(view.world_position - in.world_position.xyz);
    let facing = abs(dot(normalize(in.world_normal), to_camera));
    return vec4(complexity.value.x, complexity.value.y * (0.45 + 0.55 * facing), 0.0, 0.0);
}
