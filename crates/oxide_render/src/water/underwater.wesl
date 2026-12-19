// The camera under water (see `water/underwater.rs`).
//
// Each pixel's lens point (on the near plane) is under or above the surface.
// Under it, the scene fades with the distance through the water towards the
// colour the water scatters, lit by what is left of the sun and the sky at
// that depth, with animated underwater caustics on submerged surfaces and
// volumetric sun shafts (god rays) marched through the sun's shadow map.
// A thin refractive meniscus marks the waterline.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::{
    mesh_view_bindings::{globals, lights, view},
    mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    shadows::fetch_directional_shadow,
    view_transformations::position_ndc_to_world,
};

struct Underwater {
    // rgb absorption per metre, w height of the surface.
    absorption: vec4<f32>,
    // rgb scattering colour, w caustics / shafts strength.
    scattering: vec4<f32>,
}

@group(1) @binding(0) var<uniform> water: Underwater;
@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var scene_sampler: sampler;

fn ndc(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    return vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), depth);
}

// Interleaved gradient noise for banding-free ray-march jitter.
fn ign(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

// Fast animated wave-interference caustic network (0..~2.5, mean ~0.4).
fn caustic_net(p: vec2<f32>, t: f32) -> f32 {
    var q = p * 0.85;
    let rot = mat2x2<f32>(0.8, -0.6, 0.6, 0.8);
    var acc = 0.0;
    var amp = 0.55;
    var time_a = t * 0.9;
    for (var i = 0; i < 3; i++) {
        let s = sin(q.x + sin(q.y * 1.1 + time_a) * 0.8 + time_a * 0.7)
            + sin(q.y + sin(q.x * 0.9 - time_a * 0.8) * 0.8 - time_a * 0.6);
        let ridge = 1.0 - abs(s) * 0.5;
        acc += pow(saturate(ridge), 3.2) * amp;
        q = rot * q * 1.48 + vec2<f32>(3.1, -2.7);
        amp *= 0.55;
        time_a *= -1.18;
    }
    return acc;
}

// Subtle chromatic caustics (R/G/B slightly offset along sun refraction).
fn caustic_rgb(p: vec2<f32>, dir: vec2<f32>, spread: f32, t: f32) -> vec3<f32> {
    let r = caustic_net(p - dir * spread, t);
    let g = caustic_net(p, t);
    let b = caustic_net(p + dir * spread, t);
    return vec3<f32>(r, g, b);
}

fn shadow_at(world_p: vec3<f32>, frag: vec2<f32>) -> f32 {
    if lights.n_directional_lights == 0u {
        return 1.0;
    }
    let light = &lights.directional_lights[0];
    if ((*light).flags & DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) == 0u {
        return 1.0;
    }
    let view_z = dot(
        vec4<f32>(view.view_from_world[0].z, view.view_from_world[1].z, view.view_from_world[2].z, view.view_from_world[3].z),
        vec4<f32>(world_p, 1.0),
    );
    return fetch_directional_shadow(0u, vec4<f32>(world_p, 1.0), vec3<f32>(0.0, 0.0, 1.0), view_z, frag);
}

// Henyey-Greenstein phase function for forward scattering in water.
fn hg_phase(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denom = max(1.0 + g2 - 2.0 * g * cos_theta, 0.05);
    return (1.0 - g2) / (4.0 * 3.14159 * pow(denom, 1.5));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let surface = water.absorption.w;
    let t = globals.time;
    // Multi-frequency animated surface waterline across the lens.
    let near = position_ndc_to_world(ndc(in.uv, 1.0));
    let ripple = 0.022 * sin(near.x * 2.4 + t * 1.9)
        + 0.015 * sin(near.y * 3.7 - t * 2.4)
        + 0.008 * sin((near.x - near.y) * 5.8 + t * 3.1);
    let below = surface + ripple - near.z;
    if below <= 0.0 {
        // The meniscus: water clinging to the lens just above the waterline,
        // slightly bending and darkening the band with a crisp bright rim.
        let band = 1.0 - smoothstep(0.0, 0.016, -below);
        let rim = smoothstep(0.004, 0.010, -below) * (1.0 - smoothstep(0.010, 0.016, -below));
        let bent_uv = clamp(in.uv + vec2<f32>(0.0, band * 0.006), vec2<f32>(0.0), vec2<f32>(1.0));
        var color = textureSampleLevel(scene, scene_sampler, bent_uv, 0.0);
        color = vec4<f32>(color.rgb * (1.0 - 0.55 * band) + vec3<f32>(0.15, 0.22, 0.25) * rim, color.a);
        return color;
    }

    // Under water: a gentle optical wobble of the picture.
    let wobble = vec2<f32>(sin(in.uv.y * 23.0 + t * 1.3), cos(in.uv.x * 19.0 + t * 1.1)) * 0.0022;
    let uv = clamp(in.uv + wobble, vec2<f32>(0.0), vec2<f32>(1.0));
    var behind = textureSampleLevel(scene, scene_sampler, uv, 0.0).rgb;

    let frag_f = in.position.xy;
    let frag = vec2<i32>(frag_f);
    let depth = textureLoad(depth_texture, frag, 0);
    let camera = view.world_position;
    let ray = normalize(position_ndc_to_world(ndc(in.uv, 0.5)) - camera);
    var distance = 400.0;
    var deepest = surface - camera.z;
    var hit_world = vec3<f32>(0.0);
    let has_hit = depth > 0.0;
    if has_hit {
        hit_world = position_ndc_to_world(ndc(in.uv, depth));
        distance = length(hit_world - camera);
        deepest = max(deepest, surface - hit_world.z);
    } else {
        let seen = 1.5 / max(min(water.absorption.r, min(water.absorption.g, water.absorption.b)), 0.01);
        deepest = max(deepest, surface - (camera.z + ray.z * seen));
    }

    // The light at the middle of the path, after crossing the water above it.
    let middle = max((surface - camera.z + max(deepest, 0.0)) * 0.5, 0.0);
    var sun_dir = vec3<f32>(0.0, 0.0, 1.0);
    var sun = vec3<f32>(0.0);
    if lights.n_directional_lights > 0u {
        let light = lights.directional_lights[0];
        sun_dir = light.direction_to_light;
        sun = light.color.rgb * saturate(sun_dir.z) / 3.14159;
    }
    let sky = max(lights.ambient_color.rgb, sun * 0.2);
    let light_in = (sun + sky) * view.exposure * exp(-water.absorption.rgb * middle);

    // Underwater caustics on submerged surfaces (bed, rocks, hulls), masked
    // by the sun's shadow map.
    let caustic_strength = water.scattering.w;
    if caustic_strength > 0.0 && has_hit && lights.n_directional_lights > 0u && sun_dir.z > 0.05 {
        let depth_below = surface - hit_world.z;
        if depth_below > 0.05 {
            let fade = smoothstep(0.05, 0.35, depth_below) * exp(-depth_below / 12.0) * (1.0 - smoothstep(18.0, 48.0, distance));
            if fade > 0.01 {
                let shadow = shadow_at(hit_world, frag_f);
                if shadow > 0.01 {
                    let down = refract(-sun_dir, vec3<f32>(0.0, 0.0, 1.0), 1.0 / 1.33);
                    let above = hit_world.xy - down.xy * (depth_below / max(-down.z, 0.25));
                    let spread = min(depth_below, 4.0) * 0.025;
                    let c = caustic_rgb(above, down.xy, spread, t);
                    let sun_lum = dot(sun, vec3<f32>(0.2126, 0.7152, 0.0722));
                    let sky_lum = dot(sky, vec3<f32>(0.2126, 0.7152, 0.0722));
                    let share = sun_lum / max(sun_lum + sky_lum, 1e-5);
                    behind *= vec3<f32>(1.0) + (c - vec3<f32>(0.35)) * 1.4 * caustic_strength * share * shadow * fade;
                }
            }
        }
    }

    // Volumetric underwater light shafts (god rays) marched through the sun's
    // shadow map and modulated by surface-wave focusing.
    var shafts = vec3<f32>(0.0);
    if caustic_strength > 0.0 && lights.n_directional_lights > 0u && sun_dir.z > 0.08 {
        let march_max = min(distance, 28.0);
        if march_max > 0.5 {
            let down = refract(-sun_dir, vec3<f32>(0.0, 0.0, 1.0), 1.0 / 1.33);
            let phase = mix(0.25, hg_phase(dot(ray, -down), 0.62) * 2.2, 0.75);
            const STEPS: i32 = 12;
            let step_len = march_max / f32(STEPS);
            let jitter = ign(frag_f + fract(t * 17.0) * 64.0);
            var scatter = vec3<f32>(0.0);
            for (var i = 0; i < STEPS; i++) {
                let d_step = (f32(i) + jitter) * step_len;
                let p = camera + ray * d_step;
                let under = surface - p.z;
                if under <= 0.02 {
                    continue;
                }
                let shadow = shadow_at(p, frag_f);
                if shadow <= 0.01 {
                    continue;
                }
                let above = p.xy - down.xy * (under / max(-down.z, 0.25));
                let wave_beam = 0.45 + 0.85 * caustic_net(above * 0.55, t * 0.85);
                let atten = exp(-water.absorption.rgb * (under + d_step));
                scatter += atten * shadow * wave_beam * step_len;
            }
            let shaft_tint = mix(water.scattering.rgb * 6.0, vec3<f32>(0.45, 0.85, 0.95), 0.35);
            shafts = shaft_tint * sun * view.exposure * scatter * phase * 0.055 * caustic_strength;
        }
    }

    // `scattering` is the colour of deep water seen from above, light sent
    // back up. In the water the light scattered sideways and forward is
    // several times that, the most looking up towards the surface.
    let around = mix(4.0, 12.0, saturate(ray.z * 0.5 + 0.5));
    let transmittance = exp(-water.absorption.rgb * distance);
    let color = behind * transmittance + water.scattering.rgb * around * light_in * (1.0 - transmittance) + shafts;
    return vec4<f32>(color, 1.0);
}
