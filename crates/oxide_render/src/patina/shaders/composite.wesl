// Patina composite (ch. 01 §1.5): the indirect irradiance of the final gather,
// multiplied by the diffuse colour of the G-buffer, is added to the scene after the
// direct light (`final = sceneColour + indirect`, R01-23).
//
// All the light from around a surface comes from here, the sky included: on a view
// with Patina Bevy's lighting adds no environment map (`light_without_environment` in
// `gather.rs`). The rays of the gather bring the sky back where nothing stops them, so a
// surface has the part of it that it really sees: all of it in a meadow, what comes in
// by the window in a room.

import bevy_pbr::ssao::utils::ssao_multibounce;
import bevy_render::view::View;

struct CompositeParams {
    // x: 1 = split screen (left half without Patina); y: 1 = the view has the short-range
    // occlusion; z: 1 = the gather has lit this view; w: 1 = it has the shadow of the characters.
    flags: vec4<u32>,
    // x: pre-exposure of the cache; y: maximum roughness with traced
    // reflections; z: intensity of the view's environment map (0: none);
    // w: the share of the open sky that lights also what the sky does not reach.
    values: vec4<f32>,
    // Rotation of the environment map (quaternion, world to cubemap).
    environment_rotation: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: CompositeParams;
@group(0) @binding(2) var gbuffer: texture_2d<u32>;
@group(0) @binding(3) var depth_buffer: texture_depth_2d;
@group(0) @binding(4) var irradiance: texture_2d<f32>;
// rgb: the light the reflection rays bring back, from what they hit or from the sky.
@group(0) @binding(5) var reflections: texture_2d<f32>;
// r: frames of the gather's history; g: how much of the sky the surface sees.
@group(0) @binding(6) var gather_frames: texture_2d<f32>;
// The view's environment map, as Bevy filters it: for a surface that scatters, and
// by roughness for one that mirrors.
@group(0) @binding(7) var sky_irradiance: texture_cube<f32>;
@group(0) @binding(8) var sky_radiance: texture_cube<f32>;
@group(0) @binding(9) var sky_sampler: sampler;
// Bevy's table of the reflectance: by N·V and roughness, scale and bias of F0.
@group(0) @binding(10) var reflectance_table: texture_2d<f32>;
// Short-range occlusion (`short_range_occlusion.wesl`): how much of the light from all
// around gets to each pixel, before the average over its pattern.
@group(0) @binding(11) var short_range_occlusion: texture_2d<f32>;
// The light the surface gets, for the decals Bevy draws on it (`ViewSurfaceLight` in our copy
// of `bevy_pbr`): the irradiance over pi without pre-exposure, and the distance of the surface.
@group(0) @binding(12) var surface_light: texture_storage_2d<rgba16float, write>;
// The shadow of the characters (`body_shadows.wesl`): how much of the light from all around gets
// past the bodies near each pixel, which are not in the scene of the gather.
@group(0) @binding(13) var body_shadows: texture_2d<f32>;

// A direction as Bevy reads its environment map (rotation, then the axes of its
// cubemaps: see `axes.rs`).
fn environment_direction(dir: vec3<f32>) -> vec3<f32> {
    let q = params.environment_rotation;
    let t = 2.0 * cross(q.xyz, dir);
    return (dir + q.w * t + cross(q.xyz, t)).yzx;
}

const PI: f32 = 3.14159265;

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

// What a surface does with the light that comes from all around.
struct Ambient {
    // The share it mirrors.
    mirrored: vec3<f32>,
    // The share it scatters, with its colour.
    scattered: vec3<f32>,
};

// `compute_multiscatter` of Bevy's environment maps, for one F0: first what is mirrored, then what leaves
// after more than one bounce between the grains of the surface.
fn multiscatter(f0: vec3<f32>, ab: vec2<f32>, visible: f32) -> mat2x3<f32> {
    let single = (f0 * ab.x + ab.y) * visible;
    let lost = 1.0 - (ab.x + ab.y);
    let average = f0 + (1.0 - f0) / 21.0;
    return mat2x3<f32>(single, single * average / (1.0 - lost * average) * lost);
}

// The same numbers as Bevy's `environment_map_light`, table included: the materials
// that Bevy lights (the translucent ones, a camera without Patina) answer the same way.
fn ambient_of(base: vec3<f32>, metallic: f32, reflectance: f32, roughness: f32, n_dot_v: f32) -> Ambient {
    let ab = textureSampleLevel(reflectance_table, sky_sampler, vec2(max(n_dot_v, 0.0001), roughness), 0.0).rg;
    let dielectric = vec3(0.16 * reflectance * reflectance);
    let visible = saturate(dot(mix(dielectric, base, metallic), vec3(50.0 * 0.33)));
    let of_dielectric = multiscatter(dielectric, ab, visible);
    let of_metal = multiscatter(base, ab, visible);
    let diffuse = base * (1.0 - metallic) * (1.0 - (of_dielectric[0] + of_dielectric[1]));
    return Ambient(mix(of_dielectric[0], of_metal[0], metallic), mix(of_dielectric[1], of_metal[1], metallic) + diffuse);
}

// How much of what a surface mirrors gets to it (Lagarde and Rousiers 2014), from how
// much of the ambient light does.
fn specular_visible(visible: f32, roughness: f32, n_dot_v: f32) -> f32 {
    return saturate(pow(max(n_dot_v, 0.0001) + visible, exp2(-16.0 * roughness * roughness - 1.0)) - 1.0 + visible);
}

// The short-range occlusion of a pixel: the average of the 4×4 pixels around it that are on
// its surface. The pass looks along two directions per pixel, turned by a pattern that
// repeats every four pixels: the average is that of all the directions.
fn short_range_open(pixel: vec2<i32>, p: vec3<f32>, n: vec3<f32>, size: vec2<f32>) -> f32 {
    let distance = max(length(view.world_position - p), 1e-4);
    var open = 0.0;
    var total = 0.0;
    for (var i = 0; i < 16; i++) {
        let t = pixel + vec2(i % 4, i / 4) - 2;
        if any(t < vec2(0)) || any(vec2<f32>(t) >= size) {
            continue;
        }
        let depth = textureLoad(depth_buffer, t, 0);
        if depth <= 0.0 {
            continue;
        }
        let uv = (vec2<f32>(t) + 0.5) / size;
        let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
        // On the plane of the pixel, within a hundredth of its distance.
        let off = dot(w.xyz / w.w - p, n) / distance;
        let weight = exp2(-10000.0 * off * off);
        open += textureLoad(short_range_occlusion, t, 0).r * weight;
        total += weight;
    }
    return saturate(select(textureLoad(short_range_occlusion, pixel, 0).r, open / total, total > 1e-3));
}

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let size = vec2<f32>(textureDimensions(depth_buffer));
    if params.flags.x == 1u && in.position.x < size.x * 0.5 {
        return vec4(0.0);
    }
    if textureLoad(depth_buffer, pixel, 0) <= 0.0 {
        textureStore(surface_light, pixel, vec4(0.0));
        return vec4(0.0);
    }
    let g = textureLoad(gbuffer, pixel, 0);
    // Unlit materials: no indirect light.
    if (((g.w >> 24u) & 0xFFu) & 1u) != 0u {
        textureStore(surface_light, pixel, vec4(0.0));
        return vec4(0.0);
    }
    let color_roughness = unpack4x8unorm(g.x);
    let base = pow(color_roughness.rgb, vec3(2.2));
    let roughness = color_roughness.a;
    let props = unpack4x8unorm(g.z);
    let metallic = props.y;
    let occlusion = props.z;
    // Specular: reflections traced below the maximum roughness, above it the
    // rough specular approximated with the irradiance; fade over 0.1 (R08-01).
    let reflectance = props.x;
    let depth = textureLoad(depth_buffer, pixel, 0);
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let p = w.xyz / w.w;
    let v = normalize(view.world_position - p);
    let n = octahedral_decode_unorm(vec2(f32(g.w & 0xFFFu), f32((g.w >> 12u) & 0xFFFu)) / 4095.0);
    let n_dot_v = saturate(dot(n, v));
    var traced = saturate((params.values.y - roughness) / 0.1);
    var e = textureLoad(irradiance, pixel, 0).rgb;
    let reflected = textureLoad(reflections, pixel, 0).rgb;
    // What a surface mirrors without rays of its own: the irradiance stands for the light
    // around it. The sky is not that even (its horizon is brighter than its zenith, the
    // ground under it darker), and a smooth surface shows it: the share of the irradiance
    // that comes straight from the sky is shaped by the environment map, the sky along the
    // reflection over the sky a surface scatters. Only as far as the surface is under the
    // open sky: in a porch the reflection of a wall is the porch, whatever the sky does
    // above it. The amount stays that of the gather, which knows what hides the sky.
    var rough_specular = e / PI;
    if params.values.z > 0.0 {
        let r = reflect(-v, n);
        let alpha = roughness * roughness;
        let smoothness = saturate(1.0 - alpha);
        let towards = normalize(mix(n, r, smoothness * (sqrt(smoothness) + alpha)));
        let level = roughness * f32(textureNumLevels(sky_radiance) - 1u);
        let sky = params.values.z * params.values.x;
        let mirrored = textureSampleLevel(sky_radiance, sky_sampler, environment_direction(towards), level).rgb * sky;
        let scattered = textureSampleLevel(sky_irradiance, sky_sampler, environment_direction(n), 0.0).rgb * sky;
        if params.flags.z == 1u {
            // What the level lets leak in, where there is less light than under the open sky.
            let luminance = vec3(0.2126, 0.7152, 0.0722);
            let short = 1.0 - saturate(dot(e, luminance) / max(dot(scattered, luminance) * PI, 1e-9));
            e += scattered * (PI * params.values.w * short);
            rough_specular = e / PI;
            let seen = saturate(textureLoad(gather_frames, pixel, 0).g);
            let from_sky = saturate(scattered * PI * seen / max(e, vec3(1e-9)));
            let shape = clamp(mirrored / max(scattered, vec3(1e-9)), vec3(0.0), vec3(3.0));
            rough_specular *= mix(vec3(1.0), shape, from_sky * seen);
        } else {
            // The gather has not lit this view yet: the open sky, as Bevy would add it.
            e = scattered * PI;
            rough_specular = mirrored;
            traced = 0.0;
        }
    }
    let ambient = ambient_of(base, metallic, reflectance, roughness, n_dot_v);
    // How much of the light from all around gets to the surface. The occlusion of the
    // material (the inside of a crown, the foot of a tuft) and the short-range one of the
    // screen say it, the darker of the two: on what the surface scatters, less on a bright
    // one (the bounces between its own sides fill a crease in), and on what a rough surface
    // mirrors. Not on a traced reflection, whose rays already stop at what is in the way.
    //
    // The shadow of the characters comes on top of that of the material, and not of that of the
    // screen: where a foot stands both have found the same contact. It counts in full on a
    // bright surface too: a body is not a crease of the ground, with the colour of the ground,
    // and the light between the two does not fill its shadow in.
    var past_bodies = 1.0;
    if params.flags.w == 1u {
        past_bodies = textureLoad(body_shadows, pixel, 0).r;
    }
    var open_diffuse = vec3(occlusion * past_bodies);
    var open_specular = specular_visible(occlusion * past_bodies, roughness, n_dot_v);
    if params.flags.y == 1u {
        let open = short_range_open(pixel, p, n, size);
        open_diffuse = min(open_diffuse, ssao_multibounce(open, base));
        open_specular = min(open_specular, specular_visible(open, roughness, n_dot_v));
    }
    textureStore(surface_light, pixel, vec4(e / PI * open_diffuse / params.values.x, view.clip_from_view[3][2] / depth));
    let specular = mix(rough_specular * open_specular, reflected, traced) * ambient.mirrored;
    // From the fixed pre-exposure of the cache to the exposure of the view.
    let radiance = (e / PI * ambient.scattered * open_diffuse + specular) / params.values.x * view.exposure;
    return vec4(radiance, 0.0);
}
