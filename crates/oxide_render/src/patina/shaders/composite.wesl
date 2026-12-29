// Patina composite (ch. 01 §1.5): the indirect irradiance of the final gather,
// multiplied by the diffuse colour of the G-buffer, is added to the scene after the
// direct light (`final = sceneColour + indirect`, R01-23).

import bevy_pbr::ssao::utils::ssao_multibounce;
import bevy_render::view::View;

struct CompositeParams {
    // x: 1 = split screen (left half without Patina); y: 1 = the view has
    // the short-range occlusion.
    flags: vec4<u32>,
    // x: pre-exposure of the cache; y: maximum roughness with traced
    // reflections; z: intensity of the view's environment map (0: none, or
    // Bevy did not light this frame);
    // w: how much the scene hides the sky (0..1).
    values: vec4<f32>,
    // Rotation of the environment map (quaternion, world to cubemap).
    environment_rotation: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: CompositeParams;
@group(0) @binding(2) var gbuffer: texture_2d<u32>;
@group(0) @binding(3) var depth_buffer: texture_depth_2d;
@group(0) @binding(4) var irradiance: texture_2d<f32>;
// rgb: the light of what the reflection rays hit; a: the share of them that hit something.
@group(0) @binding(5) var reflections: texture_2d<f32>;
// r: frames of the gather's history; g: how much of the sky the surface sees.
@group(0) @binding(6) var gather_frames: texture_2d<f32>;
// The view's environment map, as Bevy lights with it.
@group(0) @binding(7) var sky_irradiance: texture_cube<f32>;
@group(0) @binding(8) var sky_radiance: texture_cube<f32>;
@group(0) @binding(9) var sky_sampler: sampler;
// Short-range occlusion (`short_range_occlusion.wesl`): how much of the light from all
// around gets to each pixel, before the average over its pattern (see `flags.y`).
@group(0) @binding(10) var short_range_occlusion: texture_2d<f32>;
// Bevy's table of the reflectance: by N·V and roughness, scale and bias of F0.
@group(0) @binding(11) var reflectance_table: texture_2d<f32>;

// A direction as Bevy reads its environment map (rotation, then the axes of its
// cubemaps: see `axes.rs`).
fn environment_direction(dir: vec3<f32>) -> vec3<f32> {
    let q = params.environment_rotation;
    let t = 2.0 * cross(q.xyz, dir);
    return (dir + q.w * t + cross(q.xyz, t)).yzx;
}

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

// The same numbers as Bevy's `environment_map_light`, table included. With an
// approximation in its place more sky was taken away than Bevy had added where the two
// differ (a leaf seen edge on, a material that mirrors little), and leaves had black stripes.
fn ambient_of(base: vec3<f32>, metallic: f32, reflectance: f32, roughness: f32, n_dot_v: f32) -> Ambient {
    let ab = textureSampleLevel(reflectance_table, sky_sampler, vec2(max(n_dot_v, 0.0001), roughness), 0.0).rg;
    let dielectric = vec3(0.16 * reflectance * reflectance);
    let visible = saturate(dot(mix(dielectric, base, metallic), vec3(50.0 * 0.33)));
    let of_dielectric = multiscatter(dielectric, ab, visible);
    let of_metal = multiscatter(base, ab, visible);
    let diffuse = base * (1.0 - metallic) * (1.0 - (of_dielectric[0] + of_dielectric[1]));
    return Ambient(mix(of_dielectric[0], of_metal[0], metallic), mix(of_dielectric[1], of_metal[1], metallic) + diffuse);
}

// How much of what a surface mirrors gets to it, as Bevy's deferred lighting has it
// (Lagarde and Rousiers 2014), from how much of the ambient light does.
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
        return vec4(0.0);
    }
    let g = textureLoad(gbuffer, pixel, 0);
    // Unlit materials: no indirect light.
    if (((g.w >> 24u) & 0xFFu) & 1u) != 0u {
        return vec4(0.0);
    }
    let color_roughness = unpack4x8unorm(g.x);
    let base = pow(color_roughness.rgb, vec3(2.2));
    let roughness = color_roughness.a;
    let props = unpack4x8unorm(g.z);
    let metallic = props.y;
    let occlusion = props.z;
    let diffuse = base * (1.0 - metallic);
    let e = textureLoad(irradiance, pixel, 0).rgb;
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
    let traced = saturate((params.values.y - roughness) / 0.1);
    let rough_specular = e / 3.14159265;
    let reflected = textureLoad(reflections, pixel, 0);
    let ambient = ambient_of(base, metallic, reflectance, roughness, n_dot_v);
    // How much of the light from all around gets to the surface. The occlusion of the
    // material (the inside of a crown, the foot of a tuft) and the short-range one of the
    // screen say it, the darker of the two: on what the surface scatters, less on a bright
    // one (the bounces between its own sides fill a crease in), and on what a rough surface
    // mirrors. Not on a traced reflection, whose rays already stop at what is in the way.
    var open_diffuse = vec3(occlusion);
    var open_specular = specular_visible(occlusion, roughness, n_dot_v);
    if params.flags.y == 1u {
        let open = short_range_open(pixel, p, n, size);
        open_diffuse = min(open_diffuse, ssao_multibounce(open, base));
        open_specular = min(open_specular, specular_visible(open, roughness, n_dot_v));
    }
    let specular = mix(rough_specular * open_specular, reflected.rgb, traced) * ambient.mirrored;
    // From the fixed pre-exposure of the cache to the exposure of the view.
    var radiance = (e * diffuse / 3.14159265 * open_diffuse + specular) / params.values.x * view.exposure;
    // The sky. Bevy lights every surface with the whole sky of the view's
    // environment map, the same in a meadow and under a tree. The gather knows
    // how much of the sky each surface sees: the hidden share of what Bevy added
    // is taken away here (this pass adds to Bevy's light, so it is a negative
    // term). The same formulas as Bevy's, and never all of it: a surface that
    // goes below zero comes out black.
    let hidden = (1.0 - saturate(textureLoad(gather_frames, pixel, 0).g)) * params.values.w * 0.9;
    // The share of what the surface mirrors that a traced reflection covers.
    let covered = traced * saturate(reflected.a);
    if params.values.z > 0.0 && (hidden > 0.0 || covered > 0.0 || params.flags.y == 1u) {
        // How much of the sky Bevy added (as in its deferred lighting, which has the
        // occlusion of the material and not the short-range one), and how much has to
        // stay: what the scene and the short-range occlusion both leave of it.
        let added_diffuse = vec3(occlusion);
        let added_specular = specular_visible(occlusion, roughness, n_dot_v);
        let taken_diffuse = max(added_diffuse - open_diffuse * (1.0 - hidden), vec3(0.0));
        let taken_specular = max(added_specular - open_specular * (1.0 - hidden), 0.0);
        // Diffuse: the irradiance map along the normal.
        let sky_diffuse = textureSampleLevel(sky_irradiance, sky_sampler, environment_direction(n), 0.0).rgb * ambient.scattered * taken_diffuse;
        // Specular: the radiance map along the reflection, blurred by the
        // roughness. Where reflection rays were traced, the share of them that hit
        // something: there the object is in the place of the sky. Never more than
        // Bevy added, so what is left does not go below zero.
        let r = reflect(-v, n);
        let alpha = roughness * roughness;
        let smoothness = saturate(1.0 - alpha);
        let towards = normalize(mix(n, r, smoothness * (sqrt(smoothness) + alpha)));
        let level = roughness * f32(textureNumLevels(sky_radiance) - 1u);
        let sky_specular = textureSampleLevel(sky_radiance, sky_sampler, environment_direction(towards), level).rgb * ambient.mirrored * (taken_specular * (1.0 - traced) + added_specular * covered);
        radiance -= (sky_diffuse + sky_specular) * params.values.z * view.exposure;
    }
    return vec4(radiance, 0.0);
}
