// Copia del G-buffer di una camera di cattura nell'atlas della surface cache
// (cap. 03 §6.3 e §6.6): albedo (radice della diffusa), normale nello spazio
// della card, emissivo pre-esposto, profondità lungo l'asse della card.

struct CaptureParams {
    // Rettangolo dell'atlas: x, y, w, h.
    rect: vec4<u32>,
    axis_x: vec4<f32>,
    axis_y: vec4<f32>,
    // w: pre-esposizione della luce in cache.
    axis_z: vec4<f32>,
};

@group(0) @binding(0) var gbuffer: texture_2d<u32>;
@group(0) @binding(1) var depth_buffer: texture_depth_2d;
@group(0) @binding(2) var albedo_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var normal_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(4) var emissive_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var depth_out: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var<uniform> params: CaptureParams;

fn octahedral_decode(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn rgb9e5_to_vec3(v: u32) -> vec3<f32> {
    let exponent = i32(extractBits(v, 27u, 5u)) - 15 - 9;
    let scale = exp2(f32(exponent));
    return vec3(f32(extractBits(v, 0u, 9u)), f32(extractBits(v, 9u, 9u)), f32(extractBits(v, 18u, 9u))) * scale;
}

@compute @workgroup_size(8, 8, 1)
fn capture(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.rect.zw) {
        return;
    }
    // La cattura riempie tutta l'immagine: il texel della card si legge al
    // punto corrispondente (campionamento al centro del texel).
    let capture_size = vec2<f32>(textureDimensions(depth_buffer));
    let pixel = vec2<i32>((vec2<f32>(id.xy) + 0.5) / vec2<f32>(params.rect.zw) * capture_size);
    let out = vec2<i32>(params.rect.xy + id.xy);
    let ndc_depth = textureLoad(depth_buffer, pixel, 0);
    if ndc_depth <= 0.0 {
        // Nessuna geometria: profondità 1.0 = texel non valido (R03-02).
        textureStore(albedo_out, out, vec4(0.0));
        textureStore(normal_out, out, vec4(0.5, 0.5, 0.0, 0.0));
        textureStore(emissive_out, out, vec4(0.0));
        textureStore(depth_out, out, vec4(1.0));
        return;
    }
    let g = textureLoad(gbuffer, pixel, 0);
    let color_roughness = unpack4x8unorm(g.x);
    let props = unpack4x8unorm(g.z);
    let base_color = pow(color_roughness.rgb, vec3(2.2));
    let metallic = props.y;
    let diffuse = base_color * (1.0 - metallic);
    let normal_packed = g.w;
    let n = octahedral_decode(vec2(f32(normal_packed & 0xFFFu), f32((normal_packed >> 12u) & 0xFFFu)) / 4095.0);
    let card_normal = vec2(dot(n, params.axis_x.xyz), dot(n, params.axis_y.xyz));
    let emissive = rgb9e5_to_vec3(g.y) * params.axis_z.w;
    // Proiezione ortografica reverse-Z: 1 sulla faccia della card, 0 in fondo.
    let card_depth = min(1.0 - ndc_depth, 0.99998);
    textureStore(albedo_out, out, vec4(sqrt(diffuse), 1.0));
    textureStore(normal_out, out, vec4(card_normal * 0.5 + 0.5, 0.0, 1.0));
    textureStore(emissive_out, out, vec4(emissive, 1.0));
    textureStore(depth_out, out, vec4(card_depth));
}
