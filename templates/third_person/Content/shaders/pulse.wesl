//! Example of a custom material: glowing stripes that rise along the mesh.
//!
//! The game's cube uses it (`ShaderMaterial` in `src/main.rs`). Save this
//! file while the editor is open and the game reloads it at once (hot reload).
//!
//! The component's data arrives in `oxide_material`:
//! - `params0`: x speed, y stripe frequency, z light intensity;
//! - `params1`: stripe colour.
//!
//! The same file serves the deferred G-buffer (`PREPASS_PIPELINE`) and the
//! forward pass: it changes `pbr_input`, Bevy does the lighting.

import bevy_pbr::render::pbr_fragment::pbr_input_from_standard_material;
import oxide_render::shaders::material::{oxide_material, time};

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{VertexOutput, FragmentOutput},
    deferred::functions::deferred_output,
};
@else
import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_functions::{apply_pbr_lighting, main_pass_post_lighting_processing},
};

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);

    let p = oxide_material.params0;
    let stripe = smoothstep(0.6, 1.0, sin(in.world_position.z * p.y - time() * p.x));
    let color = oxide_material.params1;
    pbr_input.material.base_color = mix(pbr_input.material.base_color, color, stripe);
    pbr_input.material.emissive = vec4(color.rgb * stripe * p.z, 1.0);

@if(PREPASS_PIPELINE)
    let out = deferred_output(in, pbr_input);
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    out.color = main_pass_post_lighting_processing(pbr_input, apply_pbr_lighting(pbr_input));

    return out;
}
