// The light of a cloudy sky (`weather/overcast.rs`): the sky's environment map, which
// Bevy renders without clouds, goes towards the grey of an overcast sky.

struct Overcast {
    // The mean luminance of the cloud cover, cd/m² (as the map).
    luminance: f32,
    // How much of the sky is cloud, 0–1.
    amount: f32,
    _pad: vec2<f32>,
}

@group(0) @binding(0) var clear_sky: texture_2d_array<f32>;
@group(0) @binding(1) var output: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(2) var<uniform> overcast: Overcast;

// How high a texel of the cube looks in the world, -1 to 1. The faces go +X -X +Y -Y
// +Z -Z, and the engine's cubemaps have +Y at the top (`axes::cube_direction`).
fn height_of(uv: vec2<f32>, face: u32) -> f32 {
    let p = uv * 2.0 - 1.0;
    var dir: vec3<f32>;
    switch face {
        case 0u: { dir = vec3<f32>(1.0, -p.y, -p.x); }
        case 1u: { dir = vec3<f32>(-1.0, -p.y, p.x); }
        case 2u: { dir = vec3<f32>(p.x, 1.0, p.y); }
        case 3u: { dir = vec3<f32>(p.x, -1.0, -p.y); }
        case 4u: { dir = vec3<f32>(p.x, -p.y, 1.0); }
        default: { dir = vec3<f32>(-p.x, -p.y, -1.0); }
    }
    return normalize(dir).y;
}

@compute @workgroup_size(8, 8, 1)
fn cover_sky(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(output);
    if id.x >= size.x || id.y >= size.y || id.z >= 6u {
        return;
    }
    let sky = textureLoad(clear_sky, vec2<i32>(id.xy), i32(id.z), 0).rgb;
    let up = height_of((vec2<f32>(id.xy) + 0.5) / vec2<f32>(size), id.z);
    // The CIE overcast sky: three times brighter overhead than at the horizon. Its mean
    // over the horizontal is 7/9 of the zenith. Below, a ground that sends back a fifth.
    let cover = overcast.luminance * 9.0 / 7.0 * (1.0 + 2.0 * max(up, 0.0)) / 3.0;
    let below = overcast.luminance * 0.2;
    let grey = mix(below, cover, smoothstep(-0.05, 0.05, up));
    let color = mix(sky, grey * vec3<f32>(0.93, 0.98, 1.05), overcast.amount);
    textureStore(output, vec2<i32>(id.xy), i32(id.z), vec4<f32>(color, 1.0));
}
