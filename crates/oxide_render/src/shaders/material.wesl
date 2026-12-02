//! Materiali custom di Oxide (`ShaderMaterial`): i dati dell'estensione di
//! `StandardMaterial` che arrivano allo shader del Content.
//!
//! ```wesl
//! import oxide_render::shaders::material::{oxide_material, oxide_texture, oxide_sampler, time};
//! ```
//!
//! `params0..params3` sono i quattro `Vec4` del componente, liberi. `time()`
//! dà i secondi dall'avvio sia nella passata forward sia nel G-buffer
//! deferred (i due layout di vista tengono `globals` in binding diversi, e
//! `mesh_view_bindings::globals` nel prepass non esiste).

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
/// La texture del componente (`texture`), bianca se non indicata.
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var oxide_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var oxide_sampler: sampler;

/// Nel layout di vista del prepass `globals` sta in binding 1.
@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> prepass_globals: Globals;

/// Secondi dall'avvio del gioco.
fn time() -> f32 {
@if(PREPASS_PIPELINE)
    return prepass_globals.time;
@if(!PREPASS_PIPELINE)
    return globals.time;
}
