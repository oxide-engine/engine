//! Il modulo WESL di un materiale a grafo: il WGSL del grafo più gli entry
//! point che lo agganciano alle passate di `StandardMaterial` di Bevy.
//!
//! Lo stesso modulo serve a tutte le pipeline in cui il materiale sostituisce
//! lo shader di base (vedi `material_graph::runtime`):
//!
//! | Pipeline | Def | Che cosa fa il fragment |
//! |---|---|---|
//! | forward | `!PREPASS_PIPELINE` | luce di Bevy sul `PbrInput` del grafo |
//! | G-buffer deferred | `DEFERRED_PREPASS` | `deferred_output` (poi Patina e la luce deferred) |
//! | prepass di normali / motion vector | `PREPASS_FRAGMENT` | normale del grafo, motion vector |
//! | prepass di sola profondità, ombre | nessuna delle tre | scarta i pixel sotto la maschera |
//!
//! Il vertex (solo con World Position Offset) è quello di Bevy (`mesh.wesl`,
//! `prepass.wesl`) con lo spostamento aggiunto alla posizione nel mondo, anche
//! a quella del frame precedente: i motion vector seguono l'oggetto ma non
//! l'animazione dello spostamento.

use super::graph::{BlendMode, MaterialSettings};

const IMPORTS: &str = r#"// Generato da Oxide Engine dal grafo di un materiale: non modificare a mano.
import bevy_pbr::render::{
    pbr_functions,
    pbr_types,
    pbr_bindings,
    mesh_functions,
    mesh_view_bindings::view,
    view_transformations::{position_world_to_clip, depth_ndc_to_view_z},
    pbr_fragment::pbr_input_from_standard_material,
};
import bevy_render::globals::Globals;

@if(PREPASS_PIPELINE)
import bevy_pbr::{
    prepass::io::{Vertex, UncompressedVertex, VertexOutput, FragmentOutput, decompress_vertex},
    deferred::functions::deferred_output,
    render::pbr_prepass_functions,
};
@else
import bevy_pbr::render::{
    forward_io::{Vertex, UncompressedVertex, VertexOutput, FragmentOutput, decompress_vertex},
    mesh_view_bindings::globals,
};

@if(DEPTH_PREPASS && !PREPASS_PIPELINE)
import bevy_pbr::prepass::utils::prepass_depth;
"#;

/// Gli import del vertex shader (solo con World Position Offset). In WESL gli
/// import stanno tutti in cima al modulo, prima di ogni dichiarazione.
const VERTEX_IMPORTS: &str = r#"
import bevy_pbr::render::{
    mesh_bindings::mesh,
    skinning,
    morph,
    morph::{morph_position, morph_normal, morph_tangent},
};
"#;

const PRELUDE: &str = r#"
// Nel layout di vista del prepass `globals` sta in binding 1.
@if(PREPASS_PIPELINE)
@group(0) @binding(1) var<uniform> prepass_globals: Globals;

fn oxmat_time() -> f32 {
@if(PREPASS_PIPELINE)
    return prepass_globals.time;
@if(!PREPASS_PIPELINE)
    return globals.time;
}

"#;

/// `view.view_from_world` with X to the right of the picture also in the views
/// the engine mirrors (`axes.rs`): the View space of the nodes.
pub const VIEW_FROM_WORLD: &str = r#"
fn oxmat_view_from_world() -> mat4x4<f32> {
    let side = sign(view.clip_from_view[0][0]);
    let m = view.view_from_world;
    let x = vec4<f32>(side, 1.0, 1.0, 1.0);
    return mat4x4<f32>(m[0] * x, m[1] * x, m[2] * x, m[3] * x);
}
"#;

const FRAGMENT: &str = r#"
// I dati della superficie dal vertice interpolato. `world_normal` è la
// normale geometrica già girata per le facce posteriori.
fn oxmat_inputs(in: VertexOutput, world_normal: vec3<f32>) -> OxIn {
    var o: OxIn;
    o.world_position = in.world_position.xyz;
    o.world_normal = world_normal;
    o.world_tangent = vec4<f32>(0.0);
@if(VERTEX_TANGENTS && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
    o.world_tangent = in.world_tangent;
    o.uv0 = vec2<f32>(0.0);
    o.uv1 = vec2<f32>(0.0);
@if(VERTEX_UVS_A)
    o.uv0 = in.uv;
@if(VERTEX_UVS_B)
    o.uv1 = in.uv_b;
    o.vertex_color = vec4<f32>(1.0);
@if(VERTEX_COLORS)
    o.vertex_color = in.color;
    o.frag_coord = in.position;
    o.screen_uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    o.camera_position = view.world_position;
    o.view_dir = pbr_functions::calculate_view(in.world_position, view.clip_from_view[3].w == 1.0);
    o.view_from_world = oxmat_view_from_world();
    o.pixel_depth = -(view.view_from_world * vec4<f32>(in.world_position.xyz, 1.0)).z;
    o.scene_depth = o.pixel_depth;
@if(DEPTH_PREPASS && !PREPASS_PIPELINE)
    o.scene_depth = -depth_ndc_to_view_z(prepass_depth(in.position, 0u));
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    o.world_from_local = world_from_local;
    o.object_position = world_from_local[3].xyz;
    o.local_position = (mesh_functions::get_local_from_world(in.instance_index) * vec4<f32>(in.world_position.xyz, 1.0)).xyz;
    o.time = oxmat_time();
    return o;
}

// Forward e G-buffer deferred: il `PbrInput` di StandardMaterial con i valori del grafo.
@if(!PREPASS_PIPELINE || DEFERRED_PREPASS)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    let surface = oxmat_surface(oxmat_inputs(in, pbr_input.world_normal));

    // Base Color è quanta luce la superficie rimanda: oltre 1 non ha senso (e
    // il G-buffer lo taglierebbe comunque). La luce propria va in Emissive.
    pbr_input.material.base_color = vec4<f32>(saturate(surface.base_color), OXMAT_ALPHA);
    // Opaco: alpha 1. Masked: scarta sotto la soglia (`alpha_cutoff` del materiale).
    pbr_input.material.base_color = pbr_functions::alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );
    pbr_input.material.metallic = saturate(surface.metallic);
    pbr_input.material.perceptual_roughness = clamp(surface.roughness, 0.045, 1.0);
    pbr_input.material.reflectance = vec3<f32>(saturate(surface.specular));
    pbr_input.material.emissive = vec4<f32>(surface.emissive, pbr_input.material.emissive.a);
    pbr_input.diffuse_occlusion = pbr_input.diffuse_occlusion * saturate(surface.ambient_occlusion);
    pbr_input.N = surface.normal;
    // Senza luce il colore è Base Color + Emissive (nel G-buffer va in base
    // color, che per gli unlit è ciò che si vede). Si decide a runtime: così
    // l'editor passa da Lit a Unlit senza ricompilare.
    if (pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) != 0u {
        pbr_input.material.base_color = vec4<f32>(pbr_input.material.base_color.rgb + surface.emissive, pbr_input.material.base_color.a);
        pbr_input.material.emissive = vec4<f32>(0.0, 0.0, 0.0, pbr_input.material.emissive.a);
    }

@if(PREPASS_PIPELINE)
    var out = deferred_output(in, pbr_input);
@if(PREPASS_PIPELINE && NORMAL_PREPASS)
    out.normal = vec4<f32>(surface.normal * 0.5 + vec3<f32>(0.5), 1.0);
@if(!PREPASS_PIPELINE)
    var out: FragmentOutput;
@if(!PREPASS_PIPELINE)
    if (pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        out.color = pbr_functions::apply_pbr_lighting(pbr_input);
    } else {
        out.color = pbr_input.material.base_color;
    }
@if(!PREPASS_PIPELINE)
    out.color = pbr_functions::main_pass_post_lighting_processing(pbr_input, out.color);
    return out;
}

// La normale geometrica nei prepass, come la prepara `pbr_prepass.wesl`.
@if(PREPASS_PIPELINE && !DEFERRED_PREPASS && PREPASS_FRAGMENT && NORMAL_PREPASS_OR_DEFERRED_PREPASS)
fn oxmat_prepass_normal(in: VertexOutput, is_front: bool) -> vec3<f32> {
    let flags = pbr_bindings::material.flags;
    let double_sided = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u;
    let front = pbr_functions::winding_corrected_front_facing(
        bevy_pbr::render::mesh_bindings::mesh[in.instance_index].flags,
        is_front,
    );
    return normalize(pbr_functions::prepare_world_normal(in.world_normal, double_sided, front));
}

@if(PREPASS_PIPELINE && !DEFERRED_PREPASS && PREPASS_FRAGMENT && !NORMAL_PREPASS_OR_DEFERRED_PREPASS)
fn oxmat_prepass_normal(in: VertexOutput, is_front: bool) -> vec3<f32> {
    return vec3<f32>(0.0, 0.0, 1.0);
}

// Prepass di normali e motion vector (camere forward con i prepass accesi).
@if(PREPASS_PIPELINE && !DEFERRED_PREPASS && PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    let oxin = oxmat_inputs(in, oxmat_prepass_normal(in, is_front));
    pbr_prepass_functions::prepass_alpha_discard(
        pbr_bindings::material.flags,
        pbr_bindings::material.alpha_cutoff,
        vec4<f32>(1.0, 1.0, 1.0, oxmat_opacity(oxin)),
    );
    var out: FragmentOutput;
@if(UNCLIPPED_DEPTH_ORTHO_EMULATION)
    out.frag_depth = in.unclipped_depth;
@if(NORMAL_PREPASS)
    out.normal = vec4<f32>(oxmat_surface(oxin).normal * 0.5 + vec3<f32>(0.5), 1.0);
@if(MOTION_VECTOR_PREPASS)
    out.motion_vector = pbr_prepass_functions::calculate_motion_vector(in.world_position, in.previous_world_position);
    return out;
}

// Sola profondità e ombre: resta da scartare ciò che la maschera toglie.
@if(PREPASS_PIPELINE && !DEFERRED_PREPASS && !PREPASS_FRAGMENT)
@fragment
fn fragment(in: VertexOutput) {
    let oxin = oxmat_inputs(in, vec3<f32>(0.0, 0.0, 1.0));
    pbr_prepass_functions::prepass_alpha_discard(
        pbr_bindings::material.flags,
        pbr_bindings::material.alpha_cutoff,
        vec4<f32>(1.0, 1.0, 1.0, oxmat_opacity(oxin)),
    );
}
"#;

const VERTEX: &str = r#"
// I dati del vertice per World Position Offset (niente dati dello schermo).
fn oxmat_vertex_inputs(
    world_position: vec4<f32>,
    world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    color: vec4<f32>,
    local_position: vec3<f32>,
    world_from_local: mat4x4<f32>,
) -> OxIn {
    var o: OxIn;
    o.world_position = world_position.xyz;
    o.world_normal = world_normal;
    o.world_tangent = world_tangent;
    o.uv0 = uv0;
    o.uv1 = uv1;
    o.vertex_color = color;
    o.frag_coord = vec4<f32>(0.0);
    o.screen_uv = vec2<f32>(0.0);
    o.camera_position = view.world_position;
    o.view_dir = normalize(view.world_position - world_position.xyz);
    o.view_from_world = oxmat_view_from_world();
    o.pixel_depth = -(view.view_from_world * vec4<f32>(world_position.xyz, 1.0)).z;
    o.scene_depth = o.pixel_depth;
    o.world_from_local = world_from_local;
    o.object_position = world_from_local[3].xyz;
    o.local_position = local_position;
    o.time = oxmat_time();
    return o;
}

@if(MORPH_TARGETS)
fn oxmat_morph_vertex(vertex_in: UncompressedVertex, instance_index: u32) -> UncompressedVertex {
    var vertex = vertex_in;
    let first_vertex = mesh[instance_index].first_vertex_index;
    let vertex_index = vertex.index - first_vertex;
    let morph_descriptor_index = mesh[instance_index].morph_descriptor_index;
    let weight_count = morph::layer_count(morph_descriptor_index);
    for (var i: u32 = 0u; i < weight_count; i++) {
        let weight = morph::weight_at(i, morph_descriptor_index);
        if weight == 0.0 {
            continue;
        }
        vertex.position += weight * morph_position(vertex_index, i, morph_descriptor_index);
@if(VERTEX_NORMALS && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
        vertex.normal += weight * morph_normal(vertex_index, i, morph_descriptor_index);
@if(VERTEX_TANGENTS && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
        vertex.tangent += vec4(weight * morph_tangent(vertex_index, i, morph_descriptor_index), 0.0);
    }
    return vertex;
}

@vertex
fn vertex(vertex_no_morph: Vertex) -> VertexOutput {
    var out: VertexOutput;
    let instance_index = vertex_no_morph.instance_index;
    let uncompressed_vertex_no_morph = decompress_vertex(vertex_no_morph, instance_index);
@if(MORPH_TARGETS)
    var vertex = oxmat_morph_vertex(uncompressed_vertex_no_morph, instance_index);
@else
    var vertex = uncompressed_vertex_no_morph;

    let mesh_world_from_local = mesh_functions::get_world_from_local(instance_index);
@if(SKINNED)
    var world_from_local = skinning::skin_model(vertex.joint_indices, vertex.joint_weights, instance_index);
@else
    var world_from_local = mesh_world_from_local;

    var world_normal = vec3<f32>(0.0, 0.0, 1.0);
    var world_tangent = vec4<f32>(0.0);
    var uv0 = vec2<f32>(0.0);
    var uv1 = vec2<f32>(0.0);
    var color = vec4<f32>(1.0);

@if(VERTEX_NORMALS && SKINNED && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
    world_normal = skinning::skin_normals(world_from_local, vertex.normal);
@if(VERTEX_NORMALS && !SKINNED && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
    world_normal = mesh_functions::mesh_normal_local_to_world(vertex.normal, instance_index);
@if(VERTEX_TANGENTS && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
    world_tangent = mesh_functions::mesh_tangent_local_to_world(world_from_local, vertex.tangent, instance_index);
@if(VERTEX_UVS_A)
    uv0 = vertex.uv;
@if(VERTEX_UVS_B)
    uv1 = vertex.uv_b;
@if(VERTEX_COLORS)
    color = vertex.color;

    let base_position = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(vertex.position, 1.0));
    let offset = oxmat_wpo(oxmat_vertex_inputs(
        base_position,
        normalize(world_normal),
        world_tangent,
        uv0,
        uv1,
        color,
        vertex.position,
        mesh_world_from_local,
    ));
    out.world_position = vec4<f32>(base_position.xyz + offset, base_position.w);
    out.position = position_world_to_clip(out.world_position.xyz);
@if(PREPASS_PIPELINE && UNCLIPPED_DEPTH_ORTHO_EMULATION) {
    out.unclipped_depth = out.position.z;
    out.position.z = min(out.position.z, 1.0);
}

@if(!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS)
    out.world_normal = world_normal;
@if(VERTEX_TANGENTS && (!PREPASS_PIPELINE || NORMAL_PREPASS_OR_DEFERRED_PREPASS))
    out.world_tangent = world_tangent;
@if(VERTEX_UVS_A)
    out.uv = uv0;
@if(VERTEX_UVS_B)
    out.uv_b = uv1;
@if(VERTEX_COLORS)
    out.color = color;

    // La posizione del frame prima, con lo stesso spostamento.
@if(PREPASS_PIPELINE && MOTION_VECTOR_PREPASS) {
@if(SKINNED && HAS_PREVIOUS_SKIN)
    let prev_model = skinning::skin_prev_model(
        uncompressed_vertex_no_morph.joint_indices,
        uncompressed_vertex_no_morph.joint_weights,
        instance_index,
    );
@else
    let prev_model = mesh_functions::get_previous_world_from_local(instance_index);
    let prev_position = mesh_functions::mesh_position_local_to_world(prev_model, vec4<f32>(uncompressed_vertex_no_morph.position, 1.0));
    out.previous_world_position = vec4<f32>(prev_position.xyz + offset, prev_position.w);
}

@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = instance_index;
@if(VISIBILITY_RANGE_DITHER)
    out.visibility_range_dither = mesh_functions::get_visibility_range_dither_level(instance_index, mesh_world_from_local[3]);
    return out;
}
"#;

/// Il modulo WESL completo di un materiale.
pub fn module(body: &str, settings: &MaterialSettings, uses_wpo: bool) -> String {
    // L'alpha che finisce in `base_color.a`: la maschera per i Masked,
    // l'opacità per i trasparenti (per gli opachi `alpha_discard` mette 1).
    let alpha = match settings.blend {
        BlendMode::Masked => "surface.opacity_mask",
        BlendMode::Opaque | BlendMode::Translucent | BlendMode::Additive => "saturate(surface.opacity)",
    };
    let mut module = String::with_capacity(body.len() + IMPORTS.len() + PRELUDE.len() + VIEW_FROM_WORLD.len() + FRAGMENT.len() + VERTEX_IMPORTS.len() + VERTEX.len());
    module.push_str(IMPORTS);
    if uses_wpo {
        module.push_str(VERTEX_IMPORTS);
    }
    module.push_str(PRELUDE);
    module.push_str(VIEW_FROM_WORLD);
    module.push_str(&body.replace("@group(OXMAT_GROUP)", "@group(constants::MATERIAL_BIND_GROUP)"));
    module.push_str(&FRAGMENT.replace("OXMAT_ALPHA", alpha));
    // Il vertex del grafo c'è solo con World Position Offset: senza, resta quello di Bevy.
    if uses_wpo {
        module.push_str(VERTEX);
    }
    module
}
