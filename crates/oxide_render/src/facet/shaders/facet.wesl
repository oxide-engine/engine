//! Facet: raster nel visibility buffer e resolve.
//!
//! Il formato delle pagine è descritto in `facet/core/format.rs`: le funzioni
//! di decodifica qui sotto ne sono lo specchio (vedi `decode_vertex`).

import bevy_render::view::View;
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct Instance {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    mesh: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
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

var<immediate> immediates: Immediates;

const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;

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
}

// ---------------------------------------------------------------------------
// Raster hardware: un'istanza per cluster, 128 triangoli × 3 vertici. I
// triangoli oltre quelli del cluster diventano NaN e vengono scartati.

struct RasterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) packed_ids: u32,
}

@vertex
fn raster_vertex(@builtin(instance_index) index: u32, @builtin(vertex_index) vertex: u32) -> RasterOutput {
    let item = visible[index];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let triangle = vertex / 3u;
    if triangle >= ((pages[c] >> 8u) & 255u) {
        let nan = bitcast<f32>(0x7fc00000u);
        return RasterOutput(vec4(nan), 0u);
    }
    let corner = triangle_indices(page, c, triangle)[vertex % 3u];
    let instance = instances[item.x];
    let local = decode_position(page, c, corner, meshes[instance.mesh].grid);
    let world = instance.world_from_local * vec4(local, 1.0);
    return RasterOutput(view.clip_from_world * world, (index << 7u) | triangle);
}

@fragment
fn raster_fragment(in: RasterOutput) {
    let depth = bitcast<u32>(in.position.z);
    textureAtomicMax(visbuffer_atomic, vec2<u32>(in.position.xy), (u64(depth) << 32u) | u64(in.packed_ids));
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
    } else {
        // Ombreggiatura provvisoria finché non c'è il materiale: normale
        // interpolata con le baricentriche del punto del pixel sul triangolo.
        let instance = instances[item.x];
        let grid = meshes[instance.mesh].grid;
        let tri = triangle_indices(page, c, triangle);
        let m = instance.world_from_local;
        let p0 = (m * vec4(decode_position(page, c, tri.x, grid), 1.0)).xyz;
        let p1 = (m * vec4(decode_position(page, c, tri.y, grid), 1.0)).xyz;
        let p2 = (m * vec4(decode_position(page, c, tri.z, grid), 1.0)).xyz;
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
        let light = normalize(vec3(0.35, 1.0, 0.25));
        let lambert = max(dot(n, light), 0.0);
        color = vec3(0.72, 0.70, 0.66) * (0.18 + 0.82 * lambert);
    }
    return ResolveOutput(vec4(color, 1.0), depth);
}
