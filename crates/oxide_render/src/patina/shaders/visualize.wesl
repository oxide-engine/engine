// Visualizer di Patina: sostituisce l'immagine finale con un buffer intermedio.
// Gira dopo il tonemapping: i valori scritti sono colori di debug lineari in [0, 1].

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, trace_global_sdf, MeshSdfHit, cull_slice, cull_cell, cull_info, cull_objects,
};

struct VisualizeParams {
    mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var gbuffer: texture_2d<u32>;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var source: texture_2d<f32>;
@group(0) @binding(4) var<uniform> params: VisualizeParams;

const MODE_OVERVIEW: u32 = 0u;
const MODE_BASE_COLOR: u32 = 1u;
const MODE_NORMAL: u32 = 2u;
const MODE_ROUGHNESS: u32 = 3u;
const MODE_METALLIC: u32 = 4u;
const MODE_EMISSIVE: u32 = 5u;
const MODE_DEPTH: u32 = 6u;
const MODE_MESH_SDF: u32 = 7u;
const MODE_GLOBAL_SDF: u32 = 8u;
const MODE_CULL_GRID: u32 = 9u;

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// --- Decodifica del G-buffer deferred di Bevy 0.20 (bevy_pbr/deferred) -------
// x: base color sRGB (pow 1/2.2) + perceptual roughness, unorm 4x8
// y: emissivo rgb9e5
// z: reflectance, metallic, occlusione, clearcoat, unorm 4x8
// w: normale ottaedrica 2x12 bit + 8 bit di flag

fn octahedral_decode(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn unpack_normal(packed: u32) -> vec3<f32> {
    let x = f32(packed & 0xFFFu) / 4095.0;
    let y = f32((packed >> 12u) & 0xFFFu) / 4095.0;
    return octahedral_decode(vec2(x, y));
}

fn rgb9e5_to_vec3(v: u32) -> vec3<f32> {
    let exponent = i32(extractBits(v, 27u, 5u)) - 15 - 9;
    let scale = exp2(f32(exponent));
    return vec3(
        f32(extractBits(v, 0u, 9u)),
        f32(extractBits(v, 9u, 9u)),
        f32(extractBits(v, 18u, 9u)),
    ) * scale;
}

// --- Colori di debug ----------------------------------------------------------

// Rampa "turbo" approssimata (Google, polinomio di Mikhailov), per le heatmap.
fn turbo(x_in: f32) -> vec3<f32> {
    let x = saturate(x_in);
    let r = vec4(0.13572138, 4.61539260, -42.66032258, 132.13108234);
    let g = vec4(0.09140261, 2.19418839, 4.84296658, -14.18503333);
    let b = vec4(0.10667330, 12.64194608, -60.58204836, 110.36276771);
    let r2 = vec2(-152.94239396, 59.28637943);
    let g2 = vec2(4.27729857, 2.82956604);
    let b2 = vec2(-89.90310912, 27.34824973);
    let v4 = vec4(1.0, x, x * x, x * x * x);
    let v2 = v4.zw * v4.z;
    return vec3(
        dot(v4, r) + dot(v2, r2),
        dot(v4, g) + dot(v2, g2),
        dot(v4, b) + dot(v2, b2),
    );
}

// Il cielo (nessuna superficie) in grigio scuro a scacchi, per distinguerlo dal nero.
fn sky_pattern(pixel: vec2<i32>) -> vec3<f32> {
    let checker = ((pixel.x / 16) + (pixel.y / 16)) & 1;
    return select(vec3(0.05), vec3(0.08), checker == 1);
}

// Colore stabile per un indice (oggetto, clipmap).
fn hue(index: u32) -> vec3<f32> {
    let h = fract(f32(index) * 0.61803398875);
    return saturate(abs(fract(h + vec3(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0) * 0.6 + 0.4;
}

// Ombreggiatura semplice per leggere la forma: luce fissa dall'alto di lato.
fn shade(normal: vec3<f32>) -> f32 {
    return 0.35 + 0.65 * max(dot(normal, normalize(vec3(0.4, 0.8, 0.3))), 0.0);
}

// Raggio della camera per un pixel (centro del pixel), nel mondo.
fn camera_ray(pixel: vec2<i32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_buffer));
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let far = view.world_from_clip * vec4(ndc, 1e-4, 1.0);
    return normalize(far.xyz / far.w - view.world_position);
}

fn visualize_sdf(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    let origin = view.world_position;
    let dir = camera_ray(pixel);
    if mode == MODE_GLOBAL_SDF {
        let hit = trace_global_sdf(origin, dir, 0.0, 400.0);
        if !hit.hit {
            return sky_pattern(pixel);
        }
        return hue(hit.clipmap + 3u) * shade(hit.normal);
    }
    if mode == MODE_CULL_GRID {
        let depth = textureLoad(depth_buffer, pixel, 0);
        if depth <= 0.0 {
            return sky_pattern(pixel);
        }
        let linear_depth = view.clip_from_view[3][2] / depth;
        let count = cull_cell(vec2<u32>(pixel), cull_slice(linear_depth)).y;
        let g = textureLoad(gbuffer, pixel, 0);
        let n = unpack_normal(g.w);
        return turbo(f32(count) / 32.0) * shade(n);
    }
    // Mesh SDF: tutte le slice della tile, oggetto per oggetto; vince il più vicino.
    var best = MeshSdfHit(false, 1e6, vec3(0.0), 0u, 0u);
    for (var slice = 0u; slice < cull_info.size.z; slice++) {
        let cell = cull_cell(vec2<u32>(pixel), slice);
        for (var i = 0u; i < cell.y; i++) {
            let object = cull_objects[cell.x + i];
            let hit = trace_mesh_sdf(object, origin, dir, best.t);
            if hit.hit && hit.t < best.t {
                best = hit;
            }
        }
    }
    if !best.hit {
        return sky_pattern(pixel);
    }
    return hue(best.object) * shade(best.normal);
}

fn visualize_mode(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    if mode >= MODE_MESH_SDF {
        return visualize_sdf(mode, pixel);
    }
    let depth = textureLoad(depth_buffer, pixel, 0);
    if mode != MODE_OVERVIEW && depth <= 0.0 {
        return sky_pattern(pixel);
    }
    let g = textureLoad(gbuffer, pixel, 0);
    let color_roughness = unpack4x8unorm(g.x);
    let props = unpack4x8unorm(g.z);
    switch mode {
        case MODE_BASE_COLOR: {
            return pow(color_roughness.rgb, vec3(2.2));
        }
        case MODE_NORMAL: {
            return unpack_normal(g.w) * 0.5 + 0.5;
        }
        case MODE_ROUGHNESS: {
            return vec3(color_roughness.a);
        }
        case MODE_METALLIC: {
            return vec3(props.y);
        }
        case MODE_EMISSIVE: {
            // L'emissivo nel G-buffer è già moltiplicato per l'esposizione della vista.
            let e = rgb9e5_to_vec3(g.y);
            return e / (1.0 + e);
        }
        case MODE_DEPTH: {
            // Reverse-Z infinito: profondità lineare = near / depth.
            let linear_depth = view.clip_from_view[3][2] / depth;
            // Scala logaritmica da 0,1 m a 1 km.
            let t = (log2(linear_depth) - log2(0.1)) / (log2(1000.0) - log2(0.1));
            return turbo(t);
        }
        default: {
            return vec3(1.0, 0.0, 1.0);
        }
    }
}

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    let pixel = vec2<i32>(in.position.xy);
    if params.mode != MODE_OVERVIEW {
        return vec4(visualize_mode(params.mode, pixel), 1.0);
    }

    // Overview: griglia 3 × 2 con l'immagine finale e i canali del G-buffer.
    let grid = vec2(3.0, 2.0);
    let cell = floor(in.uv * grid);
    let local_uv = fract(in.uv * grid);
    // Bordo di un pixel tra le tile.
    let tile_pixel = local_uv * size / grid;
    if any(tile_pixel < vec2(1.0)) {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let sample_pixel = vec2<i32>(clamp(local_uv * size, vec2(0.0), size - 1.0));
    let tile = u32(cell.x) + u32(cell.y) * 3u;
    var color: vec3<f32>;
    switch tile {
        case 0u: { color = textureLoad(source, sample_pixel, 0).rgb; }
        case 1u: { color = visualize_mode(MODE_BASE_COLOR, sample_pixel); }
        case 2u: { color = visualize_mode(MODE_NORMAL, sample_pixel); }
        case 3u: { color = visualize_mode(MODE_ROUGHNESS, sample_pixel); }
        case 4u: { color = visualize_mode(MODE_EMISSIVE, sample_pixel); }
        default: { color = visualize_mode(MODE_DEPTH, sample_pixel); }
    }
    return vec4(color, 1.0);
}
