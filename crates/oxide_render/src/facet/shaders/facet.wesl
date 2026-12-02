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
/// Argomenti del culling (in sola lettura): quanti cluster al raster software.
@group(0) @binding(16) var<storage, read> args: array<u32>;
/// Overdraw: scritture per pixel, solo con la vista relativa.
@group(0) @binding(17) var overdraw_atomic: texture_storage_2d<r32uint, atomic>;
@group(0) @binding(18) var overdraw_read: texture_storage_2d<r32uint, read>;
@group(0) @binding(19) var overdraw_write: texture_storage_2d<r32uint, write>;
/// Argomenti della passata 1 (nella passata 1: zeri): da dove proseguono le
/// metà della lista dei visibili nella passata 2.
@group(0) @binding(20) var<storage, read> first_args: array<u32>;

var<immediate> immediates: Immediates;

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
}

@vertex
fn raster_vertex(@builtin(instance_index) instance_index: u32, @builtin(vertex_index) vertex: u32) -> RasterOutput {
    // I cluster per il raster hardware stanno in cima alla lista, al contrario.
    let index = VISIBLE_CAPACITY - 1u - (first_args[ARGS_DRAW + 1u] + instance_index);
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
    write_pixel(vec2<u32>(in.position.xy), in.position.z, in.packed_ids);
}

fn write_pixel(pixel: vec2<u32>, z: f32, packed_ids: u32) {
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
    let page = item.y;
    let c = cluster_base(page, item.z);
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let vertex_count = pages[c] & 255u;
    let triangle_count = (pages[c] >> 8u) & 255u;
    for (var v = lane; v < vertex_count; v += 128u) {
        let world = instance.world_from_local * vec4(decode_position(page, c, v, grid), 1.0);
        let clip = view.clip_from_world * world;
        let ndc = clip.xyz / clip.w;
        screen[v] = vec3((ndc.x * 0.5 + 0.5) * view.viewport.z, (0.5 - ndc.y * 0.5) * view.viewport.w, ndc.z);
    }
    workgroupBarrier();
    if lane >= triangle_count {
        return;
    }
    let tri = triangle_indices(page, c, lane);
    let s0 = screen[tri.x];
    var s1 = screen[tri.y];
    var s2 = screen[tri.z];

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
        area = -area;
    }
    let bias = vec3<i32>(top_left_bias(p1, p2), top_left_bias(p2, p0), top_left_bias(p0, p1));
    let z = vec3(s0.z, s1.z, s2.z) / f32(area);
    let packed_ids = (slot << 7u) | lane;
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            let p = vec2<i32>((x - lo.x) * 256 + 128, (y - lo.y) * 256 + 128);
            let w = vec3<i32>(edge(p1, p2, p), edge(p2, p0, p), edge(p0, p1, p));
            if all(w + bias >= vec3(0)) {
                write_pixel(vec2<u32>(u32(x), u32(y)), dot(vec3<f32>(w), z), packed_ids);
            }
        }
    }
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
    } else if mode == MODE_RASTER {
        // Verde: raster software. Rosso: hardware.
        let software = index < VISIBLE_CAPACITY / 2u;
        color = select(vec3(0.85, 0.2, 0.15), vec3(0.2, 0.8, 0.3), software) * (0.6 + 0.4 * id_color(packed).x);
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
