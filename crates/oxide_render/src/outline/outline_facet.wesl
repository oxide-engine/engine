// The Facet part of the selection outline mask (`outline/mod.rs`): the
// pixels of Facet's visibility buffer that belong to an outlined instance,
// with their exact depth. A pixel names a cluster of `visible`, whose `x` is
// the index of the instance; `classes` gives its class (0: not outlined).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var visbuffer: texture_storage_2d<r64uint, read>;
@group(0) @binding(1) var<storage, read> visible: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> classes: array<u32>;
@if(MULTISAMPLED)
@group(0) @binding(3) var scene_depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(3) var scene_depth: texture_depth_2d;

const HIDDEN: u32 = 4u;

struct MaskOutput {
    @location(0) tier: u32,
    @builtin(frag_depth) depth: f32,
}

fn scene_depth_at(pixel: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(scene_depth));
    let at = clamp(pixel, vec2<i32>(0), size - 1);
    return textureLoad(scene_depth, at, 0);
}

/// As in `outline_mask.wesl`: the scene is in front at the pixel and around it.
fn hidden(pixel: vec2<i32>, depth: f32) -> bool {
    let limit = depth * 1.01 + 1e-7;
    let offsets = array<vec2<i32>, 5>(vec2(0, 0), vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1));
    for (var i = 0; i < 5; i++) {
        if scene_depth_at(pixel + offsets[i]) <= limit {
            return false;
        }
    }
    return true;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> MaskOutput {
    let pixel = vec2<u32>(in.position.xy);
    let vis = textureLoad(visbuffer, pixel).r;
    let depth_bits = u32(vis >> 32u);
    if depth_bits == 0u {
        discard;
    }
    let instance = visible[u32(vis & 0xfffffffflu) >> 7u].x;
    if instance >= arrayLength(&classes) {
        discard;
    }
    let tier = classes[instance];
    if tier == 0u {
        discard;
    }
    let depth = bitcast<f32>(depth_bits);
    return MaskOutput(tier | select(0u, HIDDEN, hidden(vec2<i32>(pixel), depth)), depth);
}
