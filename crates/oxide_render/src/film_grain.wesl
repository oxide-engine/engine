// Grana della pellicola (vedi `film_grain.rs`): rumore a valore con grani di
// `size` pixel, nuovo a ogni frame, aggiunto in uno spazio percettivo
// (radice quadrata della luce) e più debole nelle luci.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct FilmGrain {
    intensity: f32,
    size: f32,
    highlights: f32,
    frame: u32,
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> grain: FilmGrain;

/// pcg3d (Jarzynski e Olano): tre interi in, un valore in [0, 1) out.
fn hash(v: vec3<u32>) -> f32 {
    var p = v * 1664525u + 1013904223u;
    p.x += p.y * p.z;
    p.y += p.z * p.x;
    p.z += p.x * p.y;
    p ^= p >> vec3(16u);
    p.x += p.y * p.z;
    return f32(p.x >> 8u) / 16777216.0;
}

/// Rumore a valore liscio, in [-1, 1], con celle di `size` pixel.
fn noise(position: vec2<f32>) -> f32 {
    let p = position / grain.size;
    let cell = floor(p);
    let f = p - cell;
    let t = f * f * (3.0 - 2.0 * f);
    let c = vec2<u32>(vec2<i32>(cell) + 65536);
    let frame = grain.frame;
    let a = hash(vec3(c, frame));
    let b = hash(vec3(c + vec2(1u, 0u), frame));
    let d = hash(vec3(c + vec2(0u, 1u), frame));
    let e = hash(vec3(c + vec2(1u, 1u), frame));
    return mix(mix(a, b, t.x), mix(d, e, t.x), t.y) * 2.0 - 1.0;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureLoad(source, vec2<i32>(in.position.xy), 0);
    let perceptual = sqrt(max(color.rgb, vec3(0.0)));
    let luma = dot(perceptual, vec3(0.2126, 0.7152, 0.0722));
    // Piena nelle ombre e nei toni medi, `highlights` nelle luci.
    let response = mix(1.0, grain.highlights, smoothstep(0.4, 1.0, luma));
    let n = noise(in.position.xy) * grain.intensity * 0.12 * response;
    let grained = max(perceptual + vec3(n), vec3(0.0));
    return vec4(grained * grained, color.a);
}
