// Lens flare and sun glare (see `lens_flare.rs`), added to the HDR scene
// before tonemapping, like Unreal's Lens Flares.
//
// - `bright`: the parts of the picture above the threshold, at a quarter size.
// - `blur`: those, blurred to an eighth.
// - `fragment`: ghosts and halo sampled from the blurred bright parts (so any
//   lamp, emissive surface or glint flares), plus a starburst around the sun
//   whose strength is the scene's brightness where the sun is.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct LensFlare {
    // uv of the sun, weight (0 = no sun on screen), aspect ratio
    sun: vec4<f32>,
    // intensity, glare, glare size, ghosts
    strength: vec4<f32>,
    // ghost count, halo, threshold, free
    extra: vec4<f32>,
    tint: vec4<f32>,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> flare: LensFlare;
// Only in `fragment`: the blurred bright parts.
@group(0) @binding(3) var bright_parts: texture_2d<f32>;

/// How the sun's glare scales with the scene brightness under the sun.
const RESPONSE: f32 = 0.02;
/// Brightness above this does not make the glare stronger.
const MAX_BRIGHTNESS: f32 = 64.0;
/// Brightness above the threshold that still adds to ghosts and halo: the sun's
/// disc is thousands of times brighter than a lamp, and would wash them out.
const MAX_FLARE: f32 = 48.0;
/// Taps that spread a ghost over the disc of the aperture.
const DISC_TAPS: u32 = 16u;
/// Overall strength of ghosts and halo against the glare.
const GHOST_GAIN: f32 = 0.06;

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

/// What of `color` passes the threshold, with a soft knee and a cap.
fn above_threshold(color: vec3<f32>, threshold: f32) -> vec3<f32> {
    let l = luminance(color);
    if l <= 0.0 {
        return vec3(0.0);
    }
    let knee = max(threshold * 0.5, 0.0001);
    let soft = clamp(l - threshold + knee, 0.0, 2.0 * knee);
    let over = max(soft * soft / (4.0 * knee), l - threshold);
    return color * (min(over, MAX_FLARE) / l);
}

@fragment
fn bright(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // Four bilinear taps cover the 4x4 pixels of the picture under this one.
    let texel = 1.0 / vec2<f32>(textureDimensions(source));
    var color = vec3(0.0);
    color += textureSampleLevel(source, source_sampler, in.uv + texel * vec2(-1.0, -1.0), 0.0).rgb;
    color += textureSampleLevel(source, source_sampler, in.uv + texel * vec2(1.0, -1.0), 0.0).rgb;
    color += textureSampleLevel(source, source_sampler, in.uv + texel * vec2(-1.0, 1.0), 0.0).rgb;
    color += textureSampleLevel(source, source_sampler, in.uv + texel * vec2(1.0, 1.0), 0.0).rgb;
    return vec4(above_threshold(color * 0.25, flare.extra.z), 1.0);
}

@fragment
fn blur(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // A tent over the quarter-size picture: the centre and eight neighbours.
    let texel = 1.0 / vec2<f32>(textureDimensions(source));
    var color = textureSampleLevel(source, source_sampler, in.uv, 0.0).rgb * 0.25;
    for (var i = 0; i < 8; i += 1) {
        let angle = f32(i) * 0.7853982;
        let offset = vec2(cos(angle), sin(angle)) * texel * 2.5;
        color += textureSampleLevel(source, source_sampler, in.uv + offset, 0.0).rgb * 0.09375;
    }
    return vec4(color, 1.0);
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

/// The bright parts at `uv`, fading out towards the edges of the picture so a
/// ghost never shows the border.
fn bright_at(uv: vec2<f32>) -> vec3<f32> {
    let edge = abs(uv - 0.5) * 2.0;
    let fade = (1.0 - smoothstep(0.7, 1.0, edge.x)) * (1.0 - smoothstep(0.7, 1.0, edge.y));
    if fade <= 0.0 {
        return vec3(0.0);
    }
    return textureSampleLevel(bright_parts, source_sampler, uv, 0.0).rgb * fade;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureLoad(source, vec2<i32>(in.position.xy), 0);
    let size = vec2<f32>(textureDimensions(source));
    let uv = in.position.xy / size;
    let aspect = flare.sun.w;
    let tint = flare.tint.rgb;
    var light = vec3(0.0);

    // Ghosts: each is the bright picture scaled through the centre by a lens
    // element (a negative scale flips it to the other side) and spread over a
    // disc, the shape of the aperture, so a lamp of any shape gives round ghosts.
    let scales = array<f32, 8>(-0.55, 0.25, -1.1, -0.35, 0.6, -1.7, 1.3, -0.8);
    let radii = array<f32, 8>(0.05, 0.08, 0.03, 0.07, 0.04, 0.035, 0.03, 0.06);
    let hues = array<vec3<f32>, 8>(
        vec3(1.0, 0.7, 0.4), vec3(0.5, 0.8, 1.0), vec3(1.0, 0.9, 0.6), vec3(0.6, 1.0, 0.7),
        vec3(1.0, 0.6, 0.8), vec3(0.6, 0.7, 1.0), vec3(1.0, 0.85, 0.5), vec3(0.7, 0.9, 1.0),
    );
    let count = u32(flare.extra.x);
    var ghosts = vec3(0.0);
    for (var i = 0u; i < count; i += 1u) {
        let through = 0.5 + (uv - 0.5) / scales[i];
        var disc = vec3(0.0);
        for (var k = 0u; k < DISC_TAPS; k += 1u) {
            // A golden-angle spiral fills the disc evenly; the outer taps weigh
            // a little more, as real ghosts are brighter at the rim.
            let t = (f32(k) + 0.5) / f32(DISC_TAPS);
            let angle = f32(k) * 2.3999632;
            let offset = vec2(cos(angle), sin(angle)) * sqrt(t) * radii[i];
            disc += bright_at(through + vec2(offset.x / aspect, offset.y)) * (0.6 + 0.8 * t);
        }
        ghosts += hues[i] * disc / f32(DISC_TAPS);
    }
    light += ghosts * tint * flare.strength.w;

    // Halo: a ring around the centre, lit by what is bright towards the rim.
    let p = aspect_space(uv, aspect);
    let toward_rim = normalize(p + vec2(1e-5)) * 0.42;
    let halo_from = uv - vec2(toward_rim.x / aspect, toward_rim.y);
    let ring = smoothstep(0.18, 0.42, length(p)) * (1.0 - smoothstep(0.42, 0.62, length(p)));
    light += tint * bright_at(halo_from) * ring * flare.extra.y * 2.0;

    light *= GHOST_GAIN;

    // Glare: a bright core and six soft rays around the sun, as strong as the
    // scene is bright where the sun is.
    if flare.sun.z > 0.0 {
        let glare_strength = sun_brightness(flare.sun.xy, aspect) * flare.sun.z * RESPONSE;
        let to_pixel = p - aspect_space(flare.sun.xy, aspect);
        let d = length(to_pixel) / flare.strength.z;
        let angle = atan2(to_pixel.y, to_pixel.x);
        let rays = pow(abs(cos(angle * 3.0)), 24.0) + 0.5 * pow(abs(cos(angle * 3.0 + 0.52)), 48.0);
        let glare = exp(-d * 9.0) * 2.0 + rays * exp(-d * 3.5) * 0.6;
        light += vec3(1.0, 0.96, 0.9) * glare * flare.strength.y * glare_strength;
    }

    return vec4(color.rgb + light * flare.strength.x, color.a);
}
