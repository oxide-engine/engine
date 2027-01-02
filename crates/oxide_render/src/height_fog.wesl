// Volumetric height fog (see `height_fog.rs`).
//
// The density at height z is `density * exp(-falloff * (z - base))`, with the
// growth below the base capped at `max_growth`. The camera ray goes all the
// way to the surface (or out of the fog, on the sky) in segments:
// - the march: `steps` segments, denser near the camera, up to where the sun
//   shadows end (local lights and shadow shafts live there);
// - the tail: a few segments growing geometrically from there to the end of
//   the ray, so distant terrain and the horizon fade with no edge.
// For each segment:
// - optical depth: the exact integral of the density along it (closed form,
//   cap included), so even kilometre-long segments are right;
// - light scattered towards the camera, taken where the segment's fog is: the
//   sun (cascade shadow, Henyey-Greenstein phase, analytic attenuation between
//   the point and the sun, cloud shadow), the clustered point and spot lights
//   (march only, with their shadows and the pictures of the spots, no fog
//   attenuation between light and point) and a uniform ambient, times the fog albedo;
// - the segment integration conserves energy: (1 - exp(-τ)) · light.

import package::sun_light::sun_index;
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
@if(LIGHT_TEXTURES)
import bevy_pbr::render::pbr_lighting::spot_light_picture;
import bevy_render::maths::orthonormalize;
import bevy_pbr::render::shadows::{get_cascade_index, world_to_directional_light_local, vsm_is_virtual, vsm_point_shadow};
@if(VIRTUAL_SUN)
import bevy_pbr::render::shadows::{vsm_ray, vsm_ray_shadow};
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};

struct HeightFog {
    color: vec4<f32>,
    ambient: vec4<f32>,
    // density, base_height, falloff, free
    shape: vec4<f32>,
    // anisotropy, sun intensity, march steps, max growth below the base
    lighting: vec4<f32>,
    // point and spot light intensity, cloud shadow strength, cloud shadow
    // map side in metres, free
    local: vec4<f32>,
}

@group(2) @binding(0) var<uniform> fog: HeightFog;

@if(MULTISAMPLED)
@group(2) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(2) @binding(1) var depth_texture: texture_depth_2d;
// The cloud shadow map (how much sun the clouds let through, see
// `clouds.wesl::shadow_map`) or a white texture without clouds.
@group(2) @binding(2) var cloud_shadow: texture_2d<f32>;
@group(2) @binding(3) var cloud_sampler: sampler;

/// As in `clouds.wesl`.
const CLOUD_SHADOW_MAP_SIZE: f32 = 512.0;

/// The sun the clouds let through at `p`: the point is carried along the sun
/// onto the z = 0 plane of the map, as for the ground shadows.
fn cloud_transmittance(p: vec3<f32>, l: vec3<f32>) -> f32 {
    let strength = fog.local.y;
    let extent = fog.local.z;
    if strength <= 0.0 || l.z <= 0.01 {
        return 1.0;
    }
    let texel = extent / CLOUD_SHADOW_MAP_SIZE;
    let center = floor(view.world_position.xy / texel) * texel;
    let q = p.xy - l.xy * (p.z / l.z);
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
/// Where most march segments go, in metres.
const NEAR_RANGE: f32 = 64.0;
/// How far the march goes without a shadowed sun, in metres; with one, it goes
/// to the end of the last cascade (within `MAX_MARCH_RANGE`).
const UNSHADOWED_MARCH_RANGE: f32 = 256.0;
const MAX_MARCH_RANGE: f32 = 2000.0;
/// Segments of the analytic tail, from the end of the march to the end of the ray.
const TAIL_STEPS: u32 = 6u;
/// Above `base + FOG_TOP / falloff` the density is under e^-16 of the base:
/// a sky ray ends there.
const FOG_TOP: f32 = 16.0;
/// The longest ray, in metres: sky rays that never leave the fog (level or
/// pointing down) end here, past any horizon.
const MAX_RAY: f32 = 1.0e6;

/// exp(-falloff · (height - base)), with the growth below the base capped.
fn profile(height: f32) -> f32 {
    return exp(min(-fog.shape.z * (height - fog.shape.y), log(fog.lighting.w)));
}

/// Below this height the profile is capped at `max_growth`.
fn cap_height() -> f32 {
    return fog.shape.y - log(fog.lighting.w) / fog.shape.z;
}

/// ∫ profile(z) dz from `lo` to `hi` (lo ≤ hi), exact: constant below the cap,
/// exponential above it.
fn profile_integral(lo: f32, hi: f32) -> f32 {
    let cap = cap_height();
    let below = clamp(cap - lo, 0.0, hi - lo) * fog.lighting.w;
    if hi <= cap {
        return below;
    }
    return below + (profile(max(lo, cap)) - profile(hi)) / fog.shape.z;
}

/// The fog of a segment between heights `z0` and `z1`, `length` long:
/// x = optical depth, y = where along it (0..1) the density equals its mean,
/// the point that stands for the segment when it is lit.
fn segment_fog(z0: f32, z1: f32, length: f32) -> vec2<f32> {
    let density = fog.shape.x;
    let falloff = fog.shape.z;
    let lo = min(z0, z1);
    let hi = max(z0, z1);
    if falloff * (hi - lo) < 1e-3 {
        return vec2(density * profile(0.5 * (z0 + z1)) * length, 0.5);
    }
    let mean = profile_integral(lo, hi) / (hi - lo);
    let height = clamp(fog.shape.y - log(max(mean, 1e-30)) / falloff, lo, hi);
    return vec2(density * mean * length, (height - z0) / (z1 - z0));
}

/// Optical depth from `height` towards the sun, to infinity.
fn sun_optical_depth(height: f32, sun_up: f32) -> f32 {
    // With a low sun the path through the fog is very long: the sine is clamped.
    return fog.shape.x * profile_integral(height, max(height, cap_height()) + FOG_TOP / fog.shape.z) / max(sun_up, 0.02);
}

/// How far the march goes: to the end of the sun's shadows, where the light
/// stops changing quickly along the ray.
fn march_range() -> f32 {
    if lights.n_directional_lights == 0u {
        return UNSHADOWED_MARCH_RANGE;
    }
    let light = &lights.directional_lights[sun_index()];
    // A sun with a virtual shadow map has shadows as far as one sees.
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u && vsm_is_virtual((*light).shadow_depth_bias) {
        return MAX_MARCH_RANGE;
    }
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u || (*light).num_cascades == 0u {
        return UNSHADOWED_MARCH_RANGE;
    }
    return clamp((*light).cascades[(*light).num_cascades - 1u].far_bound, 2.0 * NEAR_RANGE, MAX_MARCH_RANGE);
}

/// Where a ray that hits nothing leaves the fog (0 if it never enters it).
fn sky_ray_end(camera_height: f32, direction_up: f32) -> f32 {
    let top = max(fog.shape.y, cap_height()) + FOG_TOP / fog.shape.z;
    if direction_up > 1e-4 {
        return clamp((top - camera_height) / direction_up, 0.0, MAX_RAY);
    }
    return select(MAX_RAY, 0.0, camera_height >= top && direction_up >= 0.0);
}

fn henyey_greenstein(cos_theta: f32) -> f32 {
    let g = fog.lighting.x;
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return FRAC_1_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// How much of the sun reaches the point: 1 outside the cascades. (When the only sun has a virtual
/// shadow map, `VirtualShadows::has_the_sun_of`, the march asks the pages by itself, without this:
/// inside it code that never runs costs as much as code that does.)
fn sun_visibility(world: vec3<f32>, view_z: f32) -> f32 {
    let light = &lights.directional_lights[sun_index()];
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u {
        return 1.0;
    }
    if vsm_is_virtual((*light).shadow_depth_bias) {
        return vsm_point_shadow(world);
    }
    let cascade = get_cascade_index(sun_index(), view_z);
    if cascade >= (*light).num_cascades {
        return 1.0;
    }
    let offset = (*light).shadow_depth_bias * (*light).direction_to_light.xyz;
    let local = world_to_directional_light_local(sun_index(), cascade, vec4(world + offset, 1.0));
    if local.w == 0.0 {
        return 1.0;
    }
    return sample_shadow_map_hardware(local.xy, local.z, i32((*light).depth_texture_base_index + cascade));
}

/// The light of the cluster's point and spot lights that reaches `world`
/// (with their shadows and the phase towards `direction`), already for the exposure.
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
            // A segment stands for some of the beam: the picture is read as if it were 64 texels
            // wide, when it has mips, and the grain of the march does not grow with its detail.
            @if(LIGHT_TEXTURES)
            attenuation *= spot_light_picture(light_id, world, 2.0 * (*light).spot_light_tan_angle * sqrt(distance_square) / 64.0);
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

/// Shadow of a point light without normal (like Bevy's volumetric fog).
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

/// Shadow of a spot without normal.
fn spot_shadow(light_id: u32, world: vec3<f32>, frag: vec2<f32>, spot_dir: vec3<f32>) -> f32 {
    let light = &clustered_lights.data[light_id];
    let surface_to_light = (*light).position_radius.xyz - world;
    let offset_position = -surface_to_light + (*light).shadow_depth_bias * normalize(surface_to_light);
    let projected = offset_position * orthonormalize(-spot_dir);
    // Never zero: level with the light, or behind it, there is nothing to divide by.
    let away = max(-projected.z, 1e-4);
    let f_div_minus_z = 1.0 / ((*light).spot_light_tan_angle * away);
    let uv = projected.xy * f_div_minus_z * vec2(0.5, -0.5) + vec2(0.5);
    // 0.1 as Bevy's POINT_LIGHT_NEAR_Z.
    let depth = 0.1 / away;
    return sample_shadow_map(uv, depth, i32(light_id) + lights.spot_light_shadowmap_offset, frag, SPOT_SHADOW_TEXEL_SIZE);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let frag = in.position;
    let depth = textureLoad(depth_texture, vec2<i32>(frag.xy), 0);
    let camera = view.world_position;
    let ndc = frag_coord_to_ndc(vec4(frag.xy, 1.0, 1.0)).xy;
    // The point on the near plane gives the direction where there is no geometry too.
    let near = position_ndc_to_world(vec3(ndc, 1.0));
    let direction = normalize(near - camera);
    // The ray goes to the surface, or out of the fog on the sky.
    var end: f32;
    if depth > 0.0 {
        end = distance(position_ndc_to_world(vec3(ndc, depth)), camera);
    } else {
        end = sky_ray_end(camera.z, direction.z);
    }
    if end <= 0.0 {
        return vec4(0.0);
    }

    let steps = u32(fog.lighting.z);
    let has_sun = lights.n_directional_lights > 0u;
    var sun_color = vec3(0.0);
    var sun_direction = vec3(0.0, 0.0, 1.0);
    var phase = 0.0;
    if has_sun {
        let light = &lights.directional_lights[sun_index()];
        sun_color = (*light).color.rgb * view.exposure * fog.lighting.y;
        sun_direction = (*light).direction_to_light.xyz;
        phase = henyey_greenstein(dot(sun_direction, direction));
    }
    // The ambient sky as a uniform radiance: E / π, with the isotropic phase
    // integrating to 1 over the sphere.
    let ambient = fog.ambient.rgb * FRAC_1_PI * view.exposure;

    // The march: three quarters of the segments, quadratic (t_i = near · (i / n)²),
    // in the first NEAR_RANGE metres where the light changes (spot cones,
    // shadows); the rest, linear, to the end of the sun's shadows. The segment
    // edges move by a per-pixel noise. Then the tail, to `end`.
    let jitter = interleaved_gradient_noise(frag.xy, globals.frame_count);
    let march_end = min(end, march_range());
    let near_end = min(march_end, NEAR_RANGE);
    let has_far = march_end > near_end + 1.0;
    let near_steps = select(steps, steps - max(steps / 4u, 1u), has_far);
    let has_tail = end > march_end * 1.01 + 1.0;
    let total = steps + select(0u, TAIL_STEPS, has_tail);
    // The tail segments grow by the same ratio from `march_end` to `end`.
    let tail_ratio = pow(end / max(march_end, 1.0), 1.0 / f32(TAIL_STEPS));
    @if(VIRTUAL_SUN)
    let ray = vsm_ray(camera, direction);
    var transmittance = 1.0;
    var light = vec3(0.0);
    var t0 = 0.0;
    for (var i = 0u; i < total; i += 1u) {
        var t1: f32;
        if i < near_steps {
            let s = (f32(i) + jitter) / f32(near_steps);
            t1 = select(near_end * s * s, near_end, i + 1u == near_steps);
        } else if i < steps {
            let s = (f32(i - near_steps) + jitter) / f32(steps - near_steps);
            t1 = select(near_end + (march_end - near_end) * s, march_end, i + 1u == steps);
        } else {
            t1 = select(t0 * tail_ratio, end, i + 1u == total);
        }
        if t1 <= t0 {
            continue;
        }
        let z0 = camera.z + direction.z * t0;
        let z1 = camera.z + direction.z * t1;
        let segment = segment_fog(z0, z1, t1 - t0);
        let tau = segment.x;
        if tau > 1e-6 {
            // The segment is lit where its fog is (the middle of a level one).
            let away = mix(t0, t1, segment.y);
            let point = camera + direction * away;
            var incoming = ambient;
            // The view depth of the point: sun cascade and light cluster.
            let view_z = (view.view_from_world * vec4(point, 1.0)).z;
            if fog.local.x > 0.0 && i < steps {
                incoming += local_lights(point, view_z, frag.xy, direction);
            }
            if has_sun {
                @if(VIRTUAL_SUN)
                let seen = vsm_ray_shadow(ray, away);
                @else
                let seen = sun_visibility(point, view_z);
                let sun = seen * exp(-sun_optical_depth(point.z, sun_direction.z)) * cloud_transmittance(point, sun_direction);
                incoming += sun_color * phase * sun;
            }
            let absorbed = 1.0 - exp(-tau);
            light += transmittance * absorbed * incoming;
            transmittance *= 1.0 - absorbed;
        }
        t0 = t1;
        if transmittance < 0.002 {
            break;
        }
    }
    return vec4(light * fog.color.rgb, 1.0 - transmittance);
}
