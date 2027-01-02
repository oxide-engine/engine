// Temporal upscaling: a picture drawn in few pixels, shaken by less than a pixel in
// every frame, adds up over the frames to one with all the pixels of the window.
//
// References:
// - "A Survey of Temporal Antialiasing Techniques", Yang et al., 2020
// - "High Quality Temporal Supersampling", Karis, 2014
// - the talk of Jimenez on temporal antialiasing and upsampling, Digital Dragons, 2018:
//   https://www.iryoku.com/publications/
// - FidelityFX Super Resolution 2, AMD, 2022: the locks of thin features. `is_thin` comes
//   from its code, and has its licence next to it.

struct Params {
    /// Where in its pixel the scene was sampled, from the centre, in pixels drawn.
    jitter: vec2<f32>,
    /// 1: nothing of the frames before can be used.
    reset: u32,
    /// 1: the colours go beyond 1.
    hdr: u32,
    /// How fast the weight of a sample falls with its distance from the pixel.
    falloff: f32,
}

@group(0) @binding(0) var current: texture_2d<f32>;
/// The picture so far, and in the alpha how much it weighs.
@group(0) @binding(1) var history: texture_2d<f32>;
@group(0) @binding(2) var motion_vectors: texture_2d<f32>;
@group(0) @binding(3) var depth: texture_depth_2d;
@group(0) @binding(4) var linear_sampler: sampler;
@group(0) @binding(5) var<uniform> params: Params;
/// Where something thinner than a pixel drawn was seen, and how long ago: 1 in the frame
/// it was seen, less in every frame after.
@group(0) @binding(6) var held: texture_2d<f32>;

/// How much the frames before weigh at most where the picture stands still, against the 1
/// of a sample that falls right on the pixel: there more samples only make it better.
const MOST_STILL: f32 = 20.0;
/// Where the picture moves the history is moved along with it, and a pixel of it that falls
/// among four pixels comes out as a little of each: every frame blurs it along the way it
/// goes, and the more frames it holds the more it is blurred. So there it holds a number of
/// frames, whatever a frame weighs (which changes with the pixels drawn and with the
/// filter): with 35, a walk left the leaves of a wood a fifth of their fine contrast.
const MOVING_FRAMES: f32 = 9.0;
/// Where it runs, that is by many pixels in a frame: what is near passes in front of what is
/// far, leaves above all, and the frames before say little. A trail is seen more than some grain.
const RUNNING_FRAMES: f32 = 3.5;
const RUNNING_FROM: f32 = 6.0;
const RUNNING_TO: f32 = 24.0;
/// What moving the history took from it is put back in the picture that is shown: the
/// difference between the history read with a sharp filter and with a smooth one, which is
/// the fine detail around that place, and is nothing where the history falls right on its
/// pixels and loses nothing. This many times that difference brings the fine contrast of the
/// ground and of a wood seen while turning back to what they have standing still. Only
/// where the picture moves: where it all but stands still the history has lost nothing, and
/// the difference is the grain of the samples.
const BACK: f32 = 5.0;
/// How far from the colours around, in standard deviations, the history can be.
const SPREAD_MOVING: f32 = 1.25;
const SPREAD_STILL: f32 = 1.5;
/// The history of something else, uncovered now, is far beyond that: from here on, in times
/// that distance, it weighs less and less.
const STRANGE: f32 = 1.5;
/// The history that can do without smoothing: its weight where the picture stands still,
/// its frames where it moves.
const GROWN_STILL: f32 = 2.0;
const GROWN_FRAMES: f32 = 3.5;
/// Something thinner than a pixel drawn (the bar of a window, the corner of a wall, a wire)
/// is in the frames where a sample falls on it and not in the others. In those the colours
/// around say nothing of it, its history looked like the history of something else, and it
/// started again at every frame: it flickered with the camera still. Where it was seen, the
/// history is believed for this many frames, long enough for the samples to come back (the
/// samples of a picture drawn in half the pixels a side start again after 32 frames), and
/// in full for all but the last quarter of them.
const HELD_FRAMES: f32 = 40.0;
/// Two samples are of the same surface when the brighter is at most this many times the
/// other, and something thin stands out from what is around it by at least this much.
const ALIKE: f32 = 1.08;
const STANDS_OUT: f32 = 0.03;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct Output {
    @location(0) picture: vec4<f32>,
    @location(1) history: vec4<f32>,
    @location(2) held: f32,
};

/// Whether the sample in the middle of `light`, three rows of three, is of something a
/// pixel wide: brighter or darker than everything that is not like it, with no square of
/// four alike around it (that would be the edge of something wide, which every frame shows).
//
// Adapted from `ComputeThinFeatureConfidence` in `ffx_fsr2_lock.h`
// (https://github.com/GPUOpen-Effects/FidelityFX-FSR2), with the thresholds and the
// comparison changed, under this licence:
//
// Copyright (c) 2022-2023 Advanced Micro Devices, Inc. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.
fn is_thin(light: array<f32, 9>) -> bool {
    let middle = light[4];
    var alike = 0u;
    var above = -1e9;
    var below = 1e9;
    for (var i = 0u; i < 9u; i++) {
        if i == 4u {
            continue;
        }
        if max(light[i], middle) <= ALIKE * min(light[i], middle) + 1e-4 {
            alike |= 1u << i;
        } else {
            above = max(above, light[i]);
            below = min(below, light[i]);
        }
    }
    if !(middle > above + STANDS_OUT || middle < below - STANDS_OUT) {
        return false;
    }
    // The four squares the middle is a corner of: bits 0 1 3, 1 2 5, 3 6 7, 5 7 8.
    return (alike & 11u) != 11u && (alike & 38u) != 38u && (alike & 200u) != 200u && (alike & 416u) != 416u;
}

fn largest(x: vec3<f32>) -> f32 { return max(x.r, max(x.g, x.b)); }

/// What can go into the picture so far: nothing of what is not a number, which would never
/// leave it and would spread to the pixels around, and of what has no end a lot. Asked of the
/// bits, because a compiler may take `x == x` for always true.
fn storable(color: vec3<f32>) -> vec3<f32> {
    let is_number = (bitcast<vec3<u32>>(color) & vec3(0x7FFFFFFFu)) <= vec3(0x7F800000u);
    return select(vec3(0.0), clamp(color, vec3(0.0), vec3(65000.0)), is_number);
}

/// Bright samples must not win over all the others.
fn compress(color: vec3<f32>) -> vec3<f32> {
    let c = storable(color);
    return select(c, c / (largest(c) + 1.0), params.hdr == 1u);
}

fn expand(color: vec3<f32>) -> vec3<f32> {
    return select(color, color / (1.0 - min(largest(color), 0.9998)), params.hdr == 1u);
}

fn to_ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3(0.25 * c.r + 0.5 * c.g + 0.25 * c.b, 0.5 * c.r - 0.5 * c.b, -0.25 * c.r + 0.5 * c.g - 0.25 * c.b);
}

fn from_ycocg(c: vec3<f32>) -> vec3<f32> {
    return saturate(vec3(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z));
}

/// Catmull-Rom in five samples: the corners weigh almost nothing.
fn sample_history(uv: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let p = uv * size;
    let center = floor(p - 0.5) + 0.5;
    let f = p - center;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let p0 = (center - 1.0) / size;
    let p12 = (center + w2 / w12) / size;
    let p3 = (center + 2.0) / size;
    var sum = textureSampleLevel(history, linear_sampler, p12, 0.0).rgb * w12.x * w12.y;
    sum += textureSampleLevel(history, linear_sampler, vec2(p12.x, p0.y), 0.0).rgb * w12.x * w0.y;
    sum += textureSampleLevel(history, linear_sampler, vec2(p0.x, p12.y), 0.0).rgb * w0.x * w12.y;
    sum += textureSampleLevel(history, linear_sampler, vec2(p3.x, p12.y), 0.0).rgb * w3.x * w12.y;
    sum += textureSampleLevel(history, linear_sampler, vec2(p12.x, p3.y), 0.0).rgb * w12.x * w3.y;
    return sum / (w12.x * w12.y + w12.x * w0.y + w0.x * w12.y + w3.x * w12.y + w12.x * w3.y);
}

@fragment
fn fragment(in: FullscreenInput) -> Output {
    let drawn = vec2<f32>(textureDimensions(current));
    let wanted = vec2<f32>(textureDimensions(history));
    let last = vec2<i32>(drawn) - 1;
    // The pixel in the picture that was drawn, and the sample nearest to it.
    let place = in.uv * drawn;
    let nearest = vec2<i32>(floor(place - params.jitter));

    var color = vec3(0.0);
    var weight = 0.0;
    var best = 0.0;
    var mean = vec3(0.0);
    var squares = vec3(0.0);
    var around = 0.0;
    var front = -1.0;
    var front_texel = clamp(nearest, vec2(0), last);
    var light: array<f32, 9>;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let texel = clamp(nearest + vec2(x, y), vec2(0), last);
            let sample = to_ycocg(compress(textureLoad(current, texel, 0).rgb));
            light[(y + 1) * 3 + x + 1] = sample.x;
            let away = vec2<f32>(nearest + vec2(x, y)) + 0.5 + params.jitter - place;
            // In pixels of the window: a sample far from the pixel says little about it.
            let away_out = away * wanted / drawn;
            let w = exp(-params.falloff * dot(away_out, away_out));
            color += sample * w;
            weight += w;
            best = max(best, w);
            let g = exp(-0.5 * dot(away, away));
            mean += sample * g;
            squares += sample * sample * g;
            around += g;
            // What moves in front carries its edge along (reversed depth: larger is nearer).
            let d = textureLoad(depth, texel, 0);
            if d > front {
                front = d;
                front_texel = texel;
            }
        }
    }
    color /= max(weight, 1e-6);
    mean /= around;
    let deviation = sqrt(max(squares / around - mean * mean, vec3(0.0)));

    let motion = textureLoad(motion_vectors, front_texel, 0).rg;
    let before = in.uv - motion;
    // In pixels of a window 1440 high: the same flight is as fast in any other.
    let pace = length(motion * wanted);
    let moving = saturate(pace * 4.0);
    let running = smoothstep(RUNNING_FROM, RUNNING_TO, pace * 1440.0 / wanted.y);
    // What a frame adds to the weight of a pixel, on average: there is a sample every
    // `wanted / drawn` pixels of the window a side, and each weighs `exp(-falloff * d * d)`.
    let a_frame = min(1.0, 3.14159 / params.falloff * (drawn.x * drawn.y) / (wanted.x * wanted.y));
    var kept = 0.0;
    var hold = 0.0;
    var back = vec3(0.0);
    if params.reset == 0u && all(saturate(before) == before) {
        // Only where the picture stands still: what moves shows all of itself over the frames.
        hold = textureSampleLevel(held, linear_sampler, before, 0.0).r * (1.0 - moving);
        let believed = saturate(hold * 4.0);
        let smooth_history = textureSampleLevel(history, linear_sampler, before, 0.0);
        kept = min(smooth_history.a, mix(mix(MOST_STILL, MOVING_FRAMES * a_frame, moving), RUNNING_FRAMES * a_frame, running));
        // The history cannot have a colour that nothing around has any more.
        var old = to_ycocg(sample_history(before, wanted));
        let lost = old - to_ycocg(smooth_history.rgb);
        let reach = deviation * mix(SPREAD_STILL, SPREAD_MOVING, moving) + 1e-5;
        let off = mix(largest(abs((old - mean) / reach)), 0.0, believed);
        old = mean + (old - mean) / max(1.0, off);
        kept /= pow(max(1.0, off / STRANGE), 2.0);
        // A pixel with little behind it is as smooth as those around, or the pattern of the
        // pixels drawn shows through while the picture runs.
        color = mix(mean, color, saturate(kept / mix(GROWN_STILL, GROWN_FRAMES * a_frame, moving)));
        color = mix(old, color, best / (best + kept));
        back = BACK * lost * moving * kept / (best + kept);
    }

    var out: Output;
    let picture = from_ycocg(color);
    // The history does not get it back, or it would grow at every frame; and what is shown
    // stays within the samples of this frame around the pixel, so no edge gets a halo.
    var lowest = color.x;
    var highest = color.x;
    for (var i = 0u; i < 9u; i++) {
        lowest = min(lowest, light[i]);
        highest = max(highest, light[i]);
    }
    back *= select(0.0, (clamp(color.x + back.x, lowest, highest) - color.x) / back.x, abs(back.x) > 1e-6);
    out.picture = vec4(expand(from_ycocg(color + back)), 1.0);
    out.history = vec4(picture, kept + best);
    out.held = select(max(hold - 1.0 / HELD_FRAMES, 0.0), 1.0, moving < 1.0 && is_thin(light));
    return out;
}
