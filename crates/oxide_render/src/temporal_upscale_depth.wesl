// The depth of a picture that temporal upscaling has made larger (`temporal_upscale.rs`): for
// each pixel of the window, the depth of the sample nearest to it. The effects that follow
// read the depth with the pixels of the picture they work on.
//
// The nearest and not a mean of the four around: between something near and something far there
// is nothing, and a depth halfway would have a blur of its own along every edge.

struct Params {
    /// Where in its pixel the scene was sampled, from the centre, in pixels drawn.
    jitter: vec2<f32>,
}

@group(0) @binding(0) var drawn: texture_depth_2d;
@group(0) @binding(1) var<uniform> params: Params;

@fragment
fn fragment(@location(0) uv: vec2<f32>) -> @builtin(frag_depth) f32 {
    let size = vec2<f32>(textureDimensions(drawn));
    let nearest = vec2<i32>(floor(uv * size - params.jitter));
    return textureLoad(drawn, clamp(nearest, vec2(0), vec2<i32>(size) - 1), 0);
}
