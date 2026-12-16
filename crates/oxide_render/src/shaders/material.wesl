//! Oxide custom materials (`ShaderMaterial`): the data of the extension of
//! `StandardMaterial` that reach the Content shader.
//!
//! ```wesl
//! import oxide_render::shaders::material::{oxide_material, oxide_texture, oxide_sampler, time};
//! ```
//!
//! `params0..params3` are the four free `Vec4` of the component. `time()`
//! gives the seconds since start both in the forward pass and in the deferred
//! G-buffer (the two view layouts keep `globals` at different bindings, and
//! `mesh_view_bindings::globals` does not exist in the prepass).

import bevy_render::globals::Globals;

@if(!PREPASS_PIPELINE)
import bevy_pbr::render::mesh_view_bindings::globals;

struct OxideMaterial {
    params0: vec4<f32>,
    params1: vec4<f32>,
    params2: vec4<f32>,
    params3: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> oxide_material: OxideMaterial;
/// The component's texture (`texture`), white if not given.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var oxide_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var oxide_sampler: sampler;

/// In the prepass view layout `globals` is at binding 1.
@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> prepass_globals: Globals;

/// Seconds since the game start.
fn time() -> f32 {
@if(PREPASS_PIPELINE)
    return prepass_globals.time;
@if(!PREPASS_PIPELINE)
    return globals.time;
}
