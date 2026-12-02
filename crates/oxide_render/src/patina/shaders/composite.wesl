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
@group(0) @binding(5) var reflections: texture_2d<f32>;

fn octahedral_decode_unorm(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

// BRDF ambientale approssimata (Karis): riflettanza speculare media per F0,
// roughness e N·V.
fn env_brdf(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let c0 = vec4(-1.0, -0.0275, -0.572, 0.022);
    let c1 = vec4(1.0, 0.0425, 1.04, -0.04);
    let r = roughness * c0 + c1;
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let ab = vec2(-1.04, 1.04) * a004 + r.zw;
    return f0 * ab.x + ab.y;
}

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
    let color_roughness = unpack4x8unorm(g.x);
    let base = pow(color_roughness.rgb, vec3(2.2));
    let roughness = color_roughness.a;
    let props = unpack4x8unorm(g.z);
    let metallic = props.y;
    let occlusion = props.z;
    let diffuse = base * (1.0 - metallic);
    let e = textureLoad(irradiance, pixel, 0).rgb;
    // Speculare: riflessioni tracciate sotto la roughness massima, sopra la
    // speculare ruvida approssimata con l'irradianza; dissolvenza su 0,1 (R08-01).
    let reflectance = props.x;
    let f0 = mix(vec3(0.16 * reflectance * reflectance), base, metallic);
    let depth = textureLoad(depth_buffer, pixel, 0);
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let p = w.xyz / w.w;
    let v = normalize(view.world_position - p);
    let n = octahedral_decode_unorm(vec2(f32(g.w & 0xFFFu), f32((g.w >> 12u) & 0xFFFu)) / 4095.0);
    let n_dot_v = saturate(dot(n, v));
    let traced = saturate((params.values.y - roughness) / 0.1);
    let rough_specular = e / 3.14159265;
    let reflected = textureLoad(reflections, pixel, 0).rgb;
    let specular = mix(rough_specular, reflected, traced) * env_brdf(f0, roughness, n_dot_v);
    // Dalla pre-esposizione fissa della cache all'esposizione della vista.
    let radiance = (e * diffuse / 3.14159265 * occlusion + specular) / params.values.x * view.exposure;
    return vec4(radiance, 0.0);
}
