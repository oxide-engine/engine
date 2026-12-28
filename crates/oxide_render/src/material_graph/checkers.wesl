// The checkers behind the material in a program that shows only that (`studio.rs`): the
// picture of `checker_image` in `preview.rs`, with a shader that compiles in no time.

import bevy_pbr::render::{forward_io::VertexOutput, mesh_view_bindings::view};
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::tone_mapping;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let cell = vec2<i32>(floor(in.uv * 16.0));
    let dark = ((cell.x + cell.y) & 1) == 1;
    var color = vec4(select(vec3(0.0273, 0.0273, 0.0296), vec3(0.0130, 0.0130, 0.0144), dark), 1.0);
    @if(TONEMAP_IN_SHADER) {
        color = tone_mapping(color, view.color_grading);
    }
    return color;
}
