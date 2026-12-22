// Volumetric clouds (see `clouds.rs`).
//
// The ray of each pixel crosses the layer between two spheres concentric
// with the Earth; at each sample:
// - density: coverage from a wide slice of the noise, Perlin-Worley shape
//   eroded by the Worley, height profile that changes with the cloud type (low and
//   flat where the coverage is scarce, tower-like where it is full) and irregular base,
//   like the profile and the "floor variation" of Ultra Dynamic Sky; details on the
//   edges only up close;
// - sun: six samples towards the sun for the shadow of the clouds themselves;
//   single scattering with the two-lobe phase, multiple as an almost
//   uniform light (E / π) that penetrates four times more;
// - sky: uniform light of its color as a fraction of the sun, brighter above;
// - atmosphere: the sun goes through the transmittance of Bevy's atmosphere (the
//   clouds warm up at sunset, as in Unreal);
// - integration: (1 - exp(-σ·dt)) · light, like the height fog.

import package::sun_light::sun_index;
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view};
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import bevy_pbr::render::mesh_view_bindings as view_bindings;
import bevy_pbr::atmosphere::functions::clamp_to_surface;
import bevy_pbr::atmosphere::bruneton_functions::transmittance_lut_r_mu_to_uv;

struct Clouds {
    // albedo, w = extinction per metre at density 1
    color: vec4<f32>,
    // base height, thickness, coverage, maximum distance
    layer: vec4<f32>,
    // 1 / size of the shapes, 1 / size of the details, strength of the details, samples
    shape: vec4<f32>,
    // way the wind has carried the clouds (x, y, metres), sun intensity, multiple scattering
    lighting: vec4<f32>,
    // color of the sky for its intensity (as a fraction of the sun)
    ambient: vec4<f32>,
    // side of the shadow map (m), strength of the ground shadows
    shadow: vec4<f32>,
}

@group(1) @binding(0) var<uniform> clouds: Clouds;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;

@group(1) @binding(2) var noise: texture_3d<f32>;
@group(1) @binding(3) var noise_sampler: sampler;

/// The Earth radius of Bevy's atmosphere: its centre is at (0, 0, −R).
const EARTH_RADIUS: f32 = 6360000.0;
const FRAC_1_4_PI: f32 = 0.07957747154594767;
const FRAC_1_PI: f32 = 0.3183098861837907;
const LIGHT_STEPS: u32 = 6u;
/// Side in texels of the shadow map (`SHADOW_MAP_SIZE` in `clouds.rs`).
const SHADOW_MAP_SIZE: f32 = 512.0;
const SHADOW_STEPS: u32 = 24u;

fn remap(v: f32, lo: f32, hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    return new_lo + (v - lo) / max(hi - lo, 1e-5) * (new_hi - new_lo);
}

/// The two intersections (ordered) of the ray with the sphere at height `h`, or
/// (-1, -1). Computed without R², which in f32 would lose the metres.
fn ray_shell(o: vec3<f32>, d: vec3<f32>, h: f32) -> vec2<f32> {
    let b = dot(o, d) + EARTH_RADIUS * d.z;
    let c = dot(o, o) + 2.0 * EARTH_RADIUS * (o.z - h) - h * h;
    let disc = b * b - c;
    if disc < 0.0 {
        return vec2(-1.0);
    }
    let s = sqrt(disc);
    // Stable form: q and c / q.
    let q = -(b + select(-s, s, b >= 0.0));
    if abs(q) < 1e-6 {
        return vec2(0.0);
    }
    let t0 = q;
    let t1 = c / q;
    return vec2(min(t0, t1), max(t0, t1));
}

/// Height above the surface of the Earth.
fn altitude(p: vec3<f32>) -> f32 {
    let r = length(vec3(p.x, p.y, p.z + EARTH_RADIUS));
    return (dot(p, p) + 2.0 * EARTH_RADIUS * p.z) / (r + EARTH_RADIUS);
}

/// Density in [0, 1] at `p`, with `h` the relative height in the layer; `detail`
/// is the weight of the details (0 = only the shape, for the shadow and from afar).
fn density(p: vec3<f32>, h: f32, detail: f32) -> f32 {
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    // The noise is read where the wind brought it from, so the clouds go
    // where the wind blows.
    let wind = vec3(-clouds.lighting.xy, 0.0);
    let q = p + wind;
    // The coverage changes from place to place: a large slice of the noise.
    let map = textureSampleLevel(noise, noise_sampler, vec3(q.xy, 0.0) * clouds.shape.x * 0.25 + vec3(0.0, 0.0, 0.5), 0.0);
    let weather = map.r;
    // A sky that is nearly all cloud has no holes left: the places stop mattering.
    let closed = smoothstep(0.75, 1.0, clouds.layer.z);
    let coverage = saturate(mix(clouds.layer.z * mix(0.5, 1.5, weather), 1.0, closed));
    // Cloud type: where the area is cloudier the cumulus rise up to the
    // top of the layer, elsewhere they stay low; the base is not all at the
    // same height.
    let top = mix(0.4, 1.0, saturate(weather * 1.5 - 0.25));
    let base_height = saturate(map.g) * 0.1;
    let profile = saturate(remap(h, base_height, base_height + 0.12, 0.0, 1.0)) * saturate(remap(h, top * 0.3, top, 1.0, 0.0));
    // R is the shape already eroded and equalized: the threshold 1 - coverage leaves
    // about `coverage` of the volume cloudy.
    // A closed sky has some cloud everywhere, also where the shape is empty.
    let shape = textureSampleLevel(noise, noise_sampler, q * clouds.shape.x, 0.0).r;
    let base = max(shape, 0.3 * closed) * profile;
    var d = saturate(remap(base, 1.0 - coverage, 1.0, 0.0, 1.0)) * coverage;
    if detail <= 0.0 || d <= 0.0 {
        return d;
    }
    // Details: frayed at the bottom, cauliflower-like at the top.
    let dn = textureSampleLevel(noise, noise_sampler, (q + wind * 0.5) * clouds.shape.y, 0.0);
    let fine = dn.g * 0.625 + dn.b * 0.25 + dn.a * 0.125;
    let erosion = mix(fine, 1.0 - fine, saturate(h * 4.0)) * clouds.shape.z * detail;
    return saturate(remap(d, erosion, 1.0, 0.0, 1.0));
}

fn relative_height(p: vec3<f32>) -> f32 {
    return (altitude(p) - clouds.layer.x) / clouds.layer.y;
}

/// Optical thickness from the point towards the sun, inside the layer.
fn light_optical_depth(p: vec3<f32>, l: vec3<f32>) -> f32 {
    var tau = 0.0;
    var distance = 0.0;
    for (var j = 0u; j < LIGHT_STEPS; j += 1u) {
        let ds = clouds.layer.y * 0.04 * f32(j + 1u);
        let q = p + l * (distance + 0.5 * ds);
        tau += density(q, relative_height(q), 0.0) * ds;
        distance += ds;
    }
    return tau * clouds.color.w;
}

/// How much of the sun light reaches `p` through the atmosphere: orange
/// at sunset, zero below the horizon. Without Bevy's atmosphere it is 1.
fn sun_transmittance(p: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    var transmittance = vec3(1.0);
    @if(ATMOSPHERE) {
        let atmosphere = view_bindings::atmosphere;
        let position = clamp_to_surface(atmosphere, (atmosphere.world_to_atmosphere * vec4(p, 1.0)).xyz);
        let uv = transmittance_lut_r_mu_to_uv(atmosphere, length(position), dot(l, normalize(position)));
        transmittance = textureSampleLevel(view_bindings::atmosphere_transmittance_texture, view_bindings::atmosphere_transmittance_sampler, uv, 0.0).rgb;
    }
    return transmittance;
}

fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return FRAC_1_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// Two lobes: strongly forward (the halo around the sun) and a little backward.
fn phase(cos_theta: f32, scale: f32) -> f32 {
    return mix(henyey_greenstein(cos_theta, 0.8 * scale), henyey_greenstein(cos_theta, -0.3 * scale), 0.3);
}

/// The centre (x, y) of the shadow map: the camera, in steps of one texel so
/// the shadow does not shimmer when the camera moves.
fn shadow_map_center() -> vec2<f32> {
    let texel = clouds.shadow.x / SHADOW_MAP_SIZE;
    return floor(view.world_position.xy / texel) * texel;
}

/// The shadow map of the clouds: a square around the camera on the z = 0
/// plane; every texel says how much sunlight crosses the layer along the ray
/// that goes from there to the sun. It is read by carrying a point along the
/// sun onto the same plane (`cloud_shadows.wesl`).
@fragment
fn shadow_map(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    if lights.n_directional_lights == 0u {
        return vec4(1.0);
    }
    let l = lights.directional_lights[sun_index()].direction_to_light.xyz;
    if l.z <= 0.01 {
        return vec4(1.0);
    }
    let q = shadow_map_center() + (in.uv - 0.5) * clouds.shadow.x;
    let o = vec3(q, 0.0);
    let t0 = max(ray_shell(o, l, clouds.layer.x).y, 0.0);
    let t1 = ray_shell(o, l, clouds.layer.x + clouds.layer.y).y;
    if t1 <= t0 {
        return vec4(1.0);
    }
    let dt = (t1 - t0) / f32(SHADOW_STEPS);
    var tau = 0.0;
    for (var i = 0u; i < SHADOW_STEPS; i += 1u) {
        let p = o + l * (t0 + (f32(i) + 0.5) * dt);
        tau += density(p, relative_height(p), 0.0) * dt;
    }
    return vec4(exp(-tau * clouds.color.w));
}

/// The clouds of a pixel: premultiplied color, coverage. Where something stands in
/// front of the sky the coverage `c` is written as `-1 - c`: `cloud_resolve.wesl` does
/// not compare those pixels with the sky beside them.
@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let depth = textureLoad(depth_texture, vec2<i32>(in.position.xy), 0);
    let result = march(in.position, depth);
    return select(result, vec4(result.rgb, -1.0 - result.a), depth > 0.0);
}

fn march(frag: vec4<f32>, depth: f32) -> vec4<f32> {
    let camera = view.world_position;
    let ndc = frag_coord_to_ndc(vec4(frag.xy, 1.0, 1.0)).xy;
    let direction = normalize(position_ndc_to_world(vec3(ndc, 1.0)) - camera);

    // The stretch of the ray inside the layer.
    let bottom = clouds.layer.x;
    let top = bottom + clouds.layer.y;
    let height = altitude(camera);
    let inner = ray_shell(camera, direction, bottom);
    let outer = ray_shell(camera, direction, top);
    var t_start = 0.0;
    var t_end = 0.0;
    if height < bottom {
        t_start = inner.y;
        t_end = outer.y;
    } else if height > top {
        t_start = outer.x;
        t_end = select(outer.y, inner.x, inner.x > 0.0);
    } else {
        t_end = select(outer.y, inner.x, inner.x > 0.0);
    }
    t_start = max(t_start, 0.0);
    // In front of nearby geometry there are no clouds.
    if depth > 0.0 {
        t_end = min(t_end, distance(position_ndc_to_world(vec3(ndc, depth)), camera));
    }
    let max_distance = clouds.layer.w;
    t_end = min(t_end, max_distance);
    if t_end <= t_start {
        return vec4(0.0);
    }

    let steps = u32(clouds.shape.w);
    let dt = (t_end - t_start) / f32(steps);
    let jitter = interleaved_gradient_noise(frag.xy, globals.frame_count);

    let has_sun = lights.n_directional_lights > 0u;
    var sun_color = vec3(0.0);
    var sun_direction = vec3(0.0, 0.0, 1.0);
    // The sky as uniform radiance: a fraction of the sun illuminance / π.
    var sky = vec3(0.0);
    if has_sun {
        let light = &lights.directional_lights[sun_index()];
        let sun = (*light).color.rgb * view.exposure;
        sun_color = sun * clouds.lighting.z;
        sun_direction = (*light).direction_to_light.xyz;
        sky = sun * clouds.ambient.rgb * FRAC_1_PI;
    }
    let cos_theta = dot(direction, sun_direction);
    // The atmosphere between the sun and the layer, taken at the ray entry: the
    // sky that lights the clouds fades at the same rate, without
    // changing color.
    let entry = camera + direction * t_start;
    let atmosphere = sun_transmittance(entry, sun_direction);
    sun_color *= atmosphere;
    sky *= dot(atmosphere, vec3(0.2126, 0.7152, 0.0722));

    var transmittance = 1.0;
    var light = vec3(0.0);
    var weighted_distance = 0.0;
    // In the void double steps and only the shape (the "conservative density" of
    // Unreal's clouds); as soon as a cloud is entered one step back and then
    // fine steps with the details.
    var t = t_start + jitter * dt;
    var empty = 0u;
    for (var i = 0u; i < steps * 2u && t < t_end; i += 1u) {
        let p = camera + direction * t;
        let h = relative_height(p);
        if empty >= 3u {
            if density(p, h, 0.0) <= 0.001 {
                t += 2.0 * dt;
                continue;
            }
            empty = 0u;
            t = max(t - dt, t_start);
            continue;
        }
        // The details are seen only up close: from afar they would make noise.
        let d = density(p, h, 1.0 - smoothstep(0.2 * max_distance, 0.5 * max_distance, t));
        if d <= 0.001 {
            empty += 1u;
            t += dt;
            continue;
        }
        empty = 0u;
        let sigma = clouds.color.w * d;
        var incoming = sky * mix(0.5, 1.0, saturate(h));
        if has_sun {
            let tau = light_optical_depth(p, sun_direction);
            // Single scattering: the two-lobe phase, attenuated by the whole cloud.
            let single = phase(cos_theta, 1.0) * exp(-tau);
            // Multiple: inside a thick cloud the light arrives almost uniform
            // (radiance of the order of E / π) and fades much more slowly.
            let multiple = clouds.lighting.w * FRAC_1_PI * exp(-tau * 0.25);
            incoming += sun_color * (single + multiple);
        }
        let step_transmittance = exp(-sigma * dt);
        let absorbed = transmittance * (1.0 - step_transmittance);
        light += absorbed * incoming;
        weighted_distance += absorbed * t;
        transmittance *= step_transmittance;
        if transmittance < 0.01 {
            break;
        }
        t += dt;
    }
    let coverage = 1.0 - transmittance;
    if coverage <= 0.0 {
        return vec4(0.0);
    }
    // Far away the clouds fade into the sky instead of ending abruptly.
    let fade = 1.0 - smoothstep(0.5 * max_distance, max_distance, weighted_distance / coverage);
    return vec4(light * clouds.color.rgb * fade, coverage * fade);
}
