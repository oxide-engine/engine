// Nebbia d'altezza volumetrica (vedi `height_fog.rs`).
//
// La densità a quota y è `density * exp(-falloff * (y - base))`, con la
// crescita sotto la base limitata a `max_growth`. Il raggio della camera si
// divide in tratti più fitti vicino alla camera; per ogni tratto:
// - spessore ottico: l'integrale esatto della densità lungo il tratto;
// - luce diffusa verso la camera: sole (ombra dalle cascate, fase di
//   Henyey-Greenstein, attenuazione analitica fra il punto e il sole), luci
//   puntiformi e spot del cluster (con le loro ombre, senza attenuazione
//   della nebbia fra luce e punto) più ambiente uniforme, per l'albedo della
//   nebbia;
// - l'integrazione del tratto conserva l'energia: (1 - exp(-τ)) · luce.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view, clustered_lights};
import bevy_pbr::render::mesh_view_types::{
    DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE,
};
import bevy_pbr::render::shadow_sampling::{sample_shadow_map_hardware, sample_shadow_cubemap, sample_shadow_map, SPOT_SHADOW_TEXEL_SIZE};
import bevy_pbr::render::clustered_forward as clustering;
import bevy_pbr::render::pbr_lighting::getDistanceAttenuation;
import bevy_render::maths::orthonormalize;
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
    // intensità delle luci puntiformi e spot, libero ×3
    local: vec4<f32>,
}

@group(1) @binding(0) var<uniform> fog: HeightFog;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;
// The cloud shadow map (how much sun the clouds let through, see
// `clouds.wesl::shadow_map`) or a white texture without clouds.
@group(1) @binding(2) var cloud_shadow: texture_2d<f32>;
@group(1) @binding(3) var cloud_sampler: sampler;

/// As in `clouds.wesl`.
const CLOUD_SHADOW_MAP_SIZE: f32 = 512.0;

/// The sun the clouds let through at `p`: the point is carried along the sun
/// onto the y = 0 plane of the map, as for the ground shadows.
fn cloud_transmittance(p: vec3<f32>, l: vec3<f32>) -> f32 {
    let strength = fog.local.y;
    let extent = fog.local.z;
    if strength <= 0.0 || l.y <= 0.01 {
        return 1.0;
    }
    let texel = extent / CLOUD_SHADOW_MAP_SIZE;
    let center = floor(view.world_position.xz / texel) * texel;
    let q = p.xz - l.xz * (p.y / l.y);
    let uv = (q - center) / extent + 0.5;
    let edge = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
    if edge <= 0.0 {
        return 1.0;
    }
    let transmittance = textureSampleLevel(cloud_shadow, cloud_sampler, uv, 0.0).r;
    return mix(1.0, mix(1.0, transmittance, strength), smoothstep(0.0, 0.1, edge));
}

const FRAC_1_4_PI: f32 = 0.07957747154594767;
const FRAC_1_PI: f32 = 0.3183098861837907;
/// Fin dove si concentrano i tratti, in metri.
const NEAR_RANGE: f32 = 64.0;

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

/// La luce delle luci puntiformi e spot del cluster che arriva in `world`
/// (con le loro ombre e la fase verso `direction`), già per l'esposizione.
fn local_lights(world: vec3<f32>, view_z: f32, frag: vec2<f32>, direction: vec3<f32>) -> vec3<f32> {
    let is_orthographic = view.clip_from_view[3].w == 1.0;
    let cluster = clustering::view_fragment_cluster_index(frag, view_z, is_orthographic);
    let ranges = clustering::unpack_clusterable_object_index_ranges(cluster);
    var total = vec3(0.0);
    for (var i = ranges.first_point_light_index_offset; i < ranges.first_rect_light_index_offset; i += 1u) {
        let light_id = clustering::get_clusterable_object_id(i);
        let light = &clustered_lights.data[light_id];
        let to_light = (*light).position_radius.xyz - world;
        let distance_square = dot(to_light, to_light);
        var attenuation = getDistanceAttenuation(distance_square, (*light).color_inverse_square_range.w);
        if attenuation <= 0.0 {
            continue;
        }
        let L = to_light * inverseSqrt(max(distance_square, 1e-8));
        let shadows = ((*light).flags & POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u;
        if i < ranges.first_spot_light_index_offset {
            if shadows {
                attenuation *= point_shadow(light_id, world, frag);
            }
        } else {
            let spot_dir = spot_direction(light_id);
            let cone = saturate(dot(-spot_dir, L) * (*light).light_custom_data.z + (*light).light_custom_data.w);
            attenuation *= cone * cone;
            if attenuation > 0.0 && shadows {
                attenuation *= spot_shadow(light_id, world, frag, spot_dir);
            }
        }
        total += (*light).color_inverse_square_range.rgb * attenuation * henyey_greenstein(dot(L, direction));
    }
    return total * view.exposure * fog.local.x;
}

fn spot_direction(light_id: u32) -> vec3<f32> {
    let light = &clustered_lights.data[light_id];
    var spot_dir = vec3<f32>((*light).light_custom_data.x, 0.0, (*light).light_custom_data.y);
    spot_dir.y = sqrt(max(0.0, 1.0 - spot_dir.x * spot_dir.x - spot_dir.z * spot_dir.z));
    if ((*light).flags & POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE) != 0u {
        spot_dir.y = -spot_dir.y;
    }
    return spot_dir;
}

/// Ombra di una luce puntiforme senza normale (come la nebbia volumetrica di Bevy).
fn point_shadow(light_id: u32, world: vec3<f32>, frag: vec2<f32>) -> f32 {
    let light = &clustered_lights.data[light_id];
    let surface_to_light = (*light).position_radius.xyz - world;
    let a = abs(surface_to_light);
    let distance_to_light = max(a.x, max(a.y, a.z));
    let offset_position = world + (*light).shadow_depth_bias * normalize(surface_to_light);
    let frag_ls = offset_position - (*light).position_radius.xyz;
    let b = abs(frag_ls);
    let major = max(b.x, max(b.y, b.z));
    let zw = -major * (*light).light_custom_data.xy + (*light).light_custom_data.zw;
    return sample_shadow_cubemap(frag_ls * vec3(1.0, 1.0, -1.0), distance_to_light, zw.x / zw.y, light_id, frag);
}

/// Ombra di una spot senza normale.
fn spot_shadow(light_id: u32, world: vec3<f32>, frag: vec2<f32>, spot_dir: vec3<f32>) -> f32 {
    let light = &clustered_lights.data[light_id];
    let surface_to_light = (*light).position_radius.xyz - world;
    let offset_position = -surface_to_light + (*light).shadow_depth_bias * normalize(surface_to_light);
    let projected = offset_position * orthonormalize(-spot_dir);
    let f_div_minus_z = 1.0 / ((*light).spot_light_tan_angle * -projected.z);
    let uv = projected.xy * f_div_minus_z * vec2(0.5, -0.5) + vec2(0.5);
    // 0.1 come POINT_LIGHT_NEAR_Z di Bevy.
    let depth = 0.1 / -projected.z;
    return sample_shadow_map(uv, depth, i32(light_id) + lights.spot_light_shadowmap_offset, frag, SPOT_SHADOW_TEXEL_SIZE);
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

    // Tre quarti dei tratti, quadratici (t_i = near · (i / n)²), nei primi
    // NEAR_RANGE metri dove la luce cambia (coni delle spot, ombre); il resto,
    // lineare, fino a `end`: oltre conta soprattutto lo spessore ottico, che è
    // esatto. Il bordo dei tratti si sposta di un rumore per pixel.
    let jitter = interleaved_gradient_noise(frag.xy, globals.frame_count);
    let near_end = min(end, NEAR_RANGE);
    let has_far = end > near_end + 1.0;
    let near_steps = select(steps, steps - max(steps / 4u, 1u), has_far);
    var transmittance = 1.0;
    var light = vec3(0.0);
    var t0 = 0.0;
    for (var i = 0u; i < steps; i += 1u) {
        var t1: f32;
        if i < near_steps {
            let s = (f32(i) + jitter) / f32(near_steps);
            t1 = select(near_end * s * s, near_end, i + 1u == near_steps);
        } else {
            let s = (f32(i - near_steps) + jitter) / f32(steps - near_steps);
            t1 = select(near_end + (end - near_end) * s, end, i + 1u == steps);
        }
        if t1 <= t0 {
            continue;
        }
        let y0 = camera.y + direction.y * t0;
        let y1 = camera.y + direction.y * t1;
        let tau = optical_depth(y0, y1, t1 - t0);
        let mid = camera + direction * (0.5 * (t0 + t1));
        var incoming = ambient;
        // La profondità di vista del punto: cascata del sole e cluster delle luci.
        let view_z = (view.view_from_world * vec4(mid, 1.0)).z;
        if fog.local.x > 0.0 {
            incoming += local_lights(mid, view_z, frag.xy, direction);
        }
        if has_sun {
            let sun = sun_visibility(mid, view_z) * exp(-sun_optical_depth(mid.y, sun_direction.y)) * cloud_transmittance(mid, sun_direction);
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
