// The last pass of a Live output: the warped mesh carries the picture
// coordinate of each vertex; this samples the region of the canvas, applies
// the soft-edge blend and the brightness, and while calibrating draws the
// warp grid over the picture.
//
// The blend matches `warp::blend_factor` in Rust (unit-tested there): an S
// ramp per edge, corrected for the projector's gamma so two overlapping
// ramps add up to one on the wall.

import bevy_sprite_render::mesh2d::vertex_output::VertexOutput;

struct Output {
    // x, y, width, height of the region in 0..1 of the canvas.
    region: vec4<f32>,
    // Blend widths: left, right, top, bottom (fraction of the picture).
    blend: vec4<f32>,
    // x: gamma, y: curve, z: brightness, w: 1 while calibrating.
    params: vec4<f32>,
    // x, y: grid columns and rows; z: 1 when the picture is missing.
    grid: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> output: Output;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var picture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var picture_sampler: sampler;

fn ramp(distance: f32, width: f32, curve: f32) -> f32 {
    if width <= 0.0 {
        return 1.0;
    }
    let f = clamp(distance / width, 0.0, 1.0);
    let p = max(curve, 0.1);
    if f < 0.5 {
        return 0.5 * pow(2.0 * f, p);
    }
    return 1.0 - 0.5 * pow(2.0 * (1.0 - f), p);
}

// Distance in pixels from the nearest grid line, for lines of `count` cells.
fn line(coord: f32, count: f32) -> f32 {
    let x = coord * count;
    let d = abs(x - round(x));
    return d / max(fwidth(x), 1e-5);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let source = output.region.xy + uv * output.region.zw;
    var color = textureSample(picture, picture_sampler, source).rgb;
    if output.grid.z > 0.5 {
        color = vec3(0.0);
    }

    let b = output.blend;
    let curve = output.params.y;
    var f = ramp(uv.x, b.x, curve) * ramp(1.0 - uv.x, b.y, curve) * ramp(uv.y, b.z, curve) * ramp(1.0 - uv.y, b.w, curve);
    f = pow(f, 2.2 / max(output.params.x, 0.1));
    color = color * f * output.params.z;

    if output.params.w > 0.5 {
        // The warp grid (cells of the control points) and a finer one.
        let cells = max(output.grid.xy - vec2(1.0), vec2(1.0));
        let major = min(line(uv.x, cells.x), line(uv.y, cells.y));
        let minor = min(line(uv.x, cells.x * 4.0), line(uv.y, cells.y * 4.0));
        let border = min(min(uv.x, 1.0 - uv.x) / max(fwidth(uv.x), 1e-5), min(uv.y, 1.0 - uv.y) / max(fwidth(uv.y), 1e-5));
        color = mix(color, vec3(0.25, 0.75, 1.0), 0.35 * (1.0 - smoothstep(0.5, 1.2, minor)));
        color = mix(color, vec3(0.3, 0.85, 1.0), 1.0 - smoothstep(0.8, 1.6, major));
        color = mix(color, vec3(1.0, 0.62, 0.2), 1.0 - smoothstep(1.0, 2.0, border));
        // Where the blend ramps run: a faint red tint.
        if f < 0.999 {
            color = mix(color, vec3(1.0, 0.2, 0.2), 0.12);
        }
    }
    return vec4(color, 1.0);
}
