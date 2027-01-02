// What the tone mapping of this frame multiplied the picture by, for the FSR of the next
// one: the automatic exposure writes it in the view, where the next frame writes over it.

import bevy_render::view::View;

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read_write> tone_exposure: f32;

@compute @workgroup_size(1, 1, 1)
fn main() {
    tone_exposure = exp2(clamp(view.color_grading.exposure, -24.0, 24.0));
}
