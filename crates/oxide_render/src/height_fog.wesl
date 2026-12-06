// Nebbia d'altezza volumetrica (vedi `height_fog.rs`).
//
// La densità a quota y è `density * exp(-falloff * (y - base))`, con la
// crescita sotto la base limitata a `max_growth`. Il raggio della camera si
// divide in tratti più fitti vicino alla camera; per ogni tratto:
// - spessore ottico: l'integrale esatto della densità lungo il tratto;
// - luce diffusa verso la camera: sole (ombra dalle cascate, fase di
//   Henyey-Greenstein, attenuazione analitica fra il punto e il sole) più
//   ambiente uniforme, per l'albedo della nebbia;
// - l'integrazione del tratto conserva l'energia: (1 - exp(-τ)) · luce.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view};
import bevy_pbr::render::mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT;
import bevy_pbr::render::shadow_sampling::sample_shadow_map_hardware;
import bevy_pbr::render::shadows::{get_cascade_index, world_to_directional_light_local};
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};

struct HeightFog {
    color: vec4<f32>,
    ambient: vec4<f32>,
    // density, base_height, falloff, distance
    shape: vec4<f32>,
    // anisotropia, intensità del sole, tratti, crescita massima sotto la base
    lighting: vec4<f32>,
}

@group(1) @binding(0) var<uniform> fog: HeightFog;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;

const FRAC_1_4_PI: f32 = 0.07957747154594767;
const FRAC_1_PI: f32 = 0.3183098861837907;

/// exp(-falloff · (y - base)), con la crescita sotto la base limitata.
fn profile(y: f32) -> f32 {
    return exp(min(-fog.shape.z * (y - fog.shape.y), log(fog.lighting.w)));
}

/// Spessore ottico di un tratto lungo `length` fra le quote `y0` e `y1`.
fn optical_depth(y0: f32, y1: f32, length: f32) -> f32 {
    let density = fog.shape.x;
    let falloff = fog.shape.z;
    let dy = y1 - y0;
    if abs(falloff * dy) < 1e-3 {
        return density * profile(0.5 * (y0 + y1)) * length;
    }
    // ∫ exp(-f (y0 + dy t - b)) dt su [0, 1], per la lunghezza. Con la crescita
    // limitata l'integrale è un'approssimazione sotto la base: basta.
    return density * length * (profile(y0) - profile(y1)) / (falloff * dy);
}

/// Spessore ottico da quota `y` verso il sole, fino all'infinito.
fn sun_optical_depth(y: f32, sun_up: f32) -> f32 {
    // Col sole basso il cammino nella nebbia è lunghissimo: si limita il seno.
    return fog.shape.x * profile(y) / (fog.shape.z * max(sun_up, 0.02));
}

fn henyey_greenstein(cos_theta: f32) -> f32 {
    let g = fog.lighting.x;
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return FRAC_1_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// Quanto del sole arriva al punto: 1 fuori dalle cascate.
fn sun_visibility(world: vec3<f32>, view_z: f32) -> f32 {
    let light = &lights.directional_lights[0];
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u {
        return 1.0;
    }
    let cascade = get_cascade_index(0u, view_z);
    if cascade >= (*light).num_cascades {
        return 1.0;
    }
    let offset = (*light).shadow_depth_bias * (*light).direction_to_light.xyz;
    let local = world_to_directional_light_local(0u, cascade, vec4(world + offset, 1.0));
    if local.w == 0.0 {
        return 1.0;
    }
    return sample_shadow_map_hardware(local.xy, local.z, i32((*light).depth_texture_base_index + cascade));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let frag = in.position;
    let depth = textureLoad(depth_texture, vec2<i32>(frag.xy), 0);
    let camera = view.world_position;
    let ndc = frag_coord_to_ndc(vec4(frag.xy, 1.0, 1.0)).xy;
    // Il punto sul piano vicino dà la direzione anche dove non c'è geometria.
    let near = position_ndc_to_world(vec3(ndc, 1.0));
    let direction = normalize(near - camera);
    var end = fog.shape.w;
    if depth > 0.0 {
        end = min(distance(position_ndc_to_world(vec3(ndc, depth)), camera), end);
    }

    let steps = u32(fog.lighting.z);
    let has_sun = lights.n_directional_lights > 0u;
    var sun_color = vec3(0.0);
    var sun_direction = vec3(0.0, 1.0, 0.0);
    var phase = 0.0;
    if has_sun {
        let light = &lights.directional_lights[0];
        sun_color = (*light).color.rgb * view.exposure * fog.lighting.y;
        sun_direction = (*light).direction_to_light.xyz;
        phase = henyey_greenstein(dot(sun_direction, direction));
    }
    // Il cielo ambiente come radianza uniforme: E / π, con la fase isotropa
    // che integra a 1 sulla sfera.
    let ambient = fog.ambient.rgb * FRAC_1_PI * view.exposure;

    // Tratti quadratici: t_i = end · (i / n)², spostati di un rumore per pixel.
    let jitter = interleaved_gradient_noise(frag.xy, globals.frame_count);
    var transmittance = 1.0;
    var light = vec3(0.0);
    var t0 = 0.0;
    for (var i = 0u; i < steps; i += 1u) {
        let s = (f32(i) + jitter) / f32(steps);
        var t1 = end * s * s;
        if i + 1u == steps {
            t1 = end;
        }
        if t1 <= t0 {
            continue;
        }
        let y0 = camera.y + direction.y * t0;
        let y1 = camera.y + direction.y * t1;
        let tau = optical_depth(y0, y1, t1 - t0);
        let mid = camera + direction * (0.5 * (t0 + t1));
        var incoming = ambient;
        if has_sun {
            // La profondità di vista del punto, per scegliere la cascata.
            let view_z = (view.view_from_world * vec4(mid, 1.0)).z;
            let sun = sun_visibility(mid, view_z) * exp(-sun_optical_depth(mid.y, sun_direction.y));
            incoming += sun_color * phase * sun;
        }
        let absorbed = 1.0 - exp(-tau);
        light += transmittance * absorbed * incoming;
        transmittance *= 1.0 - absorbed;
        t0 = t1;
        if transmittance < 0.002 {
            break;
        }
    }
    return vec4(light * fog.color.rgb, 1.0 - transmittance);
}
