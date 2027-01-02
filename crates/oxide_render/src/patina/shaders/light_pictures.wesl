// The picture of a light (`LightPattern`) made small, for the light Patina bounces
// (see `light_pictures.rs`): each texel is the average of what it covers.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var picture_sampler: sampler;

// `SIDE` in `light_pictures.rs`.
const SIDE: f32 = 64.0;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    // The mip where a texel is as wide as one of ours. A picture without mips is read more
    // times instead: once every two texels, that the sampler puts together.
    let wanted = log2(max(max(size.x, size.y) / SIDE, 1.0));
    let level = min(floor(wanted), f32(textureNumLevels(picture) - 1u));
    let taps = u32(clamp(ceil(exp2(wanted - level) * 0.5), 1.0, 32.0));
    var sum = 0.0;
    for (var y = 0u; y < taps; y++) {
        for (var x = 0u; x < taps; x++) {
            let within = (vec2(f32(x), f32(y)) + 0.5) / f32(taps) - 0.5;
            sum += textureSampleLevel(picture, picture_sampler, in.uv + within / SIDE, level).r;
        }
    }
    return vec4(sum / f32(taps * taps), 0.0, 0.0, 1.0);
}
