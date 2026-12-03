// Ingrandimento bicubico (Catmull-Rom) in nove campioni bilineari.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let p = in.uv * size;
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
    var color = vec3(0.0);
    var low = vec3(1e9);
    var high = vec3(0.0);
    let xs = array<f32, 3>(p0.x, p12.x, p3.x);
    let ys = array<f32, 3>(p0.y, p12.y, p3.y);
    let wx = array<f32, 3>(w0.x, w12.x, w3.x);
    let wy = array<f32, 3>(w0.y, w12.y, w3.y);
    for (var y = 0; y < 3; y++) {
        for (var x = 0; x < 3; x++) {
            let s = textureSampleLevel(source, linear_sampler, vec2(xs[x], ys[y]), 0.0).rgb;
            color += s * wx[x] * wy[y];
            low = min(low, s);
            high = max(high, s);
        }
    }
    // Niente aloni attorno ai bordi molto contrastati.
    return vec4(clamp(color, low, high), 1.0);
}
