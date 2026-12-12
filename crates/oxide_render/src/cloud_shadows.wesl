// Ombre delle nuvole a terra (vedi `clouds.rs`): una "light function" sul
// sole nel percorso deferred.
//
// Dopo la luce deferred (e il GI di Patina) ogni pixel ricalcola dal G-buffer
// il contributo del primo sole, con le sue ombre, come fa Bevy, e ne toglie la
// parte che le nuvole fermano: la luce del cielo, il GI e le altre luci
// restano. La copertura si legge dalla mappa d'ombra generata da
// `clouds.wesl::shadow_map` nello stesso frame.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{view, lights, deferred_prepass_texture};
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
import bevy_pbr::render::mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT;
import bevy_pbr::render::pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT;
import bevy_pbr::render::pbr_lighting as lighting;
import bevy_pbr::render::shadows::fetch_directional_shadow;
import bevy_pbr::deferred::functions::pbr_input_from_deferred_gbuffer;
import package::clouds::Clouds;

@group(1) @binding(0) var<uniform> clouds: Clouds;
@group(1) @binding(1) var shadow_texture: texture_2d<f32>;
@group(1) @binding(2) var shadow_sampler: sampler;
@group(1) @binding(3) var source: texture_2d<f32>;
// La profondità del prepass: fuori da WebGL il G-buffer non la porta.
@group(1) @binding(4) var depth_texture: texture_depth_2d;

/// Come in `clouds.wesl`.
const SHADOW_MAP_SIZE: f32 = 512.0;

/// Quanta luce del sole passa le nuvole sopra `p` (1 fuori dalla mappa).
fn cloud_transmittance(p: vec3<f32>, l: vec3<f32>) -> f32 {
    if l.z <= 0.01 {
        return 1.0;
    }
    let texel = clouds.shadow.x / SHADOW_MAP_SIZE;
    let center = floor(view.world_position.xy / texel) * texel;
    // The point carried along the sun onto the z = 0 plane of the map.
    let q = p.xy - l.xy * (p.z / l.z);
    let uv = (q - center) / clouds.shadow.x + 0.5;
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    if edge <= 0.0 {
        return 1.0;
    }
    let transmittance = textureSampleLevel(shadow_texture, shadow_sampler, uv, 0.0).r;
    // Verso il bordo della mappa l'ombra sfuma invece di finire di colpo.
    return mix(1.0, transmittance, smoothstep(0.0, 0.1, edge));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let color = textureLoad(source, pixel, 0);
    if lights.n_directional_lights == 0u {
        return color;
    }
    let gbuffer = textureLoad(deferred_prepass_texture, pixel, 0);
    let depth = textureLoad(depth_texture, pixel, 0);
    // Cielo: niente superficie.
    if depth <= 0.0 {
        return color;
    }
    let pbr = pbr_input_from_deferred_gbuffer(vec4(in.position.xy, depth, 0.0), gbuffer);
    if (pbr.material.flags & STANDARD_MATERIAL_FLAGS_UNLIT_BIT) != 0u {
        return color;
    }
    let light = &lights.directional_lights[0];
    let blocked = (1.0 - cloud_transmittance(pbr.world_position.xyz, (*light).direction_to_light.xyz)) * clouds.shadow.y;
    if blocked <= 0.001 {
        return color;
    }

    // Il sole come in `apply_pbr_lighting` di Bevy.
    let N = pbr.N;
    let V = pbr.V;
    let NdotV = max(dot(N, V), 0.0001);
    let perceptual_roughness = pbr.material.perceptual_roughness;
    var input: lighting::LightingInput;
    input.layers[0].NdotV = NdotV;
    input.layers[0].N = N;
    input.layers[0].R = reflect(-V, N);
    input.layers[0].perceptual_roughness = perceptual_roughness;
    input.layers[0].roughness = lighting::perceptualRoughnessToRoughness(perceptual_roughness);
    input.P = pbr.world_position.xyz;
    input.V = V;
    // `calculate_diffuse_color` e `calculate_F0_dielectric` di `pbr_functions`.
    input.diffuse_color = pbr.material.base_color.rgb * (1.0 - pbr.material.metallic)
        * (1.0 - pbr.material.specular_transmission) * (1.0 - pbr.material.diffuse_transmission);
    input.metallic = pbr.material.metallic;
    input.F0_dielectric = 0.16 * pbr.material.reflectance * pbr.material.reflectance;
    input.F0_metallic = pbr.material.base_color.rgb;
    input.F_ab = lighting::F_AB(perceptual_roughness, NdotV);

    var shadow = 1.0;
    if (pbr.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u
        && ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        let view_z = dot(vec4(view.view_from_world[0].z, view.view_from_world[1].z, view.view_from_world[2].z, view.view_from_world[3].z), pbr.world_position);
        shadow = fetch_directional_shadow(0u, pbr.world_position, pbr.world_normal, view_z, in.position.xy);
    }
    let sun = lighting::directional_light(0u, &input, true) * shadow * view.exposure;
    return vec4(max(color.rgb - sun * blocked, vec3(0.0)), color.a);
}
