// Patina short-range occlusion (ch. 09 §1, in its screen-space version): how much of the
// light from all around reaches each pixel past what stands next to it on the screen.
//
// The final gather has a probe every sixteen pixels and distance fields with voxels of
// centimetres: it knows what a wall, a tree or a crate hides, and nothing of a pebble, the
// gap between two boards or the foot of a tuft. This pass looks only at that scale, never
// farther than the spacing of the probes: everything larger is already in the gather, and
// darkening it again would leave a dirty halo around every corner. The composite multiplies
// the indirect light by the result, never the light of the sun and the lamps.
//
// Horizon-based (Jimenez et al. 2016, "Practical Real-Time Strategies for Accurate Indirect
// Occlusion"): for a few directions on the screen, the highest thing seen on each side of
// the pixel within the radius, and the arc of sky left between the two horizons, weighted by
// the cosine around the normal. An open surface comes out as 1 once the directions are
// averaged: the pattern of the noise repeats every 4×4 pixels, and the composite averages it.

import bevy_render::view::View;

struct OcclusionParams {
    // x: slices (directions on the screen); y: steps on each side of a slice; z: frame.
    counts: vec4<u32>,
    // x: radius in metres at most; y: radius in pixels at most.
    values: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: OcclusionParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var gbuffer: texture_2d<u32>;
@group(0) @binding(4) var occlusion_out: texture_storage_2d<r32float, write>;

const PI: f32 = 3.14159265;
const HALF_PI: f32 = 1.57079633;
// The share of the radius over which an occluder fades out: one at the edge of the radius
// does not pop in and out as the camera moves.
const FALLOFF: f32 = 0.6;

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

// The position in view space of what a pixel shows (`uv` is its centre, 0..1).
fn view_position(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let p = view.view_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return p.xyz / p.w;
}

// Where a point of view space falls on the screen (0..1).
fn screen_uv(p: vec3<f32>) -> vec2<f32> {
    let clip = view.clip_from_view * vec4(p, 1.0);
    return vec2(clip.x, -clip.y) / clip.w * 0.5 + 0.5;
}

// Interleaved gradient noise: a pattern that a 4×4 average flattens (the composite does it).
fn noise(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2(0.06711056, 0.00583715))));
}

// The cosine, from the direction to the camera, of the horizon on one side of a slice.
// `along`: the direction of that side in view space; `low`: the horizon of the open surface.
fn horizon(p: vec3<f32>, to_camera: vec3<f32>, along: vec3<f32>, radius: f32, jitter: f32, low: f32, size: vec2<f32>) -> f32 {
    var highest = low;
    let steps = params.counts.y;
    for (var i = 0u; i < steps; i++) {
        // More samples near the pixel, where what hides the light is.
        var s = (f32(i) + jitter) / f32(steps);
        s = max(s * s, 0.02);
        let uv = screen_uv(p + along * (s * radius));
        if any(uv < vec2(0.0)) || any(uv >= vec2(1.0)) {
            break;
        }
        let texel = vec2<i32>(uv * size);
        let depth = textureLoad(depth_buffer, texel, 0);
        if depth <= 0.0 {
            continue;
        }
        let to_sample = view_position((vec2<f32>(texel) + 0.5) / size, depth) - p;
        let distance = length(to_sample);
        if distance < 1e-5 {
            continue;
        }
        // What is farther than the radius (something in front of the pixel, far from it)
        // does not count, and it fades out before it.
        let weight = saturate((radius - distance) / (radius * FALLOFF));
        highest = max(highest, mix(low, dot(to_sample / distance, to_camera), weight));
    }
    return highest;
}

// The part of the cosine-weighted arc between the normal's direction `n` and the horizon `h`
// (both angles from the direction to the camera, in the plane of the slice).
fn arc(h: f32, n: f32, cos_n: f32) -> f32 {
    return (cos_n + 2.0 * h * sin(n) - cos(2.0 * h - n)) * 0.25;
}

@compute @workgroup_size(8, 8, 1)
fn occlusion(@builtin(global_invocation_id) id: vec3<u32>) {
    let size_u = textureDimensions(depth_buffer);
    if any(id.xy >= size_u) {
        return;
    }
    let size = vec2<f32>(size_u);
    let pixel = vec2<i32>(id.xy);
    let depth = textureLoad(depth_buffer, pixel, 0);
    if depth <= 0.0 {
        textureStore(occlusion_out, pixel, vec4(1.0));
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / size;
    let p = view_position(uv, depth);
    let packed = textureLoad(gbuffer, pixel, 0).w;
    let world_normal = octahedral_decode_unorm(vec2(f32(packed & 0xFFFu), f32((packed >> 12u) & 0xFFFu)) / 4095.0);
    let normal = normalize((view.view_from_world * vec4(world_normal, 0.0)).xyz);
    let to_camera = normalize(-p);
    // Metres that a pixel covers at this depth: the radius is the smaller of the two limits.
    let metres_per_pixel = 2.0 * length(p) / (abs(view.clip_from_view[1][1]) * size.y);
    let radius = min(params.values.x, params.values.y * metres_per_pixel);
    if radius < 1.5 * metres_per_pixel {
        textureStore(occlusion_out, pixel, vec4(1.0));
        return;
    }
    // The pattern changes at every frame only for who puts the frames together (temporal
    // antialiasing gives the view a negative mip bias): for the others it would flicker.
    let frame = select(0u, params.counts.z % 64u, view.mip_bias < 0.0);
    let at = vec2<f32>(id.xy) + 5.588238 * f32(frame);
    let turn = noise(at);
    let jitter = noise(at.yx + vec2(17.0, 31.0));
    let slices = params.counts.x;
    var visible = 0.0;
    for (var slice = 0u; slice < slices; slice++) {
        let phi = (f32(slice) + turn) * PI / f32(slices);
        // The direction of the slice in view space, at right angles to the line of sight.
        let direction = vec3(cos(phi), sin(phi), 0.0);
        let along = normalize(direction - to_camera * dot(direction, to_camera));
        let axis = cross(along, to_camera);
        let projected = normal - axis * dot(normal, axis);
        let projected_length = length(projected);
        if projected_length < 1e-4 {
            continue;
        }
        let cos_n = saturate(dot(projected, to_camera) / projected_length);
        let n = sign(dot(along, projected)) * acos(cos_n);
        // The horizons of the open surface, on the side of `along` and on the other.
        let low_ahead = cos(n + HALF_PI);
        let low_behind = cos(n - HALF_PI);
        let ahead = horizon(p, to_camera, along, radius, jitter, low_ahead, size);
        let behind = horizon(p, to_camera, -along, radius, jitter, low_behind, size);
        let h_behind = n + clamp(-acos(clamp(behind, -1.0, 1.0)) - n, -HALF_PI, HALF_PI);
        let h_ahead = n + clamp(acos(clamp(ahead, -1.0, 1.0)) - n, -HALF_PI, HALF_PI);
        visible += projected_length * (arc(h_behind, n, cos_n) + arc(h_ahead, n, cos_n));
    }
    // Not held below 1 here: over a slanted surface a slice alone is above or below it,
    // and it is their average over the pattern (the composite takes it) that is right.
    textureStore(occlusion_out, pixel, vec4(max(visible / f32(slices), 0.0), 0.0, 0.0, 0.0));
}
