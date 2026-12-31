//! Facet: raster into the visibility buffer and resolve.
//!
//! The page format is described in `facet/core/format.rs`: the decoding
//! functions below mirror it (see `decode_vertex`).

import bevy_render::view::View;
import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::deferred::types::{
    pack_24bit_normal_and_flags, pack_unorm4x8_, DEFERRED_FLAGS_UNLIT_BIT, DEFERRED_FLAGS_FOG_ENABLED_BIT,
    DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT,
};
import bevy_pbr::render::rgb9e5::vec3_to_rgb9e5_;
import bevy_render::utils::octahedral_encode;
import oxide_render::ground::{GroundPlace, ground_place};
import oxide_render::virtual_shadows::frame::{vsm_depth, vsm_frame, vsm_place_corner, vsm_texels, VSM_BLOCK, VSM_LEVEL_PAGES, VSM_LEVEL_WORDS, VSM_PAGE};
import oxide_render::ground_pages::{ground, ground_surface_at, ground_height_at};
import oxide_render::virtual_texture::virtual_texture::{
    VirtualPlace, vt_alike, vt_ask, vt_asking, vt_asks, vt_clamped, vt_packed, vt_place, vt_place_at, vt_read, vt_sample,
    vt_texels_in_uv, vt_tiles, vt_view, vt_view_color,
};

// The alpha mask textures are a binding array.
enable wgpu_binding_array;

struct Instance {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    mesh: u32,
    /// Material index.
    _pad0: u32,
    /// Distance from the camera beyond which it is not drawn (0 = always).
    draw_distance: f32,
    /// Bits 0–7: wind (scaled by 32), 8–11: subsurface, 12–15: color variation, 16–25: by
    /// how much the vertices can move, in tenths of a metre, 26–29: how far above the
    /// ground the blend with it goes, in tenths of a metre, 30: follows the relief of the
    /// ground, 31: casts no shadows.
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
/// Clusters to draw: (instance, first word of the page, cluster in the page, 0).
@group(0) @binding(1) var<storage, read> visible: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> instances: array<Instance>;
@group(0) @binding(3) var<storage, read> meshes: array<MeshInfo>;
@group(0) @binding(4) var visbuffer_atomic: texture_storage_2d<r64uint, atomic>;
@group(0) @binding(5) var<uniform> view: View;
@group(0) @binding(6) var visbuffer_read: texture_storage_2d<r64uint, read>;
@group(0) @binding(7) var visbuffer_write: texture_storage_2d<r64uint, write>;
/// Culling arguments (read only): how many clusters to the software raster.
@group(0) @binding(16) var<storage, read> args: array<u32>;
/// Overdraw: writes per pixel, only with the relative view. In the software
/// raster of a shadow map (`immediates.b == RASTER_SHADOW_DEPTH`) it holds the
/// depth instead (bits of a float, reverse-Z: `atomicMax` keeps the nearest).
@group(0) @binding(17) var overdraw_atomic: texture_storage_2d<r32uint, atomic>;
@group(0) @binding(18) var overdraw_read: texture_storage_2d<r32uint, read>;
@group(0) @binding(19) var overdraw_write: texture_storage_2d<r32uint, write>;
/// Arguments of pass 1 (in pass 1: zeros): where the
/// halves of the visible list continue in pass 2.
@group(0) @binding(20) var<storage, read> first_args: array<u32>;
/// The levels of a virtual shadow map (`virtual_shadows`): for each page of each level the
/// place it is drawn into in this frame, in `overdraw_atomic`.
@if(VIRTUAL_SHADOWS)
@group(0) @binding(38) var<storage, read> vsm_places: array<u32>;
/// The level of the cluster this thread draws, plus 16 for its pages of what moves: it comes
/// with the cluster (`cull.wesl`).
var<private> vsm_level: u32;

/// A point of the world in a level of a virtual shadow map: the texel, counted from the
/// first page of its window, and the depth.
@if(VIRTUAL_SHADOWS)
fn vsm_pixel(world: vec3<f32>) -> vec3<f32> {
    let level = vsm_level & 15u;
    let from_window = vsm_frame.levels[level].anchor_page - vsm_frame.levels[level].window;
    return vec3(vsm_texels(level, world) + vec2<f32>(from_window * VSM_PAGE), vsm_depth(level, world));
}

/// The corner of the square of pages a cluster is drawn into by the hardware, in texels from
/// the first page of the window (`emit_squares` in `cull.wesl`).
@if(VIRTUAL_SHADOWS)
fn vsm_block(packed: u32) -> vec2<i32> {
    return vec2(i32(packed & 0xffu), i32((packed >> 8u) & 0xffu)) * VSM_PAGE;
}

/// Where a point of a level (`vsm_pixel`) is in the clip space of the hardware raster, whose
/// target is as wide as that square, with `corner` at its first texel.
@if(VIRTUAL_SHADOWS)
fn vsm_in_block(at: vec3<f32>, corner: vec2<i32>) -> vec4<f32> {
    let from_corner = (at.xy - vec2<f32>(corner)) * (2.0 / f32(VSM_BLOCK * VSM_PAGE));
    return vec4(from_corner.x - 1.0, 1.0 - from_corner.y, at.z, 1.0);
}

/// The shape of the ground around the camera (`ground.rs`), for what stands on it. Its
/// look and its height are in `ground_pages.wesl`, with bindings 50, 53 to 55, 58 and 59.
@group(0) @binding(51) var facet_ground_sampler: sampler;
@group(0) @binding(52) var facet_ground_relief: texture_2d_array<f32>;

/// The vertex colours painted on the objects of the level (`paint.rs`). For each
/// instance: `[first instance, count, first word of its table + 1 (0 = not painted)…]`.
@group(0) @binding(56) var<storage, read> paint_instances: array<u32>;
/// The tables: the number of slots less one, 1 if the whole mesh is filled and with which
/// colour (RGBA8), then for each slot the mark of a place (0 = empty) and its colour.
/// `PaintColors` in `vertex_paint.rs`.
@group(0) @binding(57) var<storage, read> paint_tables: array<u32>;

var<immediate> immediates: Immediates;

/// `GpuAlphaMaterial` in `material.rs`: the alpha mask test in the raster.
struct AlphaMaterial {
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    /// Zero or negative: opaque material.
    cutoff: f32,
    base_alpha: f32,
    texture: u32,
    /// Raster group of the Masked graph materials (`bins.wesl`), 0 = none:
    /// the clusters of the group are drawn by the pipeline of their graph.
    raster_bin: u32,
    /// The estimated cost of the material (fraction of the Shader Complexity
    /// scale), for `MODE_SHADER_COMPLEXITY`.
    complexity: f32,
    /// The number of the texture if it is a virtual one (`virtual_texture.wesl`).
    virtual_texture: u32,
}

const NO_TEXTURE: u32 = 0xffffffffu;

/// Whether the textures of the standard materials may be virtual: without any the pipelines
/// are the ones that do not look (`TexturedPipelines` in `render.rs`).
@if(VIRTUAL_TEXTURES)
const TILES: bool = true;
@if(!VIRTUAL_TEXTURES)
const TILES: bool = false;

@group(1) @binding(30) var<storage, read> alpha_materials: array<AlphaMaterial>;
/// Color texture of the materials with alpha mask (`MAX_ALPHA_TEXTURES`).
@group(1) @binding(31) var alpha_textures: binding_array<texture_2d<f32>, 256>;
@group(1) @binding(32) var alpha_sampler: sampler;

/// Raster of the Masked graph materials (see `bins.wesl`): per group the
/// draw arguments, then where the group starts in `binned`, which has the
/// cluster indices in the visible list.
@group(0) @binding(33) var<storage, read> bins: array<u32>;
@group(0) @binding(34) var<storage, read> binned: array<u32>;
const BIN_OFFSETS: u32 = 256u;

/// Cluster `item` is drawn with the pipeline of its graph, not here.
fn in_raster_bin(item: vec4<u32>) -> bool {
    return alpha_materials[instances[item.x]._pad0].raster_bin != 0u;
}

const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;
// As in `cull.wesl`.
const VISIBLE_CAPACITY: u32 = 2097152u;
const ARGS_SOFTWARE: u32 = 140u;
const ARGS_DRAW: u32 = 132u;

fn cluster_base(page: u32, cluster: u32) -> u32 {
    return page + PAGE_HEADER_WORDS + cluster * CLUSTER_HEADER_WORDS;
}

/// `count` bits (≤ 32) from bit `bit` of the page that starts at word `page`.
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

/// The place of a vertex on the grid of its mesh.
fn decode_grid(page: u32, c: u32, vertex: u32) -> vec3<i32> {
    let packed = pages[c + 7u];
    let bits = vec3<u32>(packed & 31u, (packed >> 5u) & 31u, (packed >> 10u) & 31u);
    var bit = pages[c + 1u] * 32u + vertex * (bits.x + bits.y + bits.z);
    let x = bitcast<i32>(pages[c + 4u]) + i32(read_bits(page, bit, bits.x));
    bit += bits.x;
    let y = bitcast<i32>(pages[c + 5u]) + i32(read_bits(page, bit, bits.y));
    bit += bits.y;
    let z = bitcast<i32>(pages[c + 6u]) + i32(read_bits(page, bit, bits.z));
    return vec3<i32>(x, y, z);
}

fn decode_position(page: u32, c: u32, vertex: u32, grid: i32) -> vec3<f32> {
    return vec3<f32>(decode_grid(page, c, vertex)) * exp2(-f32(grid));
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

/// Per-vertex color (linear RGBA8); white if the cluster has none.
fn decode_color(page: u32, c: u32, vertex: u32) -> vec4<f32> {
    let offset = pages[c + 23u];
    if offset == 0u {
        return vec4(1.0);
    }
    return unpack4x8unorm(pages[page + offset + vertex]);
}

/// The table of the colours painted on an instance: its first word + 1, 0 = none.
fn paint_table(instance: u32) -> u32 {
    let row = instance - paint_instances[0];
    if row >= paint_instances[1] {
        return 0u;
    }
    return paint_instances[row + 2u];
}

fn paint_mix(h: u32, v: u32) -> u32 {
    let a = (h ^ v) * 0x9e3779b1u;
    return a ^ (a >> 15u);
}

/// Whether the vertices of a cluster have colours: of the mesh or painted.
fn has_vertex_colors(instance: u32, c: u32) -> bool {
    return pages[c + 23u] != 0u || paint_table(instance) != 0u;
}

/// The colour of a vertex: the one painted on this instance, or the mesh's own.
fn vertex_color(instance: u32, page: u32, c: u32, vertex: u32) -> vec4<f32> {
    let table = paint_table(instance);
    if table != 0u {
        let place = bitcast<vec3<u32>>(decode_grid(page, c, vertex));
        let mark = max(paint_mix(paint_mix(paint_mix(0x8f1bbcdcu, place.z), place.x), place.y), 1u);
        let mask = paint_tables[table - 1u];
        var slot = paint_mix(paint_mix(paint_mix(0x2545f491u, place.x), place.y), place.z);
        // At least half of the slots are empty.
        for (var i = 0u; i <= mask; i++) {
            slot &= mask;
            let at = table + 2u + slot * 2u;
            let found = paint_tables[at];
            if found == mark {
                return unpack4x8unorm(paint_tables[at + 1u]);
            }
            if found == 0u {
                break;
            }
            slot += 1u;
        }
        if paint_tables[table] != 0u {
            return unpack4x8unorm(paint_tables[table + 1u]);
        }
    }
    return decode_color(page, c, vertex);
}

/// Alpha mask test with the UV derivatives (hardware raster and shadows).
fn alpha_visible_grad(material: u32, raw_uv: vec2<f32>, raw_ddx: vec2<f32>, raw_ddy: vec2<f32>, vertex_alpha: f32) -> bool {
    let m = alpha_materials[material];
    if m.cutoff <= 0.0 {
        return true;
    }
    var alpha = m.base_alpha * vertex_alpha;
    if m.texture != NO_TEXTURE {
        let t = mat2x2<f32>(m.uv_x, m.uv_y);
        let uv = t * raw_uv + m.uv_offset;
        if TILES && m.virtual_texture != 0u {
            let at = vt_place(m.virtual_texture, vt_clamped(m.virtual_texture), uv, t * raw_ddx, t * raw_ddy);
            let tiles = vt_tiles(m.virtual_texture, at);
            alpha *= tiles.texel.a + tiles.small * textureSampleGrad(alpha_textures[m.texture], alpha_sampler, at.free, at.dx, at.dy).a;
        } else {
            alpha *= textureSampleGrad(alpha_textures[m.texture], alpha_sampler, uv, t * raw_ddx, t * raw_ddy).a;
        }
    }
    return alpha >= m.cutoff;
}

fn triangle_indices(page: u32, c: u32, triangle: u32) -> vec3<u32> {
    let packed = pages[page + pages[c + 3u] + triangle];
    return vec3<u32>(packed & 255u, (packed >> 8u) & 255u, (packed >> 16u) & 255u);
}

// ---------------------------------------------------------------------------
// Clearing of the visibility buffer. immediates = size of the view.

@compute @workgroup_size(16, 16, 1)
fn clear(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= immediates.a || id.y >= immediates.b {
        return;
    }
    textureStore(visbuffer_write, id.xy, vec4(0lu));
    textureStore(overdraw_write, id.xy, vec4(0u));
}

// ---------------------------------------------------------------------------
// Hardware raster: one instance per cluster, 128 triangles × 3 vertices. The
// triangles beyond those of the cluster become NaN and are discarded.

struct RasterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) packed_ids: u32,
    /// Material slot and, only with alpha mask, UV and alpha of the vertex.
    @location(1) @interpolate(flat) material: u32,
    @location(2) uv: vec2<f32>,
    @location(3) alpha: f32,
    /// Distance fade visibility in [0, 1] (1 = fully opaque).
    @location(4) @interpolate(flat) fade: f32,
}

/// Time of this frame and of the previous one, in instance 0 (see `bulk.rs`).
fn wind_time() -> f32 {
    return instances[0].world_from_local[0].x;
}

/// How far the swaying has gone, this frame and the previous one: the pace follows
/// the wind, summed on the CPU (`advance_phase` in `bulk.rs`).
fn wind_phase() -> f32 {
    return instances[0].world_from_local[0].z;
}

fn wind_prev_phase() -> f32 {
    return instances[0].world_from_local[0].w;
}

fn wind_prev_time() -> f32 {
    return instances[0].world_from_local[0].y;
}

/// Weather wind of this frame / previous frame: (wind_x, wind_y [m/s], gust_factor, active).
fn wind_state() -> vec4<f32> {
    return instances[0].world_from_local[1];
}

fn wind_prev_state() -> vec4<f32> {
    return instances[0].world_from_local[2];
}

/// Distance fade factor in [0, 1]: 1 up to the fade band, fading linearly to 0
/// at `instance.draw_distance`. Uses the main camera position stored in instance 0
/// when available so shadow cascades fade in lockstep with the main view.
fn distance_fade(instance: Instance) -> f32 {
    if instance.draw_distance <= 0.0 {
        return 1.0;
    }
    let main_cam = instances[0].local_from_world[0];
    let cam = select(view.world_position, main_cam.xyz, main_cam.w > 0.5);
    let d = distance(instance.world_from_local[3].xyz, cam);
    let width = clamp(instance.draw_distance * 0.15, 2.0, 20.0);
    return saturate((instance.draw_distance - d) / width);
}

/// Deterministic 4×4 Bayer threshold in (0, 1) for pop-free screen-door fade.
fn bayer4(pixel: vec2<u32>) -> f32 {
    let x = pixel.x & 3u;
    let y = pixel.y & 3u;
    let x0 = x & 1u;
    let x1 = (x >> 1u) & 1u;
    let y0 = y & 1u;
    let y1 = (y >> 1u) & 1u;
    let idx = ((x0 ^ y0) << 3u) | (y0 << 2u) | ((x1 ^ y1) << 1u) | y1;
    return (f32(idx) + 0.5) / 16.0;
}

const ON_RELIEF: u32 = 0x40000000u;

/// How much of the relief of the ground is left at a distance from its camera.
fn ground_relief_left(distance: f32) -> f32 {
    return 1.0 - smoothstep(ground.relief.x, ground.relief.y, distance);
}

fn ground_relief_at(place: GroundPlace) -> f32 {
    let fine = textureSampleLevel(facet_ground_relief, facet_ground_sampler, place.uv, place.level, 0.0).r;
    let coarse = textureSampleLevel(facet_ground_relief, facet_ground_sampler, place.coarse_uv, place.coarse_level, 0.0).r;
    return mix(fine, coarse, place.blend) * place.inside;
}

/// The last instance this invocation raised (its origin, and 1), and by how much.
var<private> ground_lifted: vec4<f32>;
var<private> ground_lift_kept: vec3<f32>;

/// By how much the relief of the ground moves an instance that follows it: as much as the
/// terrain raises its own vertices at the foot (`near_relief` in `terrain.wesl`).
fn ground_lift(instance: Instance) -> vec3<f32> {
    if (instance.flags & ON_RELIEF) == 0u || ground.levels < 0.5 {
        return vec3(0.0);
    }
    let m = instance.world_from_local;
    let origin = vec4(m[3].xyz, 1.0);
    if all(ground_lifted == origin) {
        return ground_lift_kept;
    }
    // Columns 0 and 1 of the matrix end with the way to the foot, column 2 with the slope.
    let foot = (ground.local_from_world * vec4(origin.xy + vec2(m[0].w, m[1].w), origin.z, 1.0)).xyz;
    let distance = distance(foot, ground.eye);
    let left = ground_relief_left(distance);
    var lift = vec3(0.0);
    if left > 0.0 {
        let place = ground_place(foot.xy, distance / 160.0, ground.eye.xy, ground.size, ground.finest, ground.levels);
        let up = ground_relief_at(place) * left * (1.0 + m[2].w);
        lift = (ground.world_from_local * vec4(0.0, 0.0, up, 0.0)).xyz;
    }
    ground_lifted = origin;
    ground_lift_kept = lift;
    return lift;
}

/// A point of the mesh in the world (Z up), bent by the weather wind when the
/// instance asks for it: the whole plant, its limbs, its leaves. Gusts travel along the wind
/// direction so nearby plants sway out of phase. `sway` is the phase of the
/// swaying (`wind_phase`), not the time.
fn place_with(instance: Instance, local: vec3<f32>, sway: f32, weather_wind: vec4<f32>) -> vec3<f32> {
    return bend(instance, local, sway, weather_wind) + ground_lift(instance);
}

fn bend(instance: Instance, local: vec3<f32>, sway: f32, weather_wind: vec4<f32>) -> vec3<f32> {
    var world = (instance.world_from_local * vec4(local, 1.0)).xyz;
    let wind = f32(instance.flags & 0x00ffu) / 32.0;
    if wind == 0.0 {
        return world;
    }
    var dir = vec2(0.5, 0.8660254);
    var speed = 3.0;
    var gust_level = 0.25;
    if weather_wind.w > 0.5 {
        let len = length(weather_wind.xy);
        speed = len;
        if len > 1e-3 {
            dir = weather_wind.xy / len;
        }
        gust_level = max(weather_wind.z, 0.0);
    }
    if speed <= 1e-3 {
        return world;
    }
    let origin = instance.world_from_local[3].xyz;
    let height = max(world.z - origin.z, 0.0);
    // The whole plant, of which this may be one piece (`Foot::tall`).
    let tall = max(instance.local_from_world[0].w, height);
    let strength = wind * 0.11 * sqrt(speed * 0.35) * (0.7 + 0.3 * clamp(gust_level, 0.0, 2.5));
    let gust_wave = 0.65 + 0.35 * sin(sway * 0.8 - dot(origin.xy, dir) * 0.14 - dot(origin.xy, vec2(-dir.y, dir.x)) * 0.07);

    // The plant bends as one pole held at the foot: along a trunk everything moves together.
    // What is tall takes its time.
    let pace = select(2.0, 1.4, tall > 3.0);
    let primary = sin(sway * pace + dot(origin.xy, vec2(0.31, -0.23)));
    let whole = min(strength * height * height / (1.0 + tall) * gust_wave * (1.0 + 0.4 * primary), height * 0.6);
    let cross_sway = whole * 0.18 * sin(sway * 1.7 + dot(origin.xy, vec2(-0.17, 0.43)));

    // The limbs swing on it, each side of the plant in its own time, and more the farther
    // they reach. Nothing for the trunk, that is never exactly above the foot.
    let out = world.xy - origin.xy;
    let away = length(out);
    let limb = max(away - min(0.1, 0.1 * tall) - 0.07 * height, 0.0);
    let own = dot(origin.xy, vec2(0.7, 1.1));
    let side = dot(out, vec2(1.3, 0.9)) / max(away, 0.001);
    let bob = sin(sway * 2.3 + own + 2.0 * side + 0.3 * height) + 0.5 * sin(sway * 3.9 + 1.7 * own - 3.0 * side - 0.2 * height);
    let lift = saturate(height / max(0.3 * tall, 0.05));
    let limbs = strength * limb * lift * gust_wave * bob;

    // And every leaf trembles by itself, by less than a centimetre.
    let tremble = strength * 0.35 * min(height, 1.0) * saturate(limb * 3.0) * gust_wave * sin(sway * 6.1 + own + dot(local, vec3(3.7, 2.9, 3.3)));

    let along = whole + 0.5 * limbs + 0.7 * tremble;
    world.x += dir.x * along - dir.y * (cross_sway + 0.6 * tremble);
    world.y += dir.y * along + dir.x * (cross_sway + 0.6 * tremble);
    world.z += limbs + tremble - min((whole * whole + cross_sway * cross_sway) / max(2.0 * height, 0.01), height * 0.45);
    return world;
}

fn place(instance: Instance, local: vec3<f32>, sway: f32) -> vec3<f32> {
    return place_with(instance, local, sway, wind_state());
}

@vertex
fn raster_vertex(@builtin(instance_index) instance_index: u32, @builtin(vertex_index) vertex: u32) -> RasterOutput {
    // The clusters for the hardware raster sit at the top of the list, backwards.
    let index = VISIBLE_CAPACITY - 1u - (first_args[ARGS_DRAW + 1u] + instance_index);
    let item = visible[index];
    let page = item.y;
    let c = cluster_base(page, item.z);
    let triangle = vertex / 3u;
    if triangle >= ((pages[c] >> 8u) & 255u) || in_raster_bin(item) {
        let nan = bitcast<f32>(0x7fc00000u);
        return RasterOutput(vec4(nan), 0u, 0u, vec2(0.0), 1.0, 1.0);
    }
    let corner = triangle_indices(page, c, triangle)[vertex % 3u];
    let instance = instances[item.x];
    let local = decode_position(page, c, corner, meshes[instance.mesh].grid);
    let world = vec4(place(instance, local, wind_phase()), 1.0);
    let material = instance._pad0;
    var uv = vec2(0.0);
    var alpha = 1.0;
    if alpha_materials[material].cutoff > 0.0 {
        uv = decode_uv(page, c, corner);
        alpha = vertex_color(item.x, page, c, corner).a;
    }
@if(VIRTUAL_SHADOWS) {
    vsm_level = item.w >> 16u;
    return RasterOutput(vsm_in_block(vsm_pixel(world.xyz), vsm_block(item.w)), item.w, material, uv, alpha, distance_fade(instance));
}
@if(!VIRTUAL_SHADOWS)
    return RasterOutput(view.clip_from_world * world, (index << 7u) | triangle, material, uv, alpha, distance_fade(instance));
}

@fragment
fn raster_fragment(in: RasterOutput) {
    // Derivatives before every branch (uniform control flow).
    let ddx = dpdx(in.uv);
    let ddy = dpdy(in.uv);
    let pixel = vec2<u32>(in.position.xy);
    if (in.fade < 1.0 && in.fade <= bayer4(pixel)) || !alpha_visible_grad(in.material, in.uv, ddx, ddy, in.alpha) {
        discard;
    }
    write_pixel(pixel, in.position.z, in.packed_ids);
}

/// Shadows: only the alpha test and distance fade, the pipeline writes the depth.
@fragment
fn shadow_fragment(in: RasterOutput) {
    let ddx = dpdx(in.uv);
    let ddy = dpdy(in.uv);
    let pixel = vec2<u32>(in.position.xy);
    if (in.fade < 1.0 && in.fade <= bayer4(pixel)) || !alpha_visible_grad(in.material, in.uv, ddx, ddy, in.alpha) {
        discard;
    }
}

/// A level of a virtual shadow map, drawn by the hardware: the alpha test and the distance
/// fade, and the depth through the pages of the level.
@if(VIRTUAL_SHADOWS)
@fragment
fn virtual_fragment(in: RasterOutput) {
    let ddx = dpdx(in.uv);
    let ddy = dpdy(in.uv);
    vsm_level = in.packed_ids >> 16u;
    let at = vec2<i32>(in.position.xy) + vsm_block(in.packed_ids);
    if any(at < vec2(0)) || any(at >= vec2(VSM_LEVEL_PAGES * VSM_PAGE)) {
        discard;
    }
    let pixel = vec2<u32>(at);
    let texel = vsm_place(pixel);
    // What is nearer to the light than the level tells apart flattens onto its beginning.
    let depth = bitcast<u32>(clamp(in.position.z, 0.0, 1.0));
    // Most texels of a block are of pages nobody draws, and most of the others are behind
    // what is drawn already: the mask is read for what is left.
    if texel.x < 0 || textureLoad(overdraw_atomic, texel).r >= depth || (in.fade < 1.0 && in.fade <= bayer4(pixel)) || !alpha_visible_grad(in.material, in.uv, ddx, ddy, in.alpha) {
        discard;
    }
    textureAtomicMax(overdraw_atomic, texel, depth);
}

/// `immediates.b` of the software raster in a shadow map: depth only, into
/// `overdraw_atomic`, then `resolve_shadow` copies it into the shadow map.
const RASTER_SHADOW_DEPTH: u32 = 2u;

/// A texel of a level of a virtual shadow map, counted from the first page of its window:
/// into the place its page has in this frame, if it has one.
@if(VIRTUAL_SHADOWS)
fn write_pixel(pixel: vec2<u32>, z: f32, packed_ids: u32) {
    let at = vsm_place(pixel);
    if at.x >= 0 {
        // What is nearer to the light than the level tells apart flattens onto its beginning.
        textureAtomicMax(overdraw_atomic, at, bitcast<u32>(clamp(z, 0.0, 1.0)));
    }
}

/// A triangle of the software raster is all in one page, and from its texels to where they are
/// drawn it is so far.
@if(VIRTUAL_SHADOWS)
var<private> vsm_in_one_page: bool = false;
@if(VIRTUAL_SHADOWS)
var<private> vsm_to_place: vec2<i32>;

/// Where a texel of a level is drawn in this frame, in `overdraw_atomic`; below zero: nowhere.
@if(VIRTUAL_SHADOWS)
fn vsm_place(pixel: vec2<u32>) -> vec2<i32> {
    if vsm_in_one_page {
        return vec2<i32>(pixel) + vsm_to_place;
    }
    // Beyond the window the table of the level goes around, onto other pages.
    if any(pixel >= vec2(u32(VSM_LEVEL_PAGES * VSM_PAGE))) {
        return vec2(-1);
    }
    let page = vec2<i32>(pixel >> vec2(7u)) + vsm_frame.levels[vsm_level & 15u].window;
    let slot = u32((page.y & (VSM_LEVEL_PAGES - 1)) * VSM_LEVEL_PAGES + (page.x & (VSM_LEVEL_PAGES - 1)));
    let place = vsm_places[vsm_level * VSM_LEVEL_WORDS + slot];
    if place == 0u {
        return vec2(-1);
    }
    return vec2<i32>(vsm_place_corner(place) + (pixel & vec2(u32(VSM_PAGE) - 1u)));
}

/// Drawing this texel would change nothing: its page is not drawn, or what is there is
/// nearer to the light. Asked before the mask of a material is read.
@if(VIRTUAL_SHADOWS)
fn texel_hidden(pixel: vec2<u32>, z: f32) -> bool {
    let at = vsm_place(pixel);
    return at.x < 0 || textureLoad(overdraw_atomic, at).r >= bitcast<u32>(clamp(z, 0.0, 1.0));
}

@if(!VIRTUAL_SHADOWS)
fn texel_hidden(pixel: vec2<u32>, z: f32) -> bool {
    return false;
}

@if(!VIRTUAL_SHADOWS)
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
// Software raster (spec §7): one workgroup per cluster. Each vertex is
// projected once into shared memory, then one thread per triangle covers
// the pixels of its box with fixed-point edge functions (8 bits of
// subpixel) and the top-left rule, like the hardware raster. The triangle is
// two-sided as in the hardware pipeline (no face culling).

var<workgroup> screen: array<vec3<f32>, 256>;
/// 1 / w in clip space per vertex, to interpolate the alpha mask UVs.
var<workgroup> screen_inv_w: array<f32, 256>;

/// Fixed-point edge function: positive to the left of a → b.
fn edge(a: vec2<i32>, b: vec2<i32>, p: vec2<i32>) -> i32 {
    return (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
}

/// Tie-breaking of the pixels exactly on the edge: only one of the two triangles that
/// share an edge (traversed in opposite directions) takes it.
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
    // Uniform in the workgroup (one cluster): the exit precedes the barrier.
    if in_raster_bin(item) {
        return;
    }
    let page = item.y;
    let c = cluster_base(page, item.z);
@if(VIRTUAL_SHADOWS)
    vsm_level = item.w;
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let vertex_count = pages[c] & 255u;
    let triangle_count = (pages[c] >> 8u) & 255u;
    for (var v = lane; v < vertex_count; v += 128u) {
        let world = vec4(place(instance, decode_position(page, c, v, grid), wind_phase()), 1.0);
@if(VIRTUAL_SHADOWS) {
        screen[v] = vsm_pixel(world.xyz);
        screen_inv_w[v] = 1.0;
}
@if(!VIRTUAL_SHADOWS) {
        let clip = view.clip_from_world * world;
        let ndc = clip.xyz / clip.w;
        screen[v] = vec3((ndc.x * 0.5 + 0.5) * view.viewport.z, (0.5 - ndc.y * 0.5) * view.viewport.w, ndc.z);
        screen_inv_w[v] = 1.0 / clip.w;
}
    }
    workgroupBarrier();
    if lane >= triangle_count {
        return;
    }
    let tri = triangle_indices(page, c, lane);
    let s0 = screen[tri.x];
    var s1 = screen[tri.y];
    var s2 = screen[tri.z];
    // Vertices in the order of the edges (they are swapped with s1/s2 below).
    var v1 = tri.y;
    var v2 = tri.z;

    let size = vec2<i32>(view.viewport.zw);
    let lo = max(vec2<i32>(floor(min(s0.xy, min(s1.xy, s2.xy)))), vec2(0));
    let hi = min(vec2<i32>(floor(max(s0.xy, max(s1.xy, s2.xy)))), size - 1);
    if any(lo > hi) || any(hi - lo > vec2(128)) {
        return;
    }
@if(VIRTUAL_SHADOWS) {
    // Most triangles are in one page: it is looked up once, not for each texel, and those of
    // a page that is not drawn end here.
    if all((lo >> vec2(7u)) == (hi >> vec2(7u))) {
        let first = vsm_place(vec2<u32>(lo));
        if first.x < 0 {
            return;
        }
        vsm_to_place = first - lo;
        vsm_in_one_page = true;
    }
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

    // Alpha mask: UV with perspective correction, single mip level for the
    // triangle (ratio between the areas in texels and in pixels: they are small).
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
        vertex_alpha = vec3(vertex_color(item.x, page, c, tri.x).a, vertex_color(item.x, page, c, v1).a, vertex_color(item.x, page, c, v2).a);
        inv_w = vec3(screen_inv_w[tri.x], screen_inv_w[v1], screen_inv_w[v2]);
        if alpha_material.texture != NO_TEXTURE {
            var texels = vec2<f32>(textureDimensions(alpha_textures[alpha_material.texture]));
            if TILES && alpha_material.virtual_texture != 0u {
                texels = vt_texels_in_uv(alpha_material.virtual_texture);
            }
            let e1 = (uv1 - uv0) * texels;
            let e2 = (uv2 - uv0) * texels;
            // Both areas are doubled: the ratio does not change.
            let texel_area = abs(e1.x * e2.y - e1.y * e2.x);
            let pixel_area = f32(area) / 65536.0;
            lod = max(0.5 * log2(max(texel_area, 1e-12) / max(pixel_area, 1e-12)), 0.0);
        }
    }

    let fade = distance_fade(instance);
    if fade <= 0.0 {
        return;
    }
    for (var y = lo.y; y <= hi.y; y++) {
        for (var x = lo.x; x <= hi.x; x++) {
            let pixel = vec2<u32>(u32(x), u32(y));
            if fade < 1.0 && fade <= bayer4(pixel) {
                continue;
            }
            let p = vec2<i32>((x - lo.x) * 256 + 128, (y - lo.y) * 256 + 128);
            let w = vec3<i32>(edge(p1, p2, p), edge(p2, p0, p), edge(p0, p1, p));
            if all(w + bias >= vec3(0)) {
                if masked {
                    if texel_hidden(pixel, dot(vec3<f32>(w), z)) {
                        continue;
                    }
                    let pw = vec3<f32>(w) * inv_w;
                    let b = pw / (pw.x + pw.y + pw.z);
                    var alpha = alpha_material.base_alpha * dot(vertex_alpha, b);
                    if alpha_material.texture != NO_TEXTURE {
                        let uv = uv0 * b.x + uv1 * b.y + uv2 * b.z;
                        let index = alpha_material.virtual_texture;
                        if TILES && index != 0u {
                            let at = vt_place_at(index, vt_clamped(index), uv, lod);
                            let tiles = vt_tiles(index, at);
                            alpha *= tiles.texel.a
                                + tiles.small * textureSampleGrad(alpha_textures[alpha_material.texture], alpha_sampler, at.free, at.dx, at.dy).a;
                        } else {
                            alpha *= textureSampleLevel(alpha_textures[alpha_material.texture], alpha_sampler, uv, lod).a;
                        }
                    }
                    if alpha < alpha_material.cutoff {
                        continue;
                    }
                }
                write_pixel(pixel, dot(vec3<f32>(w), z), packed_ids);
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

// A far cascade drawn in an earlier frame (`far_shadows.rs`), into the shadow map.
@group(0) @binding(36) var far_shadow: texture_depth_2d;

@fragment
fn copy_far_shadow(in: FullscreenVertexOutput) -> @builtin(frag_depth) f32 {
    let depth = textureLoad(far_shadow, vec2<u32>(in.position.xy), 0);
    if depth == 0.0 {
        discard;
    }
    return depth;
}

// ---------------------------------------------------------------------------
// Resolve: depth into the view's depth buffer and color (debug views or
// provisional shading). immediates.a = mode.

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
const MODE_SHADER_COMPLEXITY: u32 = 12u;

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

/// A number for a triangle that is the same in every frame: its place among the clusters to
/// draw (`packed >> 7`) is not, the culling fills that list in the order its threads end.
fn triangle_id(item: vec4<u32>, packed: u32) -> u32 {
    return hash(item.x) ^ ((item.y * 256u + item.z) * 128u + (packed & 127u));
}

fn ramp(t: f32) -> vec3<f32> {
    let c = clamp(t, 0.0, 1.0);
    return clamp(vec3(1.5 - abs(4.0 * c - 3.0), 1.5 - abs(4.0 * c - 2.0), 1.5 - abs(4.0 * c - 1.0)), vec3(0.0), vec3(1.0));
}

/// Distance in pixels of `p` from the segment `a`-`b`.
fn segment_distance(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let ab = b - a;
    let t = clamp(dot(p - a, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    return length(p - a - ab * t);
}

/// The triangle edges as in the Wireframe view of normal meshes. Where the
/// triangles are a few pixels the edges would fill everything with a single
/// color: there each triangle is seen with a tone of its own.
fn wireframe_color(pixel: vec2<f32>, item: vec4<u32>, packed: u32) -> vec3<f32> {
    let instance = instances[item.x];
    let grid = meshes[instance.mesh].grid;
    let page = item.y;
    let c = cluster_base(page, item.z);
    let tri = triangle_indices(page, c, packed & 127u);
    var screen: array<vec2<f32>, 3>;
    var behind = false;
    for (var i = 0u; i < 3u; i++) {
        let world = place(instance, decode_position(page, c, tri[i], grid), wind_phase());
        let clip = view.clip_from_world * vec4(world, 1.0);
        behind = behind || clip.w <= 1e-4;
        screen[i] = (clip.xy / clip.w * vec2(0.5, -0.5) + 0.5) * view.viewport.zw;
    }
    let tone = 0.75 + 0.5 * id_color(triangle_id(item, packed)).x;
    let fill = vec3(0.03, 0.033, 0.04) * tone;
    // A triangle that passes behind the camera has no edges on screen.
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
    // Small triangles: from the solid wire to the tone of each triangle.
    let dense = wire * 0.55 * (0.35 + 0.9 * id_color(triangle_id(item, packed)).x);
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
        color = id_color(triangle_id(item, packed));
    } else if mode == MODE_CLUSTERS {
        color = id_color(page * 256u + item.z);
    } else if mode == MODE_INSTANCES {
        color = id_color(item.x * 7919u + 1u);
    } else if mode == MODE_VIS_BUFFER {
        // Depth (reverse-Z) on a logarithmic scale, tinted by id.
        let d = clamp(log2(depth * 1e5) / 17.0, 0.0, 1.0);
        color = vec3(d) * mix(vec3(1.0), id_color(triangle_id(item, packed)), 0.35);
    } else if mode == MODE_GROUPS {
        color = id_color(pages[c + 19u] ^ (item.x << 20u));
    } else if mode == MODE_LOD_LEVEL {
        color = ramp(f32((pages[c] >> 16u) & 255u) / 12.0);
    } else if mode == MODE_RASTER {
        // Green: software raster. Red: hardware.
        let software = index < VISIBLE_CAPACITY / 2u;
        color = select(vec3(0.85, 0.2, 0.15), vec3(0.2, 0.8, 0.3), software) * (0.6 + 0.4 * id_color(triangle_id(item, packed)).x);
    } else if mode == MODE_PAGES {
        // One tint per page: the streaming pages are seen coming and going.
        color = id_color(page / 32768u + 17u);
    } else if mode == MODE_OCCLUSION_PASS {
        // Blue: clusters recovered by pass 2 (the previous pyramid gave them
        // as hidden). Gray: pass 1.
        var second = false;
        if index < VISIBLE_CAPACITY / 2u {
            second = index >= first_args[ARGS_SOFTWARE + 3u];
        } else {
            second = VISIBLE_CAPACITY - 1u - index >= first_args[ARGS_DRAW + 1u];
        }
        color = select(vec3(0.55), vec3(0.15, 0.45, 1.0), second) * (0.7 + 0.3 * id_color(triangle_id(item, packed)).x);
    } else if mode == MODE_OVERDRAW {
        let writes = textureLoad(overdraw_read, pixel).r;
        color = ramp(f32(writes) / 12.0);
    } else if mode == MODE_WIREFRAME {
        color = wireframe_color(in.position.xy, item, packed);
    } else if mode == MODE_SHADER_COMPLEXITY {
        // The cost of the material in red, as the Shader Complexity view's
        // materials write it into the target (`shader_complexity.wesl`).
        // Green: how much the triangle faces the camera, the hint of shape the
        // view's other materials also write.
        let instance = instances[item.x];
        let grid = meshes[instance.mesh].grid;
        let tri = triangle_indices(page, c, triangle);
        let p0 = place(instance, decode_position(page, c, tri.x, grid), wind_phase());
        let p1 = place(instance, decode_position(page, c, tri.y, grid), wind_phase());
        let p2 = place(instance, decode_position(page, c, tri.z, grid), wind_phase());
        let facing = abs(dot(normalize(cross(p1 - p0, p2 - p0)), normalize(view.world_position - p0)));
        color = vec3(alpha_materials[instance._pad0].complexity, 0.45 + 0.55 * facing, 0.0);
    } else {
        // Provisional shading until there is the material: normal
        // interpolated with the barycentrics of the pixel's point on the triangle.
        let instance = instances[item.x];
        let grid = meshes[instance.mesh].grid;
        let tri = triangle_indices(page, c, triangle);
        let m = instance.world_from_local;
        let p0 = place(instance, decode_position(page, c, tri.x, grid), wind_phase());
        let p1 = place(instance, decode_position(page, c, tri.y, grid), wind_phase());
        let p2 = place(instance, decode_position(page, c, tri.z, grid), wind_phase());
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
// Materials in Bevy's deferred G-buffer (M7). Three passes:
// 1. `resolve_depth`: Facet's depth into the view's depth, where it wins.
// 2. `resolve_material`: for the Facet pixels that stay visible, the index of the
//    material (+1) as depth in a separate texture.
// 3. `material_vertex` / `material_fragment`: for each material a full-screen
//    triangle at the depth of its index, with Equal test: only its
//    pixels reconstruct the attributes and write the G-buffer, which then
//    is lit by Bevy's deferred light pass.

/// Depth of the view (after `resolve_depth`), for `resolve_material`.
@group(0) @binding(26) var view_depth: texture_depth_2d;
/// Per instance: `clip_from_local` of the previous frame, without jitter (motion vectors).
@group(0) @binding(29) var<storage, read> previous_clip_from_local: array<mat4x4<f32>>;

/// How far one of the instances that stay (`bulk.rs`) has come since the previous frame: zero,
/// but for the copies that somebody is moving.
fn instance_shift(instance: Instance) -> vec3<f32> {
    let m = instance.local_from_world;
    return vec3(m[1].w, m[2].w, m[3].w);
}

/// Where the point was in the previous frame, in clip space. The first two entries
/// are for the instances that stay: the previous view and from which index the others start.
fn previous_clip(index: u32, instance: Instance, local: vec3<f32>) -> vec4<f32> {
    let first = u32(previous_clip_from_local[1][0].x);
    if index >= first {
        return previous_clip_from_local[2u + index - first] * vec4(local, 1.0);
    }
    let now = place_with(instance, local, wind_prev_phase(), wind_prev_state());
    return previous_clip_from_local[0] * vec4(now - instance_shift(instance), 1.0);
}

/// The same for the point `b` of the triangle `l0`, `l1`, `l2`. The wind bends the corners and
/// the triangle between them stays flat, while bending the point itself puts it off the
/// triangle: compared with where the point is now, that was a motion of up to half a pixel
/// that is not there, in every frame, and temporal anti-aliasing blurred the leaves with it.
fn previous_clip_on(index: u32, instance: Instance, l0: vec3<f32>, l1: vec3<f32>, l2: vec3<f32>, b: vec3<f32>) -> vec4<f32> {
    if (instance.flags & 0x00ffu) == 0u || index >= u32(previous_clip_from_local[1][0].x) {
        return previous_clip(index, instance, l0 * b.x + l1 * b.y + l2 * b.z);
    }
    let phase = wind_prev_phase();
    let wind = wind_prev_state();
    let world = place_with(instance, l0, phase, wind) * b.x + place_with(instance, l1, phase, wind) * b.y + place_with(instance, l2, phase, wind) * b.z;
    return previous_clip_from_local[0] * vec4(world - instance_shift(instance), 1.0);
}

/// Deterministic per-instance foliage brightness and subtle warm/cool tint
/// from world position when bits 12..15 of `instance.flags` are non-zero.
fn instance_tint(instance: Instance) -> vec3<f32> {
    let bits = (instance.flags >> 12u) & 0x0fu;
    if bits == 0u {
        return vec3(1.0);
    }
    let amount = f32(bits) / 30.0;
    let q = vec2<i32>(floor(instance.world_from_local[3].xy * 10.0));
    let h1 = bitcast<u32>(q.x * 374761393 + q.y * 668265263);
    let m1 = ((h1 ^ (h1 >> 13u)) * 1274126177u);
    let h2 = m1 ^ (m1 >> 16u);
    let r1 = f32(h2 & 0xffffu) / 32767.5 - 1.0;
    let r2 = f32(h2 >> 16u) / 32767.5 - 1.0;
    let brightness = 1.0 + r1 * amount;
    let shift = vec3(1.0 + 0.35 * r2 * amount, 1.0 + 0.08 * r2 * amount, 1.0 - 0.35 * r2 * amount);
    return max(shift * brightness, vec3(0.25));
}

/// What the ground looks like next to a point that stands on it.
struct GroundLook {
    color: vec3<f32>,
    roughness: f32,
    normal: vec3<f32>,
    occlusion: f32,
    metallic: f32,
    /// How much of it the surface takes.
    weight: f32,
}

fn ground_hash(cell: vec3<i32>) -> f32 {
    var h = bitcast<u32>(cell.x * 374761393 + cell.y * 668265263 + cell.z * 1440662683);
    h = (h ^ (h >> 13u)) * 1274126177u;
    return f32((h ^ (h >> 16u)) & 0xffffu) / 65535.0;
}

/// Smooth noise from 0 to 1, one lump per unit.
fn ground_noise(p: vec3<f32>) -> f32 {
    let cell = vec3<i32>(floor(p));
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    var around = array<f32, 4>();
    for (var i = 0; i < 4; i++) {
        let corner = cell + vec3(0, i & 1, i >> 1);
        around[i] = mix(ground_hash(corner), ground_hash(corner + vec3(1, 0, 0)), s.x);
    }
    return mix(mix(around[0], around[1], s.y), mix(around[2], around[3], s.y), s.z);
}

/// The ground under a point of an instance, and how much of it the point takes: all where
/// they touch, none at the height the instance asks for, along a ragged edge. What faces up
/// gathers more of it.
fn ground_look(instance: Instance, world: vec3<f32>, normal: vec3<f32>) -> GroundLook {
    var look: GroundLook;
    let reach = f32((instance.flags >> 26u) & 0x0fu) * 0.1;
    if reach <= 0.0 || ground.levels < 0.5 {
        return look;
    }
    let p = (ground.local_from_world * vec4(world, 1.0)).xyz;
    let distance = distance(p, ground.eye);
    let pixel = distance * 2.0 / (abs(view.clip_from_view[1][1]) * view.viewport.w) * exp2(view.mip_bias);
    let place = ground_place(p.xy, pixel, ground.eye.xy, ground.size, ground.finest, ground.levels);
    if place.inside <= 0.0 {
        return look;
    }
    var height = ground_height_at(place);
    // The height is with the whole relief: far away the ground is flat.
    let left = ground_relief_left(distance);
    if left < 1.0 {
        height -= ground_relief_at(place) * (1.0 - left);
    }
    let metres = p.z - height;
    let above = metres / (reach * mix(0.7, 1.3, saturate(normal.z)));
    if above >= 1.0 {
        return look;
    }
    let ragged = ground_noise(p * 7.0) * 0.6 + ground_noise(p * 23.0) * 0.4;
    look.weight = (1.0 - smoothstep(0.0, 0.7, above - (ragged - 0.35) * 0.7)) * place.inside;
    if look.weight <= 0.0 {
        return look;
    }
    // Up a wall the ground would be drawn out into streaks: it is unfolded instead, as if
    // what is a hand above were a hand away.
    let unfolded = p.xy + (vec4(normal, 0.0) * ground.world_from_local).xy * max(metres, 0.0);
    // One level of the pages is enough for a hint of the ground: a hair past it, as from
    // there on two would be read.
    let level = round(log2(max(pixel, 1e-6) / ground.page_texel) + ground.page_bias) - ground.page_bias + 0.005;
    let texel = ground.page_texel * exp2(level);
    let surface = ground_surface_at(unfolded, vec2(texel, 0.0), vec2(0.0, texel));
    look.weight *= surface.weight;
    look.color = surface.color;
    look.roughness = surface.roughness;
    // Normals go with the inverse transpose.
    look.normal = normalize((vec4(surface.normal, 0.0) * ground.local_from_world).xyz);
    // The ground and what stands in it hide the sky from one another where they meet.
    look.occlusion = surface.occlusion * mix(0.45, 1.0, saturate(metres / reach));
    look.metallic = surface.metallic;
    return look;
}

/// `GpuMaterial` in `material.rs`.
struct Material {
    base_color: vec4<f32>,
    emissive: vec4<f32>,
    /// Transform of the UVs: columns x, y and translation.
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    metallic: f32,
    roughness: f32,
    reflectance: f32,
    flags: u32,
    /// The numbers of the five textures that are virtual (`vt_packed`), 0 for the others.
    virtual_textures: vec2<u32>,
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
const MATERIAL_VERTEX_OCCLUSION: u32 = 512u;

@group(1) @binding(0) var<uniform> material: Material;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var metallic_roughness_texture: texture_2d<f32>;
@group(1) @binding(3) var normal_texture: texture_2d<f32>;
@group(1) @binding(4) var emissive_texture: texture_2d<f32>;
@group(1) @binding(5) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(6) var material_sampler: sampler;

/// Where the pixel falls in the virtual textures of the material: the ones that have the same
/// shape share it.
var<private> material_place: VirtualPlace;
var<private> material_placed: u32 = 0u;

/// The texture `k` of the material (in the order of its bindings), virtual or not.
fn material_texture(k: u32, image: texture_2d<f32>, uv: vec2<f32>, ddx: vec2<f32>, ddy: vec2<f32>) -> vec4<f32> {
    if !TILES {
        return textureSampleGrad(image, material_sampler, uv, ddx, ddy);
    }
    let index = vt_packed(material.virtual_textures, k);
    if index == 0u {
        return textureSampleGrad(image, material_sampler, uv, ddx, ddy);
    }
    if material_placed == 0u || !vt_alike(material_placed, index) {
        material_place = vt_place(index, vt_clamped(index), uv, ddx, ddy);
        material_placed = index;
    }
    return vt_read(index, material_place, image, material_sampler);
}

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
    // Covered by a closer mesh: the G-buffer there is its own.
    if depth_bits == 0u || bitcast<f32>(depth_bits) < textureLoad(view_depth, pixel, 0) {
        discard;
    }
    let item = visible[u32(vis & 0xfffffffflu) >> 7u];
    return f32(instances[item.x]._pad0 + 1u) / 65535.0;
}

struct MaterialVertexOutput {
    @builtin(position) position: vec4<f32>,
}

/// Full-screen triangle at the depth of the material `immediates.a`.
@vertex
fn material_vertex(@builtin(vertex_index) vertex: u32) -> MaterialVertexOutput {
    let uv = vec2<f32>(f32(vertex >> 1u), f32(vertex & 1u)) * 2.0;
    let z = f32(immediates.a + 1u) / 65535.0;
    return MaterialVertexOutput(vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), z, 1.0));
}

/// The cosine between the normal of a surface and the way to the eye, at least.
const LEAST_FACING: f32 = 0.1;

/// The outputs of Bevy's deferred prepass: normal and motion vector go only
/// where the view has the textures (pipeline variants in `render.rs`).
struct GBuffer {
    @location(0) deferred: vec4<u32>,
    @location(1) lighting_pass_id: u32,
    @location(2) normal: vec4<f32>,
    @location(3) motion_vector: vec2<f32>,
}

/// Barycentric coordinates of the point of `ndc` on the plane of the triangle
/// (perspective-correct: it intersects the view ray).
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

/// Where a pixel is on its triangle, and its UVs with how much they change in a pixel.
struct UvInPixel {
    b: vec3<f32>,
    uv: vec2<f32>,
    ddx: vec2<f32>,
    ddy: vec2<f32>,
}

/// The barycentrics in the pixel and in its neighbors: the differences give the UV
/// derivatives for the mip level.
fn uv_in_pixel(position: vec2<f32>, page: u32, c: u32, tri: vec3<u32>, p0: vec3<f32>, p1: vec3<f32>, p2: vec3<f32>) -> UvInPixel {
    let size = view.viewport.zw;
    let ndc = vec2(position.x / size.x * 2.0 - 1.0, 1.0 - position.y / size.y * 2.0);
    let step = vec2(2.0 / size.x, -2.0 / size.y);
    let bx = barycentrics(ndc + vec2(step.x, 0.0), p0, p1, p2);
    let by = barycentrics(ndc + vec2(0.0, step.y), p0, p1, p2);
    let uv0 = decode_uv(page, c, tri.x);
    let uv1 = decode_uv(page, c, tri.y);
    let uv2 = decode_uv(page, c, tri.z);
    var out: UvInPixel;
    out.b = barycentrics(ndc, p0, p1, p2);
    out.uv = uv0 * out.b.x + uv1 * out.b.y + uv2 * out.b.z;
    // `MipBias`: sharper textures when the picture is put together over several frames
    // (more so with an upscaler, which draws fewer pixels than it shows), lighter ones in
    // the editor view.
    let bias = exp2(view.mip_bias);
    out.ddx = (uv0 * bx.x + uv1 * bx.y + uv2 * bx.z - out.uv) * bias;
    out.ddy = (uv0 * by.x + uv1 * by.y + uv2 * by.z - out.uv) * bias;
    return out;
}

// ---------------------------------------------------------------------------
// Which mip each material needs (`texture_feedback.rs`).

/// `GpuFeedbackMaterial` in `texture_feedback.rs`.
struct FeedbackMaterial {
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    /// The shape of its texture: a square of the UVs times this is a square of texels.
    aspect: f32,
    _pad: u32,
    virtual_textures: vec2<u32>,
}

@group(1) @binding(40) var<storage, read> feedback_materials: array<FeedbackMaterial>;
@group(1) @binding(41) var<storage, read_write> texture_needs: array<atomic<u32>>;

const FEEDBACK_STEP: u32 = 8u;
/// `anisotropy_clamp` of the sampler of the materials.
const MATERIAL_ANISOTROPY: f32 = 8.0;

/// One pixel out of 8×8, `immediates` says which.
@compute @workgroup_size(8, 8)
fn texture_feedback(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = id.xy * FEEDBACK_STEP + vec2(immediates.a, immediates.b);
    if any(pixel >= vec2<u32>(view.viewport.zw)) {
        return;
    }
    let vis = textureLoad(visbuffer_read, pixel).r;
    if vis == 0lu {
        return;
    }
    let packed = u32(vis & 0xfffffffflu);
    let item = visible[packed >> 7u];
    let instance = instances[item.x];
    let slot = instance._pad0;
    if slot >= arrayLength(&feedback_materials) {
        return;
    }
    let page = item.y;
    let c = cluster_base(page, item.z);
    let grid = meshes[instance.mesh].grid;
    let tri = triangle_indices(page, c, packed & 127u);
    let p0 = place(instance, decode_position(page, c, tri.x, grid), wind_phase());
    let p1 = place(instance, decode_position(page, c, tri.y, grid), wind_phase());
    let p2 = place(instance, decode_position(page, c, tri.z, grid), wind_phase());
    let at = uv_in_pixel(vec2<f32>(pixel) + 0.5, page, c, tri, p0, p1, p2);
    let asking = feedback_materials[slot];
    let uv_matrix = mat2x2<f32>(asking.uv_x, asking.uv_y);
    let ddx = uv_matrix * at.ddx;
    let ddy = uv_matrix * at.ddy;
    let shape = vec2(asking.aspect, 1.0 / asking.aspect);
    let across = length(ddx * shape);
    let down = length(ddy * shape);
    // An anisotropic sampler looks at the short side of the pixel, up to a limit.
    let part = max(min(across, down), max(across, down) / MATERIAL_ANISOTROPY);
    // No UVs, or a triangle seen from its edge: nothing to say.
    if !(part > 0.0) {
        return;
    }
    atomicMax(&texture_needs[slot], u32(clamp(64.0 - log2(part), 0.1, 128.0) * 256.0));
    // The tiles of the virtual textures: here, as a write in the material pass would take
    // away its early depth test.
    if all(asking.virtual_textures == vec2(0u)) {
        return;
    }
    let uv = uv_matrix * at.uv + asking.uv_offset;
    var spot: VirtualPlace;
    var placed = 0u;
    for (var k = 0u; k < 5u; k++) {
        let index = vt_packed(asking.virtual_textures, k);
        if index == 0u {
            continue;
        }
        if placed == 0u || !vt_alike(placed, index) {
            spot = vt_place(index, vt_clamped(index), uv, ddx, ddy);
            placed = index;
        }
        vt_ask(index, spot);
    }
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
    let p0 = place(instance, l0, wind_phase());
    let p1 = place(instance, l1, wind_phase());
    let p2 = place(instance, l2, wind_phase());

    let at = uv_in_pixel(in.position.xy, page, c, tri, p0, p1, p2);
    let b = at.b;
    let uv_matrix = mat2x2<f32>(material.uv_x, material.uv_y);
    let uv = uv_matrix * at.uv + material.uv_offset;
    let ddx = uv_matrix * at.ddx;
    let ddy = uv_matrix * at.ddy;

    var base_color = material.base_color;
    if (material.flags & MATERIAL_BASE_TEXTURE) != 0u {
        base_color *= material_texture(0u, base_color_texture, uv, ddx, ddy);
    }
    // Per-vertex colors, like `StandardMaterial` with Bevy's COLOR attribute.
    var vertex_occlusion = 1.0;
    if has_vertex_colors(item.x, c) {
        let painted = vertex_color(item.x, page, c, tri.x) * b.x + vertex_color(item.x, page, c, tri.y) * b.y
            + vertex_color(item.x, page, c, tri.z) * b.z;
        base_color *= painted;
        // An opaque material has no use for the alpha of the vertex colors: there it
        // is how much of the sky the vertex sees (baked per plant, the inside of a
        // crown and the foot of a tuft are darker), and it only dims the ambient light.
        if (material.flags & MATERIAL_VERTEX_OCCLUSION) != 0u {
            vertex_occlusion = painted.a;
        }
    }
    base_color = vec4(base_color.rgb * instance_tint(instance), base_color.a);
    var metallic = material.metallic;
    var roughness = material.roughness;
    if (material.flags & MATERIAL_METALLIC_ROUGHNESS_TEXTURE) != 0u {
        let mr = material_texture(1u, metallic_roughness_texture, uv, ddx, ddy);
        metallic *= mr.b;
        roughness *= mr.g;
    }
    var emissive = material.emissive.rgb;
    if (material.flags & MATERIAL_EMISSIVE_TEXTURE) != 0u {
        emissive *= material_texture(3u, emissive_texture, uv, ddx, ddy).rgb;
    }
    var occlusion = vertex_occlusion;
    if (material.flags & MATERIAL_OCCLUSION_TEXTURE) != 0u {
        occlusion *= material_texture(4u, occlusion_texture, uv, ddx, ddy).r;
    }

    // Interpolated normal, then normal map in the tangent space of the triangle.
    let n_local = decode_normal(page, c, tri.x) * b.x + decode_normal(page, c, tri.y) * b.y
        + decode_normal(page, c, tri.z) * b.z;
    var n = normalize((m * vec4(n_local, 0.0)).xyz);
    let world = p0 * b.x + p1 * b.y + p2 * b.z;
    // Two faces (no culling): on the back of the triangle the normal
    // is flipped before the normal map, as for Bevy's double_sided materials.
    if dot(cross(p1 - p0, p2 - p0), view.world_position - world) < 0.0 {
        n = -n;
    }
    if (material.flags & MATERIAL_NORMAL_TEXTURE) != 0u {
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let uv0 = decode_uv(page, c, tri.x);
        let duv1 = decode_uv(page, c, tri.y) - uv0;
        let duv2 = decode_uv(page, c, tri.z) - uv0;
        let r = duv1.x * duv2.y - duv2.x * duv1.y;
        if abs(r) > 1e-12 {
            var t = (e1 * duv2.y - e2 * duv1.y) / r;
            // Against V, as Bevy's tangents: the green of a normal map points
            // to the top of the picture.
            var bt = (e1 * duv2.x - e2 * duv1.x) / r;
            t = normalize(t - n * dot(n, t));
            bt = normalize(bt - n * dot(n, bt) - t * dot(t, bt));
            var tn = material_texture(2u, normal_texture, uv, ddx, ddy).rgb * 2.0 - 1.0;
            if (material.flags & MATERIAL_TWO_COMPONENT_NORMAL) != 0u {
                tn.z = sqrt(max(1.0 - tn.x * tn.x - tn.y * tn.y, 0.0));
            }
            if (material.flags & MATERIAL_FLIP_NORMAL_Y) != 0u {
                tn.y = -tn.y;
            }
            n = normalize(t * tn.x + bt * tn.y + n * tn.z);
        }
    }

    let soil = ground_look(instance, world, n);
    if soil.weight > 0.0 {
        base_color = vec4(mix(base_color.rgb, soil.color, soil.weight), base_color.a);
        roughness = mix(roughness, soil.roughness, soil.weight);
        metallic = mix(metallic, soil.metallic, soil.weight);
        occlusion = mix(occlusion, soil.occlusion, soil.weight);
        // The shape stays its own up to the soil.
        n = normalize(mix(n, soil.normal, soil.weight * soil.weight));
    }
    // What the eye sees faces the eye. A normal that a crown or a normal map bent past the
    // edge has no light to give back, and left black stains on the leaves.
    let to_eye = normalize(view.world_position - world);
    n = normalize(n + to_eye * max(LEAST_FACING - dot(n, to_eye), 0.0));

    var flags = DEFERRED_MESH_FLAGS_SHADOW_RECEIVER_BIT;
    if (material.flags & MATERIAL_FOG) != 0u {
        flags |= DEFERRED_FLAGS_FOG_ENABLED_BIT;
    }
    // Bits 4..7 carry 4-bit two-sided foliage subsurface strength (0 = off).
    flags |= ((instance.flags >> 8u) & 0x0fu) << 4u;
    var color_word = pack_unorm4x8_(vec4(pow(base_color.rgb, vec3(1.0 / 2.2)), roughness));
    // A view mode of the virtual textures is a plain colour, as an unlit material.
    let viewed = vt_view() != 0u;
    if (material.flags & MATERIAL_UNLIT) != 0u || viewed {
        flags |= DEFERRED_FLAGS_UNLIT_BIT;
        color_word = pack_unorm4x8_(vec4(0.0, 0.0, 0.0, roughness));
        emissive = base_color.rgb;
        if viewed {
            emissive = vt_view_color(base_color.rgb);
        }
    }
    let props = pack_unorm4x8_(vec4(material.reflectance, metallic, occlusion, 0.0));
    let deferred = vec4(
        color_word,
        vec3_to_rgb9e5_(emissive),
        props,
        pack_24bit_normal_and_flags(octahedral_encode(n), flags),
    );
    // Motion vector as in Bevy's prepass: difference of the positions in
    // clip space (without jitter) between this frame and the previous one.
    let local = l0 * b.x + l1 * b.y + l2 * b.z;
    let clip = view.unjittered_clip_from_world * vec4(world, 1.0);
    let previous = previous_clip_on(item.x, instance, l0, l1, l2, b);
    let motion_vector = (clip.xy / clip.w - previous.xy / previous.w) * vec2(0.5, -0.5);
    return GBuffer(deferred, 1u, vec4(n * 0.5 + 0.5, 1.0), motion_vector);
}
