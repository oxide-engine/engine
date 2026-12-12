//! Facet: raster nel visibility buffer e resolve.
//!
//! Il formato delle pagine è descritto in `facet/core/format.rs`: le funzioni
//! di decodifica qui sotto ne sono lo specchio (vedi `decode_vertex`).

import bevy_render::view::View;
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::deferred::types::{
    pack_24bit_normal_and_flags, pack_unorm4x8_, DEFERRED_FLAGS_UNLIT_BIT, DEFERRED_FLAGS_FOG_ENABLED_BIT,
    DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT,
};
import bevy_pbr::render::rgb9e5::vec3_to_rgb9e5_;
import bevy_render::utils::octahedral_encode;

// Le texture dell'alpha mask sono una binding array.
enable wgpu_binding_array;

struct Instance {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    mesh: u32,
    /// Indice del materiale.
    _pad0: u32,
    /// Distanza dalla camera oltre la quale non si disegna (0 = sempre).
    draw_distance: f32,
    /// Vento nei 16 bit bassi, nei bit 16–30 il margine del World Position
    /// Offset in centimetri, bit 31: non proietta ombre.
    flags: u32,
}

struct MeshInfo {
    grid: i32,
    root_node: u32,
    page_table: u32,
    group_bits: u32,
    aabb_min: vec3<f32>,
    node_offset: u32,
    aabb_max: vec3<f32>,
    _pad: u32,
}

struct Immediates {
    a: u32,
    b: u32,
}

@group(0) @binding(0) var<storage, read> pages: array<u32>;
/// Cluster da disegnare: (istanza, prima parola della pagina, cluster nella pagina, 0).
@group(0) @binding(1) var<storage, read> visible: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> instances: array<Instance>;
@group(0) @binding(3) var<storage, read> meshes: array<MeshInfo>;
@group(0) @binding(4) var visbuffer_atomic: texture_storage_2d<r64uint, atomic>;
@group(0) @binding(5) var<uniform> view: View;
@group(0) @binding(6) var visbuffer_read: texture_storage_2d<r64uint, read>;
@group(0) @binding(7) var visbuffer_write: texture_storage_2d<r64uint, write>;
/// Argomenti del culling (in sola lettura): quanti cluster al raster software.
@group(0) @binding(16) var<storage, read> args: array<u32>;
/// Overdraw: scritture per pixel, solo con la vista relativa. In the software
/// raster of a shadow map (`immediates.b == RASTER_SHADOW_DEPTH`) it holds the
/// depth instead (bits of a float, reverse-Z: `atomicMax` keeps the nearest).
@group(0) @binding(17) var overdraw_atomic: texture_storage_2d<r32uint, atomic>;
@group(0) @binding(18) var overdraw_read: texture_storage_2d<r32uint, read>;
@group(0) @binding(19) var overdraw_write: texture_storage_2d<r32uint, write>;
/// Argomenti della passata 1 (nella passata 1: zeri): da dove proseguono le
/// metà della lista dei visibili nella passata 2.
@group(0) @binding(20) var<storage, read> first_args: array<u32>;

var<immediate> immediates: Immediates;

/// `GpuAlphaMaterial` in `material.rs`: il test dell'alpha mask nel raster.
struct AlphaMaterial {
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    /// Zero o negativa: materiale opaco.
    cutoff: f32,
    base_alpha: f32,
    texture: u32,
    /// Gruppo del raster dei materiali Masked a grafo (`bins.wesl`), 0 = nessuno:
    /// i cluster del gruppo li disegna la pipeline del loro grafo.
    raster_bin: u32,
    _pad1: u32,
    _pad2: u32,
}

const NO_TEXTURE: u32 = 0xffffffffu;

@group(1) @binding(30) var<storage, read> alpha_materials: array<AlphaMaterial>;
/// Texture del colore dei materiali con alpha mask (`MAX_ALPHA_TEXTURES`).
@group(1) @binding(31) var alpha_textures: binding_array<texture_2d<f32>, 256>;
@group(1) @binding(32) var alpha_sampler: sampler;

/// Raster dei materiali Masked a grafo (vedi `bins.wesl`): per gruppo gli
/// argomenti del draw, poi dove comincia il gruppo in `binned`, che ha gli
/// indici dei cluster nella lista dei visibili.
@group(0) @binding(33) var<storage, read> bins: array<u32>;
@group(0) @binding(34) var<storage, read> binned: array<u32>;
const BIN_OFFSETS: u32 = 256u;

/// Il cluster `item` si disegna con la pipeline del suo grafo, non qui.
fn in_raster_bin(item: vec4<u32>) -> bool {
    return alpha_materials[instances[item.x]._pad0].raster_bin != 0u;
}

const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;
// Come in `cull.wesl`.
const VISIBLE_CAPACITY: u32 = 2097152u;
const ARGS_SOFTWARE: u32 = 140u;
const ARGS_DRAW: u32 = 132u;

fn cluster_base(page: u32, cluster: u32) -> u32 {
    return page + PAGE_HEADER_WORDS + cluster * CLUSTER_HEADER_WORDS;
}

/// `count` bit (≤ 32) dal bit `bit` della pagina che inizia alla parola `page`.
fn read_bits(page: u32, bit: u32, count: u32) -> u32 {
    if count == 0u {
        return 0u;
    }
    let word = page + (bit >> 5u);
    let shift = bit & 31u;
    var value = pages[word] >> shift;
    if shift + count > 32u {
        value = value | (pages[word + 1u] << (32u - shift));
    }
    return extractBits(value, 0u, count);
}

fn decode_position(page: u32, c: u32, vertex: u32, grid: i32) -> vec3<f32> {
    let packed = pages[c + 7u];
    let bits = vec3<u32>(packed & 31u, (packed >> 5u) & 31u, (packed >> 10u) & 31u);
    var bit = pages[c + 1u] * 32u + vertex * (bits.x + bits.y + bits.z);
    let x = bitcast<i32>(pages[c + 4u]) + i32(read_bits(page, bit, bits.x));
    bit += bits.x;
    let y = bitcast<i32>(pages[c + 5u]) + i32(read_bits(page, bit, bits.y));
    bit += bits.y;
    let z = bitcast<i32>(pages[c + 6u]) + i32(read_bits(page, bit, bits.z));
    return vec3<f32>(f32(x), f32(y), f32(z)) * exp2(-f32(grid));
}

fn octahedral_decode(e: vec2<f32>) -> vec3<f32> {
    let f = e * 2.0 - 1.0;
    var n = vec3<f32>(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = max(-n.z, 0.0);
    n.x += select(t, -t, n.x >= 0.0);
    n.y += select(t, -t, n.y >= 0.0);
    return normalize(n);
}

fn decode_normal(page: u32, c: u32, vertex: u32) -> vec3<f32> {
    let n = pages[page + pages[c + 2u] + vertex * 2u];
    return octahedral_decode(vec2<f32>(f32(n & 0xffffu), f32(n >> 16u)) / 65535.0);
}

fn decode_uv(page: u32, c: u32, vertex: u32) -> vec2<f32> {
    let t = pages[page + pages[c + 2u] + vertex * 2u + 1u];
    let uv_min = vec2(bitcast<f32>(pages[c + 28u]), bitcast<f32>(pages[c + 29u]));
    let uv_scale = vec2(bitcast<f32>(pages[c + 30u]), bitcast<f32>(pages[c + 31u]));
    return uv_min + vec2(f32(t & 0xffffu), f32(t >> 16u)) / 65535.0 * uv_scale;
}

/// Colore per vertice (RGBA8 lineare); bianco se il cluster non ne ha.
fn decode_color(page: u32, c: u32, vertex: u32) -> vec4<f32> {
    let offset = pages[c + 23u];
    if offset == 0u {
        return vec4(1.0);
    }
    return unpack4x8unorm(pages[page + offset + vertex]);
}

/// Test dell'alpha mask con le derivate delle UV (raster hardware e ombre).
fn alpha_visible_grad(material: u32, raw_uv: vec2<f32>, raw_ddx: vec2<f32>, raw_ddy: vec2<f32>, vertex_alpha: f32) -> bool {
    let m = alpha_materials[material];
    if m.cutoff <= 0.0 {
        return true;
    }
    var alpha = m.base_alpha * vertex_alpha;
    if m.texture != NO_TEXTURE {
        let t = mat2x2<f32>(m.uv_x, m.uv_y);
        let uv = t * raw_uv + m.uv_offset;
        alpha *= textureSampleGrad(alpha_textures[m.texture], alpha_sampler, uv, t * raw_ddx, t * raw_ddy).a;
    }
    return alpha >= m.cutoff;
}

fn triangle_indices(page: u32, c: u32, triangle: u32) -> vec3<u32> {
    let packed = pages[page + pages[c + 3u] + triangle];
    return vec3<u32>(packed & 255u, (packed >> 8u) & 255u, (packed >> 16u) & 255u);
}

// ---------------------------------------------------------------------------
// Pulizia del visibility buffer. immediates = dimensione della vista.

@compute @workgroup_size(16, 16, 1)
fn clear(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= immediates.a || id.y >= immediates.b {
        return;
    }
    textureStore(visbuffer_write, id.xy, vec4(0lu));
    textureStore(overdraw_write, id.xy, vec4(0u));
}

// ---------------------------------------------------------------------------
// Raster hardware: un'istanza per cluster, 128 triangoli × 3 vertici. I
// triangoli oltre quelli del cluster diventano NaN e vengono scartati.

struct RasterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) packed_ids: u32,
    /// Slot del materiale e, solo con alpha mask, UV e alpha del vertice.
    @location(1) @interpolate(flat) material: u32,
    @location(2) uv: vec2<f32>,
    @location(3) alpha: f32,
}

/// Tempo di questo frame, nell'istanza 0 (vedi `bulk.rs`).
fn wind_time() -> f32 {
    return instances[0].world_from_local[0].x;
}

/// A point of the mesh in the world (Z up), bent by the wind when the instance
/// asks for it. What is higher bends more; plants close to each other do not
/// move in time.
fn place(instance: Instance, local: vec3<f32>, time: f32) -> vec3<f32> {
    var world = (instance.world_from_local * vec4(local, 1.0)).xyz;
    let wind = f32(instance.flags & 0xffffu) / 1024.0;
    if wind == 0.0 {
        return world;
    }
    let origin = instance.world_from_local[3].xyz;
    let height = max(world.z - origin.z, 0.0);
    let phase = dot(origin.xy, vec2(0.17, 0.11));
    let gust = 0.6 + 0.4 * sin(time * 0.7 + phase);
    let sway = sin(time * 2.1 + phase * 5.0) + 0.4 * sin(time * 4.7 + phase * 11.0 + dot(local, vec3(1.7, 0.9, 1.3)));
    let bend = wind * 0.12 * height * height / (1.0 + height) * (gust + 0.35 * sway * gust);
    world += vec3(0.5, 0.86, 0.0) * bend;
    world.z -= min(bend * bend / max(2.0 * height, 0.01), height * 0.5);
    return world;
}

@vertex
fn raster_vertex(@builtin(instance_index) instance_index: u32, @builtin(vertex_index) vertex: u32) -> RasterOutput {
    // I cluster per il raster hardware stanno in cima alla lista, al contrario.
    let index = VISIBLE_CAPACITY - 1u - (first_args[ARGS_DRAW + 1u] + instance_index);
    let item = visible[index];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let triangle = vertex / 3u;
    if triangle >= ((pages[c] >> 8u) & 255u) || in_raster_bin(item) {
        let nan = bitcast<f32>(0x7fc00000u);
        return RasterOutput(vec4(nan), 0u, 0u, vec2(0.0), 1.0);
    }
    let corner = triangle_indices(page, c, triangle)[vertex % 3u];
    let instance = instances[item.x];
    let local = decode_position(page, c, corner, meshes[instance.mesh].grid);
    let world = vec4(place(instance, local, wind_time()), 1.0);
    let material = instance._pad0;
    var uv = vec2(0.0);
    var alpha = 1.0;
    if alpha_materials[material].cutoff > 0.0 {
        uv = decode_uv(page, c, corner);
        alpha = decode_color(page, c, corner).a;
    }
    return RasterOutput(view.clip_from_world * world, (index << 7u) | triangle, material, uv, alpha);
}

@fragment
fn raster_fragment(in: RasterOutput) {
    // Derivate prima di ogni ramo (controllo di flusso uniforme).
    let ddx = dpdx(in.uv);
    let ddy = dpdy(in.uv);
    if !alpha_visible_grad(in.material, in.uv, ddx, ddy, in.alpha) {
        discard;
    }
    write_pixel(vec2<u32>(in.position.xy), in.position.z, in.packed_ids);
}

/// Ombre: solo il test alpha, la profondità la scrive la pipeline.
@fragment
fn shadow_fragment(in: RasterOutput) {
    let ddx = dpdx(in.uv);
    let ddy = dpdy(in.uv);
    if !alpha_visible_grad(in.material, in.uv, ddx, ddy, in.alpha) {
        discard;
    }
}

/// `immediates.b` of the software raster in a shadow map: depth only, into
/// `overdraw_atomic`, then `resolve_shadow` copies it into the shadow map.
const RASTER_SHADOW_DEPTH: u32 = 2u;

fn write_pixel(pixel: vec2<u32>, z: f32, packed_ids: u32) {
    if immediates.b == RASTER_SHADOW_DEPTH {
        // Clamped like the hardware raster of the cascades (unclipped depth):
        // casters behind the light's near plane flatten onto it.
        textureAtomicMax(overdraw_atomic, pixel, bitcast<u32>(clamp(z, 0.0, 1.0)));
        return;
    }
    textureAtomicMax(visbuffer_atomic, pixel, (u64(bitcast<u32>(z)) << 32u) | u64(packed_ids));
    if immediates.b == 1u {
        textureAtomicAdd(overdraw_atomic, pixel, 1u);
    }
}

// ---------------------------------------------------------------------------
// Raster software (spec §7): un workgroup per cluster. Ogni vertice si
// proietta una volta in memoria condivisa, poi un thread per triangolo copre
// i pixel del suo box con le edge function in virgola fissa (8 bit di
// sottopixel) e la regola top-left, come il raster hardware. Il triangolo è a
// due facce come nella pipeline hardware (niente culling delle facce).

var<workgroup> screen: array<vec3<f32>, 256>;
/// 1 / w in clip space per vertice, per interpolare le UV dell'alpha mask.
var<workgroup> screen_inv_w: array<f32, 256>;

/// Edge function in virgola fissa: positiva a sinistra di a → b.
fn edge(a: vec2<i32>, b: vec2<i32>, p: vec2<i32>) -> i32 {
    return (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
}

/// Spareggio dei pixel esattamente sul lato: uno solo dei due triangoli che
/// condividono un lato (percorso in versi opposti) lo prende.
fn top_left_bias(a: vec2<i32>, b: vec2<i32>) -> i32 {
    let d = b - a;
    return select(-1, 0, d.y > 0 || (d.y == 0 && d.x < 0));
}

@compute @workgroup_size(128, 1, 1)
fn raster_software(
    @builtin(workgroup_id) workgroup: vec3<u32>,
    @builtin(num_workgroups) workgroups: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let local_slot = workgroup.x + workgroup.y * workgroups.x;
    if local_slot >= args[ARGS_SOFTWARE + 3u] {
        return;
    }
    let slot = first_args[ARGS_SOFTWARE + 3u] + local_slot;
    let item = visible[slot];
    // Uniforme nel workgroup (un cluster): l'uscita precede la barriera.
    if in_raster_bin(item) {
        return;
    }
    let page = item.y;
    let c = cluster_base(page, item.z);
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let vertex_count = pages[c] & 255u;
    let triangle_count = (pages[c] >> 8u) & 255u;
    for (var v = lane; v < vertex_count; v += 128u) {
        let world = vec4(place(instance, decode_position(page, c, v, grid), wind_time()), 1.0);
        let clip = view.clip_from_world * world;
        let ndc = clip.xyz / clip.w;
        screen[v] = vec3((ndc.x * 0.5 + 0.5) * view.viewport.z, (0.5 - ndc.y * 0.5) * view.viewport.w, ndc.z);
        screen_inv_w[v] = 1.0 / clip.w;
    }
    workgroupBarrier();
    if lane >= triangle_count {
        return;
    }
    let tri = triangle_indices(page, c, lane);
    let s0 = screen[tri.x];
    var s1 = screen[tri.y];
    var s2 = screen[tri.z];
    // Vertici nell'ordine dei lati (si scambiano con s1/s2 qui sotto).
    var v1 = tri.y;
    var v2 = tri.z;

    let size = vec2<i32>(view.viewport.zw);
    let lo = max(vec2<i32>(floor(min(s0.xy, min(s1.xy, s2.xy)))), vec2(0));
    let hi = min(vec2<i32>(floor(max(s0.xy, max(s1.xy, s2.xy)))), size - 1);
    if any(lo > hi) || any(hi - lo > vec2(128)) {
        return;
    }
    let origin = vec2<f32>(lo);
    let p0 = vec2<i32>(round((s0.xy - origin) * 256.0));
    var p1 = vec2<i32>(round((s1.xy - origin) * 256.0));
    var p2 = vec2<i32>(round((s2.xy - origin) * 256.0));
    var area = edge(p0, p1, p2);
    if area == 0 {
        return;
    }
    if area < 0 {
        let tp = p1;
        p1 = p2;
        p2 = tp;
        let ts = s1;
        s1 = s2;
        s2 = ts;
        let tv = v1;
        v1 = v2;
        v2 = tv;
        area = -area;
    }
    let bias = vec3<i32>(top_left_bias(p1, p2), top_left_bias(p2, p0), top_left_bias(p0, p1));
    let z = vec3(s0.z, s1.z, s2.z) / f32(area);
    let packed_ids = (slot << 7u) | lane;

    // Alpha mask: UV con correzione prospettica, livello di mip unico per il
    // triangolo (rapporto tra le aree in texel e in pixel: sono piccoli).
    let alpha_material = alpha_materials[instance._pad0];
    let masked = alpha_material.cutoff > 0.0;
    let uv_transform = mat2x2<f32>(alpha_material.uv_x, alpha_material.uv_y);
    var uv0 = vec2(0.0);
    var uv1 = vec2(0.0);
    var uv2 = vec2(0.0);
    var vertex_alpha = vec3(1.0);
    var inv_w = vec3(1.0);
    var lod = 0.0;
    if masked {
        uv0 = uv_transform * decode_uv(page, c, tri.x) + alpha_material.uv_offset;
        uv1 = uv_transform * decode_uv(page, c, v1) + alpha_material.uv_offset;
        uv2 = uv_transform * decode_uv(page, c, v2) + alpha_material.uv_offset;
        vertex_alpha = vec3(decode_color(page, c, tri.x).a, decode_color(page, c, v1).a, decode_color(page, c, v2).a);
        inv_w = vec3(screen_inv_w[tri.x], screen_inv_w[v1], screen_inv_w[v2]);
        if alpha_material.texture != NO_TEXTURE {
            let texels = vec2<f32>(textureDimensions(alpha_textures[alpha_material.texture]));
            let e1 = (uv1 - uv0) * texels;
            let e2 = (uv2 - uv0) * texels;
            // Entrambe le aree sono doppie: il rapporto non cambia.
            let texel_area = abs(e1.x * e2.y - e1.y * e2.x);
            let pixel_area = f32(area) / 65536.0;
            lod = max(0.5 * log2(max(texel_area, 1e-12) / max(pixel_area, 1e-12)), 0.0);
        }
    }

    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            let p = vec2<i32>((x - lo.x) * 256 + 128, (y - lo.y) * 256 + 128);
            let w = vec3<i32>(edge(p1, p2, p), edge(p2, p0, p), edge(p0, p1, p));
            if all(w + bias >= vec3(0)) {
                if masked {
                    let pw = vec3<f32>(w) * inv_w;
                    let b = pw / (pw.x + pw.y + pw.z);
                    var alpha = alpha_material.base_alpha * dot(vertex_alpha, b);
                    if alpha_material.texture != NO_TEXTURE {
                        let uv = uv0 * b.x + uv1 * b.y + uv2 * b.z;
                        alpha *= textureSampleLevel(alpha_textures[alpha_material.texture], alpha_sampler, uv, lod).a;
                    }
                    if alpha < alpha_material.cutoff {
                        continue;
                    }
                }
                write_pixel(vec2<u32>(u32(x), u32(y)), dot(vec3<f32>(w), z), packed_ids);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shadow maps: the depth written by the software raster of one light view
// goes into its shadow map (depth test GreaterEqual, after the hardware
// raster), and the texture is cleared for the next light view on the way.

@group(0) @binding(35) var shadow_depth: texture_storage_2d<r32uint, read_write>;

@fragment
fn resolve_shadow(in: FullscreenVertexOutput) -> @builtin(frag_depth) f32 {
    let pixel = vec2<u32>(in.position.xy);
    let bits = textureLoad(shadow_depth, pixel).r;
    if bits == 0u {
        discard;
    }
    textureStore(shadow_depth, pixel, vec4(0u));
    return bitcast<f32>(bits);
}

// ---------------------------------------------------------------------------
// Resolve: profondità nel depth buffer della vista e colore (viste di debug o
// ombreggiatura provvisoria). immediates.a = modo.

const MODE_SHADED: u32 = 0u;
const MODE_TRIANGLES: u32 = 1u;
const MODE_CLUSTERS: u32 = 2u;
const MODE_INSTANCES: u32 = 3u;
const MODE_VIS_BUFFER: u32 = 4u;
const MODE_GROUPS: u32 = 5u;
const MODE_LOD_LEVEL: u32 = 6u;
const MODE_RASTER: u32 = 7u;
const MODE_OVERDRAW: u32 = 8u;
const MODE_OCCLUSION_PASS: u32 = 9u;
const MODE_PAGES: u32 = 10u;
const MODE_WIREFRAME: u32 = 11u;

struct ResolveOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

fn hash(x: u32) -> u32 {
    var v = x * 747796405u + 2891336453u;
    let w = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (w >> 22u) ^ w;
}

fn id_color(id: u32) -> vec3<f32> {
    let h = hash(id);
    let rgb = vec3<f32>(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0;
    return mix(rgb, vec3(1.0), 0.15);
}

fn ramp(t: f32) -> vec3<f32> {
    let c = clamp(t, 0.0, 1.0);
    return clamp(vec3(1.5 - abs(4.0 * c - 3.0), 1.5 - abs(4.0 * c - 2.0), 1.5 - abs(4.0 * c - 1.0)), vec3(0.0), vec3(1.0));
}

/// Distanza in pixel di `p` dal segmento `a`-`b`.
fn segment_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    return length(p - a - ab * t);
}

/// I bordi dei triangoli come nella vista Wireframe delle mesh normali. Dove i
/// triangoli sono di pochi pixel i bordi riempirebbero tutto di un colore
/// solo: lì si vede ogni triangolo con un tono suo.
fn wireframe_color(pixel: vec2<f32>, item: vec4<u32>, packed: u32) -> vec3<f32> {
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let page = item.y;
    let c = cluster_base(page, item.z);
    let tri = triangle_indices(page, c, packed & 127u);
    var screen: array<vec2<f32>, 3>;
    var behind = false;
    for (var i = 0u; i < 3u; i++) {
        let world = place(instance, decode_position(page, c, tri[i], grid), wind_time());
        let clip = view.clip_from_world * vec4(world, 1.0);
        behind = behind || clip.w <= 1e-4;
        screen[i] = (clip.xy / clip.w * vec2(0.5, -0.5) + 0.5) * view.viewport.zw;
    }
    let tone = 0.75 + 0.5 * id_color(packed).x;
    let fill = vec3(0.03, 0.033, 0.04) * tone;
    // Un triangolo che passa dietro la camera non ha bordi sullo schermo.
    if behind {
        return fill;
    }
    let distance = min(
        segment_distance(pixel, screen[0], screen[1]),
        min(segment_distance(pixel, screen[1], screen[2]), segment_distance(pixel, screen[2], screen[0])),
    );
    let e0 = screen[1] - screen[0];
    let e1 = screen[2] - screen[0];
    let e2 = screen[2] - screen[1];
    let area = abs(e0.x * e1.y - e0.y * e1.x);
    let height = area / max(sqrt(max(dot(e0, e0), max(dot(e1, e1), dot(e2, e2)))), 1e-3);
    let wire = vec3(1.0, 0.262, 0.01);
    // Triangoli piccoli: dal filo pieno al tono di ogni triangolo.
    let dense = wire * 0.55 * (0.35 + 0.9 * id_color(packed).x);
    let line = 1.0 - smoothstep(0.35, 1.1, distance);
    return mix(dense, mix(fill, wire, line), smoothstep(2.0, 6.0, height));
}

@fragment
fn resolve(in: FullscreenVertexOutput) -> ResolveOutput {
    let pixel = vec2<u32>(in.position.xy);
    let vis = textureLoad(visbuffer_read, pixel).r;
    let depth_bits = u32(vis >> 32u);
    if depth_bits == 0u {
        discard;
    }
    let depth = bitcast<f32>(depth_bits);
    let packed = u32(vis & 0xfffffffflu);
    let index = packed >> 7u;
    let triangle = packed & 127u;
    let item = visible[index];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let mode = immediates.a;

    var color = vec3(0.0);
    if mode == MODE_TRIANGLES {
        color = id_color(packed);
    } else if mode == MODE_CLUSTERS {
        color = id_color(page * 256u + item.z);
    } else if mode == MODE_INSTANCES {
        color = id_color(item.x * 7919u + 1u);
    } else if mode == MODE_VIS_BUFFER {
        // Profondità (reverse-Z) in scala logaritmica, tinta dall'id.
        let d = clamp(log2(depth * 1e5) / 17.0, 0.0, 1.0);
        color = vec3(d) * mix(vec3(1.0), id_color(packed), 0.35);
    } else if mode == MODE_GROUPS {
        color = id_color(pages[c + 19u] ^ (item.x << 20u));
    } else if mode == MODE_LOD_LEVEL {
        color = ramp(f32((pages[c] >> 16u) & 255u) / 12.0);
    } else if mode == MODE_RASTER {
        // Verde: raster software. Rosso: hardware.
        let software = index < VISIBLE_CAPACITY / 2u;
        color = select(vec3(0.85, 0.2, 0.15), vec3(0.2, 0.8, 0.3), software) * (0.6 + 0.4 * id_color(packed).x);
    } else if mode == MODE_PAGES {
        // Una tinta per pagina: si vedono arrivare e andare le pagine di streaming.
        color = id_color(page / 32768u + 17u);
    } else if mode == MODE_OCCLUSION_PASS {
        // Blu: cluster recuperati dalla passata 2 (la piramide precedente li dava
        // per nascosti). Grigio: passata 1.
        var second = false;
        if index < VISIBLE_CAPACITY / 2u {
            second = index >= first_args[ARGS_SOFTWARE + 3u];
        } else {
            second = VISIBLE_CAPACITY - 1u - index >= first_args[ARGS_DRAW + 1u];
        }
        color = select(vec3(0.55), vec3(0.15, 0.45, 1.0), second) * (0.7 + 0.3 * id_color(packed).x);
    } else if mode == MODE_OVERDRAW {
        let writes = textureLoad(overdraw_read, pixel).r;
        color = ramp(f32(writes) / 12.0);
    } else if mode == MODE_WIREFRAME {
        color = wireframe_color(in.position.xy, item, packed);
    } else {
        // Ombreggiatura provvisoria finché non c'è il materiale: normale
        // interpolata con le baricentriche del punto del pixel sul triangolo.
        let instance = instances[item.x];
        let grid = meshes[instance.mesh].grid;
        let tri = triangle_indices(page, c, triangle);
        let m = instance.world_from_local;
        let p0 = place(instance, decode_position(page, c, tri.x, grid), wind_time());
        let p1 = place(instance, decode_position(page, c, tri.y, grid), wind_time());
        let p2 = place(instance, decode_position(page, c, tri.z, grid), wind_time());
        let ndc = vec2<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
        let h = view.world_from_clip * vec4(ndc, depth, 1.0);
        let p = h.xyz / h.w;
        let e0 = p1 - p0;
        let e1 = p2 - p0;
        let ep = p - p0;
        let d00 = dot(e0, e0);
        let d01 = dot(e0, e1);
        let d11 = dot(e1, e1);
        let d20 = dot(ep, e0);
        let d21 = dot(ep, e1);
        let denom = max(d00 * d11 - d01 * d01, 1e-20);
        let v = (d11 * d20 - d01 * d21) / denom;
        let w = (d00 * d21 - d01 * d20) / denom;
        let b = vec3(1.0 - v - w, v, w);
        let local_normal = decode_normal(page, c, tri.x) * b.x + decode_normal(page, c, tri.y) * b.y
            + decode_normal(page, c, tri.z) * b.z;
        var n = normalize((m * vec4(local_normal, 0.0)).xyz);
        if dot(n, view.world_position - p) < 0.0 {
            n = -n;
        }
        let light = normalize(vec3(-0.25, 0.35, 1.0));
        let lambert = max(dot(n, light), 0.0);
        color = vec3(0.72, 0.70, 0.66) * (0.18 + 0.82 * lambert);
    }
    return ResolveOutput(vec4(color, 1.0), depth);
}

// ---------------------------------------------------------------------------
// Materiali nel G-buffer deferred di Bevy (M7). Tre passate:
// 1. `resolve_depth`: la profondità di Facet nella depth della vista, dove vince.
// 2. `resolve_material`: per i pixel di Facet rimasti visibili, l'indice del
//    materiale (+1) come profondità in una texture a parte.
// 3. `material_vertex` / `material_fragment`: per ogni materiale un triangolo
//    a schermo intero alla profondità del suo indice, con test Equal: solo i
//    suoi pixel ricostruiscono gli attributi e scrivono il G-buffer, che poi
//    illumina la passata di luce deferred di Bevy.

/// Profondità della vista (dopo `resolve_depth`), per `resolve_material`.
@group(0) @binding(26) var view_depth: texture_depth_2d;
/// Per istanza: `clip_from_local` del frame precedente, senza jitter (motion vector).
@group(0) @binding(29) var<storage, read> previous_clip_from_local: array<mat4x4<f32>>;

/// Dove stava il punto nel frame precedente, in clip space. Le prime due voci
/// sono per le istanze in blocco, che non si muovono: la vista precedente e da
/// quale indice cominciano le altre.
fn previous_clip(index: u32, instance: Instance, local: vec3<f32>) -> vec4<f32> {
    let first = u32(previous_clip_from_local[1][0].x);
    if index >= first {
        return previous_clip_from_local[2u + index - first] * vec4(local, 1.0);
    }
    return previous_clip_from_local[0] * vec4(place(instance, local, instances[0].world_from_local[0].y), 1.0);
}

/// `GpuMaterial` in `material.rs`.
struct Material {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    /// Trasformazione delle UV: colonne x, y e traslazione.
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    metallic: f32,
    roughness: f32,
    reflectance: f32,
    flags: u32,
    _pad0: u32,
    _pad1: u32,
}

const MATERIAL_BASE_TEXTURE: u32 = 1u;
const MATERIAL_METALLIC_ROUGHNESS_TEXTURE: u32 = 2u;
const MATERIAL_NORMAL_TEXTURE: u32 = 4u;
const MATERIAL_EMISSIVE_TEXTURE: u32 = 8u;
const MATERIAL_OCCLUSION_TEXTURE: u32 = 16u;
const MATERIAL_UNLIT: u32 = 32u;
const MATERIAL_FLIP_NORMAL_Y: u32 = 64u;
const MATERIAL_TWO_COMPONENT_NORMAL: u32 = 128u;
const MATERIAL_FOG: u32 = 256u;

@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var metallic_roughness_texture: texture_2d<f32>;
@group(1) @binding(3) var normal_texture: texture_2d<f32>;
@group(1) @binding(4) var emissive_texture: texture_2d<f32>;
@group(1) @binding(5) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(6) var material_sampler: sampler;

@fragment
fn resolve_depth(in: FullscreenVertexOutput) -> @builtin(frag_depth) f32 {
    let vis = textureLoad(visbuffer_read, vec2<u32>(in.position.xy)).r;
    let depth_bits = u32(vis >> 32u);
    if depth_bits == 0u {
        discard;
    }
    return bitcast<f32>(depth_bits);
}

@fragment
fn resolve_material(in: FullscreenVertexOutput) -> @builtin(frag_depth) f32 {
    let pixel = vec2<u32>(in.position.xy);
    let vis = textureLoad(visbuffer_read, pixel).r;
    let depth_bits = u32(vis >> 32u);
    // Coperto da una mesh più vicina: il G-buffer lì è suo.
    if depth_bits == 0u || bitcast<f32>(depth_bits) < textureLoad(view_depth, pixel, 0) {
        discard;
    }
    let item = visible[u32(vis & 0xfffffffflu) >> 7u];
    return f32(instances[item.x]._pad0 + 1u) / 65535.0;
}

struct MaterialVertexOutput {
    @builtin(position) position: vec4<f32>,
}

/// Triangolo a schermo intero alla profondità del materiale `immediates.a`.
@vertex
fn material_vertex(@builtin(vertex_index) vertex: u32) -> MaterialVertexOutput {
    let uv = vec2<f32>(f32(vertex >> 1u), f32(vertex & 1u)) * 2.0;
    let z = f32(immediates.a + 1u) / 65535.0;
    return MaterialVertexOutput(vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), z, 1.0));
}

/// Le uscite del prepass deferred di Bevy: normale e motion vector vanno solo
/// dove la vista ha le texture (varianti della pipeline in `render.rs`).
struct GBuffer {
    @location(0) deferred: vec4<u32>,
    @location(1) lighting_pass_id: u32,
    @location(2) normal: vec4<f32>,
    @location(3) motion_vector: vec2<f32>,
}

/// Coordinate baricentriche del punto di `ndc` sul piano del triangolo
/// (prospetticamente corrette: interseca il raggio della vista).
fn barycentrics(ndc: vec2<f32>, p0: vec3<f32>, p1: vec3<f32>, p2: vec3<f32>) -> vec3<f32> {
    let near = view.world_from_clip * vec4(ndc, 1.0, 1.0);
    let far = view.world_from_clip * vec4(ndc, 1e-6, 1.0);
    let origin = near.xyz / near.w;
    let direction = far.xyz / far.w - origin;
    let e0 = p1 - p0;
    let e1 = p2 - p0;
    let n = cross(e0, e1);
    let t = dot(p0 - origin, n) / dot(direction, n);
    let p = origin + direction * t - p0;
    let d00 = dot(e0, e0);
    let d01 = dot(e0, e1);
    let d11 = dot(e1, e1);
    let d20 = dot(p, e0);
    let d21 = dot(p, e1);
    let denom = d00 * d11 - d01 * d01;
    let v = (d11 * d20 - d01 * d21) / denom;
    let w = (d00 * d21 - d01 * d20) / denom;
    return vec3(1.0 - v - w, v, w);
}

@fragment
fn material_fragment(in: MaterialVertexOutput) -> GBuffer {
    let pixel = vec2<u32>(in.position.xy);
    let vis = textureLoad(visbuffer_read, pixel).r;
    let packed = u32(vis & 0xfffffffflu);
    let item = visible[packed >> 7u];
    let triangle = packed & 127u;
    let page = item.y;
    let c = cluster_base(page, item.z);
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let tri = triangle_indices(page, c, triangle);
    let m = instance.world_from_local;
    let l0 = decode_position(page, c, tri.x, grid);
    let l1 = decode_position(page, c, tri.y, grid);
    let l2 = decode_position(page, c, tri.z, grid);
    let p0 = place(instance, l0, wind_time());
    let p1 = place(instance, l1, wind_time());
    let p2 = place(instance, l2, wind_time());

    // Baricentriche nel pixel e nei vicini: le differenze danno le derivate
    // delle UV per il livello di mip.
    let size = view.viewport.zw;
    let ndc = vec2(in.position.x / size.x * 2.0 - 1.0, 1.0 - in.position.y / size.y * 2.0);
    let step = vec2(2.0 / size.x, -2.0 / size.y);
    let b = barycentrics(ndc, p0, p1, p2);
    let bx = barycentrics(ndc + vec2(step.x, 0.0), p0, p1, p2);
    let by = barycentrics(ndc + vec2(0.0, step.y), p0, p1, p2);
    let uv0 = decode_uv(page, c, tri.x);
    let uv1 = decode_uv(page, c, tri.y);
    let uv2 = decode_uv(page, c, tri.z);
    let raw_uv = uv0 * b.x + uv1 * b.y + uv2 * b.z;
    let raw_ddx = uv0 * bx.x + uv1 * bx.y + uv2 * bx.z - raw_uv;
    let raw_ddy = uv0 * by.x + uv1 * by.y + uv2 * by.z - raw_uv;
    let uv_matrix = mat2x2<f32>(material.uv_x, material.uv_y);
    let uv = uv_matrix * raw_uv + material.uv_offset;
    // Texture più leggere nella vista dell'editor (`MipBias` positivo).
    let blur = exp2(max(view.mip_bias, 0.0));
    let ddx = uv_matrix * raw_ddx * blur;
    let ddy = uv_matrix * raw_ddy * blur;

    var base_color = material.base_color;
    if (material.flags & MATERIAL_BASE_TEXTURE) != 0u {
        base_color *= textureSampleGrad(base_color_texture, material_sampler, uv, ddx, ddy);
    }
    // Colori per vertice, come `StandardMaterial` con l'attributo COLOR di Bevy.
    if pages[c + 23u] != 0u {
        base_color *= decode_color(page, c, tri.x) * b.x + decode_color(page, c, tri.y) * b.y
            + decode_color(page, c, tri.z) * b.z;
    }
    var metallic = material.metallic;
    var roughness = material.roughness;
    if (material.flags & MATERIAL_METALLIC_ROUGHNESS_TEXTURE) != 0u {
        let mr = textureSampleGrad(metallic_roughness_texture, material_sampler, uv, ddx, ddy);
        metallic *= mr.b;
        roughness *= mr.g;
    }
    var emissive = material.emissive.rgb;
    if (material.flags & MATERIAL_EMISSIVE_TEXTURE) != 0u {
        emissive *= textureSampleGrad(emissive_texture, material_sampler, uv, ddx, ddy).rgb;
    }
    var occlusion = 1.0;
    if (material.flags & MATERIAL_OCCLUSION_TEXTURE) != 0u {
        occlusion = textureSampleGrad(occlusion_texture, material_sampler, uv, ddx, ddy).r;
    }

    // Normale interpolata, poi normal map nello spazio tangente del triangolo.
    let n_local = decode_normal(page, c, tri.x) * b.x + decode_normal(page, c, tri.y) * b.y
        + decode_normal(page, c, tri.z) * b.z;
    var n = normalize((m * vec4(n_local, 0.0)).xyz);
    let world = p0 * b.x + p1 * b.y + p2 * b.z;
    // Due facce (nessun culling): sul retro del triangolo la normale si
    // ribalta prima della normal map, come per i materiali double_sided di Bevy.
    if dot(cross(p1 - p0, p2 - p0), view.world_position - world) < 0.0 {
        n = -n;
    }
    // Leaves in the wind take light from above on both faces: with the normal
    // turned down half of the blades of grass would be black.
    if (instance.flags & 0xffffu) != 0u {
        n.z = abs(n.z);
    }
    if (material.flags & MATERIAL_NORMAL_TEXTURE) != 0u {
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let duv1 = uv1 - uv0;
        let duv2 = uv2 - uv0;
        let r = duv1.x * duv2.y - duv2.x * duv1.y;
        if abs(r) > 1e-12 {
            var t = (e1 * duv2.y - e2 * duv1.y) / r;
            // Against V, as Bevy's tangents: the green of a normal map points
            // to the top of the picture.
            var bt = (e1 * duv2.x - e2 * duv1.x) / r;
            t = normalize(t - n * dot(n, t));
            bt = normalize(bt - n * dot(n, bt) - t * dot(t, bt));
            var tn = textureSampleGrad(normal_texture, material_sampler, uv, ddx, ddy).rgb * 2.0 - 1.0;
            if (material.flags & MATERIAL_TWO_COMPONENT_NORMAL) != 0u {
                tn.z = sqrt(max(1.0 - tn.x * tn.x - tn.y * tn.y, 0.0));
            }
            if (material.flags & MATERIAL_FLIP_NORMAL_Y) != 0u {
                tn.y = -tn.y;
            }
            n = normalize(t * tn.x + bt * tn.y + n * tn.z);
        }
    }

    var flags = DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT;
    if (material.flags & MATERIAL_FOG) != 0u {
        flags |= DEFERRED_FLAGS_FOG_ENABLED_BIT;
    }
    var color_word = pack_unorm4x8_(vec4(pow(base_color.rgb, vec3(1.0 / 2.2)), roughness));
    if (material.flags & MATERIAL_UNLIT) != 0u {
        flags |= DEFERRED_FLAGS_UNLIT_BIT;
        color_word = pack_unorm4x8_(vec4(0.0, 0.0, 0.0, roughness));
        emissive = base_color.rgb;
    }
    let props = pack_unorm4x8_(vec4(material.reflectance, metallic, occlusion, 0.0));
    let deferred = vec4(
        color_word,
        vec3_to_rgb9e5_(emissive),
        props,
        pack_24bit_normal_and_flags(octahedral_encode(n), flags),
    );
    // Motion vector come nel prepass di Bevy: differenza delle posizioni in
    // clip space (senza jitter) tra questo frame e il precedente.
    let local = l0 * b.x + l1 * b.y + l2 * b.z;
    let clip = view.unjittered_clip_from_world * vec4(world, 1.0);
    let previous = previous_clip(item.x, instance, local);
    let motion_vector = (clip.xy / clip.w - previous.xy / previous.w) * vec2(0.5, -0.5);
    return GBuffer(deferred, 1u, vec4(n * 0.5 + 0.5, 1.0), motion_vector);
}
