// Water on the lens (see `lens_wetness.rs`).
//
// Drops: a grid of cells over the picture, each with at most one drop at a
// random place, size and age; inside a drop the picture is seen through a
// small lens (bent and flipped a little), with a darker rim. The sheet: the
// picture runs in vertical streaks that slide down, and the drops of the
// draining sheet are many and small.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct Lens {
    sheet: f32,
    drops: f32,
    time: f32,
    aspect: f32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> lens: Lens;

fn hash(p: vec2<f32>) -> vec3<f32> {
    var q = vec3<f32>(dot(p, vec2<f32>(127.1, 311.7)), dot(p, vec2<f32>(269.5, 183.3)), dot(p, vec2<f32>(419.2, 371.9)));
    return fract(sin(q) * 43758.5453);
}

// The bend of the drops of one layer of cells; z: how much of the pixel is
// under a drop.
fn drops(uv: vec2<f32>, cells: f32, amount: f32, slide: f32) -> vec3<f32> {
    let p = vec2<f32>(uv.x * lens.aspect, uv.y) * cells;
    let cell = floor(p);
    var out = vec3<f32>(0.0);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let c = cell + vec2<f32>(f32(x), f32(y));
            let h = hash(c);
            if h.z > amount {
                continue;
            }
            // Drops of the sheet slide down as they drain.
            let fall = fract(h.x * 7.0 + lens.time * slide * (0.3 + h.y));
            let center = c + vec2<f32>(0.2 + 0.6 * h.x, 0.2 + 0.6 * fract(h.y + fall * slide));
            let radius = 0.15 + 0.25 * h.y;
            let d = (p - center) / radius;
            let r2 = dot(d, d);
            if r2 < 1.0 {
                let height = sqrt(1.0 - r2);
                out = vec3<f32>(d * (1.0 - height) * radius / cells, max(out.z, smoothstep(1.0, 0.7, r2)));
            }
        }
    }
    return out;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var uv = in.uv;
    // The sheet: vertical streaks running down.
    if lens.sheet > 0.0 {
        let column = floor(uv.x * 90.0);
        let h = hash(vec2<f32>(column, 3.0));
        let run = sin((uv.y * 6.0 - lens.time * (1.5 + h.x * 2.0)) * 6.2831 + h.y * 20.0);
        uv.x += run * 0.004 * lens.sheet * h.z;
        uv.y += 0.01 * lens.sheet * (1.0 - uv.y);
    }
    let big = drops(uv, 9.0, lens.drops * 0.6, 0.0);
    let small = drops(uv, 22.0, max(lens.drops * 0.4, lens.sheet * 0.8), lens.sheet);
    let bend = big.xy + small.xy;
    let wet = max(big.z, small.z);
    var color = textureSampleLevel(source, source_sampler, clamp(uv - bend * 2.0, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
    // The rim of a drop is darker, its middle a touch brighter.
    color = vec4<f32>(color.rgb * (1.0 - 0.25 * wet * (1.0 - wet) * 4.0) + 0.03 * wet, color.a);
    // A draining sheet blurs the whole picture a little.
    if lens.sheet > 0.0 {
        let blur = 0.003 * lens.sheet;
        let around = textureSampleLevel(source, source_sampler, uv + vec2<f32>(blur, 0.0), 0.0) + textureSampleLevel(source, source_sampler, uv - vec2<f32>(blur, 0.0), 0.0)
            + textureSampleLevel(source, source_sampler, uv + vec2<f32>(0.0, blur), 0.0) + textureSampleLevel(source, source_sampler, uv - vec2<f32>(0.0, blur), 0.0);
        color = mix(color, around * 0.25, 0.6 * lens.sheet);
    }
    return color;
}
