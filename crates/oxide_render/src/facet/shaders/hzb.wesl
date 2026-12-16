//! Facet: depth pyramid (HZB) for occlusion.
//!
//! Reverse-Z: larger = closer. Each texel keeps the *farthest* depth
//! (the minimum) of the pixels it covers, so an object that is closer than
//! no point of the rectangle it occupies is surely hidden.
//! Level 0 has half the resolution of the view (one texel = 2×2 pixels).

struct Immediates {
    width: u32,
    height: u32,
    /// 1 = also merge the depth of the visibility buffer.
    use_visbuffer: u32,
    _pad: u32,
}

@group(0) @binding(0) var depth: texture_depth_2d;
@group(0) @binding(1) var visbuffer: texture_storage_2d<r64uint, read>;
@group(0) @binding(2) var previous_level: texture_2d<f32>;
@group(0) @binding(3) var destination: texture_storage_2d<r32float, write>;

var<immediate> immediates: Immediates;

fn pixel_depth(p: vec2<u32>) -> f32 {
    // Outside the view: very far away, i.e. no occlusion.
    if p.x >= immediates.width || p.y >= immediates.height {
        return 0.0;
    }
    var d = textureLoad(depth, p, 0);
    if immediates.use_visbuffer == 1u {
        d = max(d, bitcast<f32>(u32(textureLoad(visbuffer, p).r >> 32u)));
    }
    return d;
}

@compute @workgroup_size(8, 8, 1)
fn first_level(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(destination);
    if any(id.xy >= size) {
        return;
    }
    let p = id.xy * 2u;
    let d = min(
        min(pixel_depth(p), pixel_depth(p + vec2(1u, 0u))),
        min(pixel_depth(p + vec2(0u, 1u)), pixel_depth(p + vec2(1u, 1u))),
    );
    textureStore(destination, id.xy, vec4(d));
}

@compute @workgroup_size(8, 8, 1)
fn next_level(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(destination);
    if any(id.xy >= size) {
        return;
    }
    let source_size = textureDimensions(previous_level);
    let p = id.xy * 2u;
    var d = 1.0;
    for (var dy = 0u; dy < 2u; dy++) {
        for (var dx = 0u; dx < 2u; dx++) {
            let q = p + vec2(dx, dy);
            // An odd level has the last row or column without a partner:
            // outside the source level it counts as "very far away".
            let v = select(0.0, textureLoad(previous_level, q, 0).r, all(q < source_size));
            d = min(d, v);
        }
    }
    textureStore(destination, id.xy, vec4(d));
}
