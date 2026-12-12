//! Esempio di materiale custom: strisce luminose che salgono sulla mesh.
//!
//! Lo usa il cubo del gioco (`ShaderMaterial` in `src/main.rs`). Salvando
//! questo file con l'editor aperto, il gioco lo ricarica subito (hot reload).
//!
//! I dati del componente arrivano in `oxide_material`:
//! - `params0`: x velocità, y frequenza delle strisce, z intensità della luce;
//! - `params1`: colore delle strisce.
//!
//! Lo stesso file serve al G-buffer deferred (`PREPASS_PIPELINE`) e alla
//! passata forward: si modifica `pbr_input`, la luce la fa Bevy.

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
