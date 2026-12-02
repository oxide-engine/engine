// Composite di Patina (cap. 01 §1.5): l'irradianza indiretta del final gather,
// moltiplicata per il colore diffuso del G-buffer, si somma alla scena dopo la
// luce diretta (`final = sceneColour + indirect`, R01-23).

import bevy_render::view::View;

struct CompositeParams {
    // x: 1 = split screen (metà sinistra senza Patina).
    flags: vec4<u32>,
    // x: pre-esposizione della cache.
    values: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: CompositeParams;
@group(0) @binding(2) var gbuffer: texture_2d<u32>;
@group(0) @binding(3) var depth_buffer: texture_depth_2d;
@group(0) @binding(4) var irradiance: texture_2d<f32>;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let size = vec2<f32>(textureDimensions(depth_buffer));
    if params.flags.x == 1u && in.position.x < size.x * 0.5 {
        return vec4(0.0);
    }
    if textureLoad(depth_buffer, pixel, 0) <= 0.0 {
        return vec4(0.0);
    }
    let g = textureLoad(gbuffer, pixel, 0);
    // Materiali unlit: nessuna luce indiretta.
    if (((g.w >> 24u) & 0xFFu) & 1u) != 0u {
        return vec4(0.0);
    }
    let base = pow(unpack4x8unorm(g.x).rgb, vec3(2.2));
    let metallic = unpack4x8unorm(g.z).y;
    let occlusion = unpack4x8unorm(g.z).z;
    let diffuse = base * (1.0 - metallic);
    let e = textureLoad(irradiance, pixel, 0).rgb;
    // Dalla pre-esposizione fissa della cache all'esposizione della vista.
    let radiance = e * diffuse / 3.14159265 * occlusion / params.values.x * view.exposure;
    return vec4(radiance, 0.0);
}
