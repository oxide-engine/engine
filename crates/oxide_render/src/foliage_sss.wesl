// Deferred two-sided foliage subsurface transmission pass (`foliage_sss.rs`).
//
// Reads the 4-bit subsurface strength packed into bits 4..7 of `gbuffer.a`'s flags
// (0 = off, 1..15 = 0.067..1.0) and additively writes transmitted direct sunlight
// (with cascade shadows) and sky irradiance into the HDR view target after Bevy's
// deferred lighting pass. Non-foliage pixels discard after a single G-buffer load.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::utils::octahedral_decode;
import bevy_pbr::{
    prepass::utils as prepass_utils,
    deferred::types::{
        unpack_24bit_normal,
        unpack_flags,
        unpack_unorm4x8_,
        DEFERRED_FLAGS_UNLIT_BIT,
        DEFERRED_FLAGS_FOG_ENABLED_BIT,
        DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT,
    },
    render::{
        mesh_view_bindings::{deferred_prepass_texture, lights, view},
        pbr_functions,
        view_transformations::{frag_coord_to_ndc, position_ndc_to_world, position_world_to_view},
    },
};

import package::foliage_light::{leaf_tint, subsurface_of, sun_through_leaf};

@if(DISTANCE_FOG)
import bevy_pbr::render::mesh_view_bindings::fog;

@if(ENVIRONMENT_MAP)
import bevy_pbr::{
    light_probe::environment_map,
    render::{
        clustered_forward as clustering,
        pbr_lighting::{LightingInput, LAYER_BASE, LAYER_CLEARCOAT},
    },
};

struct FoliageSssUniform {
    /// Fallback linear sky ambient (`color * brightness`) used when the view has no
    /// environment map (e.g. a scene without `Sky`), matching Patina's sky irradiance.
    sky_fallback: vec4<f32>,
}

@group(2) @binding(0) var<uniform> foliage_sss: FoliageSssUniform;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let g = textureLoad(deferred_prepass_texture, pixel, 0);
    let flags = unpack_flags(g.a);
    let subsurface = subsurface_of(flags);
    if subsurface == 0.0 || (flags & DEFERRED_FLAGS_UNLIT_BIT) != 0u {
        discard;
    }

    var frag_coord = vec4<f32>(in.position.xy, 0.0, 0.0);
    @if(DEPTH_PREPASS)
    frag_coord.z = prepass_utils::prepass_depth(in.position, 0u);
    if frag_coord.z <= 0.0 {
        discard;
    }

    let base_rough = unpack_unorm4x8_(g.r);
    let base_color = pow(base_rough.rgb, vec3<f32>(2.2));
    let props = unpack_unorm4x8_(g.b);
    let metallic = props.g;
    let occlusion = props.b;
    let n = octahedral_decode(unpack_24bit_normal(g.a));

    let world_pos = position_ndc_to_world(frag_coord_to_ndc(frag_coord));
    let view_z = position_world_to_view(world_pos).z;
    let is_ortho = view.clip_from_view[3].w == 1.0;
    let v = pbr_functions::calculate_view(vec4<f32>(world_pos, 1.0), is_ortho);

    let sss_tint = leaf_tint(base_color, metallic);

    let receives_shadows = (flags & DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u;
    var sun_trans = vec3<f32>(0.0);
    for (var i = 0u; i < lights.n_directional_lights; i++) {
        sun_trans += sun_through_leaf(i, world_pos, n, v, view_z, receives_shadows, in.position.xy);
    }

    // Transmitted sky light from the back/zenith hemisphere (works with Patina on and off).
    var sky_trans = vec3<f32>(0.0);
    @if(ENVIRONMENT_MAP) {
        let back_sky_dir = normalize(mix(-n, vec3<f32>(0.0, 0.0, 1.0), 0.5));
        var sky_input: LightingInput;
        sky_input.diffuse_color = vec3<f32>(1.0);
        sky_input.layers[LAYER_BASE].NdotV = 1.0;
        sky_input.P = world_pos;
        sky_input.layers[LAYER_BASE].N = back_sky_dir;
        sky_input.V = v;
        sky_input.layers[LAYER_BASE].R = back_sky_dir;
        sky_input.layers[LAYER_BASE].perceptual_roughness = 1.0;
        sky_input.layers[LAYER_BASE].roughness = 1.0;
        sky_input.metallic = 0.0;
        sky_input.F0_dielectric = vec3<f32>(0.0);
        sky_input.F0_metallic = vec3<f32>(0.0);
        sky_input.F_ab = vec2<f32>(0.1);
        @if(STANDARD_MATERIAL_CLEARCOAT) {
            sky_input.clearcoat_strength = 0.0;
            sky_input.layers[LAYER_CLEARCOAT].NdotV = 0.0;
            sky_input.layers[LAYER_CLEARCOAT].N = back_sky_dir;
            sky_input.layers[LAYER_CLEARCOAT].R = vec3<f32>(0.0);
            sky_input.layers[LAYER_CLEARCOAT].perceptual_roughness = 0.0;
            sky_input.layers[LAYER_CLEARCOAT].roughness = 0.0;
        }
        let cluster_index = clustering::view_fragment_cluster_index(in.position.xy, view_z, is_ortho);
        var cluster_ranges = clustering::unpack_clusterable_object_index_ranges(cluster_index);
        let env_light = environment_map::environment_map_light(&sky_input, &cluster_ranges, false);
        sky_trans = env_light.diffuse;
    } @else {
        sky_trans = foliage_sss.sky_fallback.rgb;
    }

    let transmitted = (sun_trans + sky_trans * (0.35 * occlusion)) * sss_tint * subsurface;
    var out_color = vec4<f32>(transmitted * view.exposure, 0.0);

    @if(DISTANCE_FOG)
    if (flags & DEFERRED_FLAGS_FOG_ENABLED_BIT) != 0u {
        let f0 = pbr_functions::apply_fog(fog, vec4<f32>(0.0, 0.0, 0.0, 1.0), world_pos, view.world_position.xyz, in.position.xy).rgb;
        let f1 = pbr_functions::apply_fog(fog, vec4<f32>(out_color.rgb, 1.0), world_pos, view.world_position.xyz, in.position.xy).rgb;
        out_color = vec4<f32>(max(f1 - f0, vec3<f32>(0.0)), 0.0);
    }

    return out_color;
}
