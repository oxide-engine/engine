// The picture that FSR put together, where the rest of the frame looks for it. Its alpha is
// the locks of FSR.

@group(0) @binding(0) var history: texture_2d<f32>;

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4(textureLoad(history, vec2<i32>(position.xy), 0).rgb, 1.0);
}
