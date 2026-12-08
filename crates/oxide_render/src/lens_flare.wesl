// Lens flare and sun glare (see `lens_flare.rs`), added to the HDR scene
// before tonemapping. The flare's strength is the scene's brightness around
// the sun's position on screen: a hidden or clouded sun gives no flare.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct LensFlare {
    // uv of the sun, weight (in front, near the screen), aspect ratio
    sun: vec4<f32>,
    // intensity, glare, glare size, ghosts
    strength: vec4<f32>,
    // ghost count, halo, free x2
    extra: vec4<f32>,
    tint: vec4<f32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> flare: LensFlare;

/// How the flare scales with the scene brightness under the sun.
const RESPONSE: f32 = 0.02;
/// Brightness above this does not make the flare stronger.
const MAX_BRIGHTNESS: f32 = 64.0;

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

/// The scene's brightness around the sun: 25 taps on a small disc.
fn sun_brightness(uv: vec2<f32>, aspect: f32) -> f32 {
    var total = 0.0;
    var count = 0.0;
    for (var y = -2; y <= 2; y += 1) {
        for (var x = -2; x <= 2; x += 1) {
            let offset = vec2(f32(x) / aspect, f32(y)) * 0.004;
            let p = uv + offset;
            if all(p >= vec2(0.0)) && all(p <= vec2(1.0)) {
                total += luminance(textureSampleLevel(source, source_sampler, p, 0.0).rgb);
            }
            count += 1.0;
        }
    }
    return min(total / count, MAX_BRIGHTNESS);
}

/// A position in units of screen height, so circles stay round.
fn aspect_space(uv: vec2<f32>, aspect: f32) -> vec2<f32> {
    return vec2((uv.x - 0.5) * aspect, uv.y - 0.5);
}

/// Soft disc of radius `r`, brighter towards its rim like a real ghost.
fn ghost(p: vec2<f32>, center: vec2<f32>, r: f32) -> f32 {
    let d = distance(p, center) / r;
    let body = 1.0 - smoothstep(0.75, 1.0, d);
    return body * (0.35 + 0.65 * smoothstep(0.2, 0.95, d));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureLoad(source, vec2<i32>(in.position.xy), 0);
    let aspect = flare.sun.w;
    let brightness = sun_brightness(flare.sun.xy, aspect) * flare.sun.z * flare.strength.x * RESPONSE;
    if brightness <= 0.0001 {
        return color;
    }
    let size = vec2<f32>(textureDimensions(source));
    let uv = in.position.xy / size;
    let p = aspect_space(uv, aspect);
    let sun = aspect_space(flare.sun.xy, aspect);
    let tint = flare.tint.rgb;
    var light = vec3(0.0);

    // Glare: a bright core and six soft rays around the sun.
    let to_pixel = p - sun;
    let d = length(to_pixel) / flare.strength.z;
    let angle = atan2(to_pixel.y, to_pixel.x);
    let rays = pow(abs(cos(angle * 3.0)), 24.0) + 0.5 * pow(abs(cos(angle * 3.0 + 0.52)), 48.0);
    let glare = exp(-d * 9.0) * 2.0 + rays * exp(-d * 3.5) * 0.6;
    light += vec3(1.0, 0.96, 0.9) * glare * flare.strength.y;

    // Ghosts along the line from the sun through the centre, each a little tinted.
    let axis = -sun;
    let count = u32(flare.extra.x);
    let places = array<f32, 8>(0.45, 0.75, 1.1, 1.35, 1.6, 1.95, 2.3, 2.75);
    let radii = array<f32, 8>(0.025, 0.06, 0.018, 0.085, 0.04, 0.11, 0.05, 0.14);
    let hues = array<vec3<f32>, 8>(
        vec3(1.0, 0.7, 0.4), vec3(0.5, 0.8, 1.0), vec3(1.0, 0.9, 0.6), vec3(0.6, 1.0, 0.7),
        vec3(1.0, 0.6, 0.8), vec3(0.6, 0.7, 1.0), vec3(1.0, 0.85, 0.5), vec3(0.7, 0.9, 1.0),
    );
    var ghosts = vec3(0.0);
    for (var i = 0u; i < count; i += 1u) {
        let center = sun + axis * places[i];
        ghosts += hues[i] * ghost(p, center, radii[i]) * (0.25 + 0.75 / (1.0 + radii[i] * 20.0));
    }
    light += ghosts * tint * flare.strength.w * 0.5;

    // Halo: a ring around the centre, brightest on the side of the sun.
    let ring = 1.0 - smoothstep(0.0, 0.035, abs(length(p) - 0.42));
    let facing = pow(max(dot(normalize(p + vec2(1e-5)), normalize(sun + vec2(1e-5))), 0.0), 4.0);
    light += tint * ring * facing * flare.extra.y * 0.4;

    return vec4(color.rgb + light * brightness, color.a);
}
