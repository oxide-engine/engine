//! Facet: culling and LOD choice on the GPU (spec §6), in two passes for
//! occlusion.
//!
//! Pass 1 (occlusion with the HZB of the previous frame, previous view):
//! 1. `cull_instances`: one thread per instance, frustum on the mesh box,
//!    the root of the hierarchy goes into the level 0 queue.
//! 2. `cull_nodes`: one dispatch per level, 4 threads per node (one per slot).
//!    A slot is visited if it is in the frustum and the maximum error of the parents
//!    projected exceeds one pixel; internal nodes go into the queue of the next
//!    level, resident leaves into the leaf list.
//! 3. `cull_clusters`: 32 threads per leaf, the `residency::draws` test;
//!    the chosen clusters go into the visible list, half software or hardware.
//!
//! What the previous HZB says is hidden is not discarded: it goes into the
//! "post" lists (instances, slots, clusters). After the raster of pass 1 the
//! HZB is rebuilt with the current depth and pass 2 retests the
//! post lists (`cull_post_*`) and continues the traversal from there; what stays
//! hidden now is discarded. The result is conservative even if the scene moves.
//!
//! The queues have fixed capacity: whoever goes beyond does not write and counts the overflow.

import bevy_render::view::View;
import oxide_render::virtual_shadows::frame::{vsm_frame, vsm_mip_offset, vsm_moving_to, vsm_texel, vsm_texels, VSM_BLOCK, VSM_LEVEL_PAGES, VSM_LEVEL_WORDS, VSM_MOVING, VSM_PAGE};

struct Instance {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    mesh: u32,
    /// Material index.
    _pad0: u32,
    /// Distance from the camera beyond which it is not drawn (0 = always).
    draw_distance: f32,
    /// Low 12 bits: wind (scaled by 64), bits 12–15: color variation,
    /// bits 16–30: World Position Offset margin in centimeters, bit 31: casts no shadows.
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

struct Slot {
    aabb_min: vec3<f32>,
    max_parent_error: f32,
    aabb_max: vec3<f32>,
    min_error: f32,
    parent_sphere: vec4<f32>,
    child: u32,
    clusters: u32,
    _pad0: u32,
    _pad1: u32,
}

/// View and pyramid for the occlusion test of this pass.
struct Occlusion {
    clip_from_world: mat4x4<f32>,
    /// Size of the view in pixels.
    viewport: vec2<f32>,
    /// 0 = no test (first frame or occlusion off).
    enabled: u32,
    /// 1 or 2.
    pass_index: u32,
    /// Levels of the pyramid.
    levels: u32,
    /// Frustum planes to test: 5 for cameras (sides and near), 4 for the
    /// shadow views (what is behind the near plane casts anyway).
    frustum_planes: u32,
    /// Prefetch: slots with projected error between this threshold and 1 pixel
    /// (they would be needed with the camera closer) ask for their pages with
    /// negative priority. 0 = off.
    prefetch_threshold: f32,
    /// 1: the error is the smaller of the one projected from `lod_camera` and
    /// the one projected from `camera` (shadow views, see `projected`).
    lod_with_camera: u32,
    /// Where the LOD is chosen from: position and scale (`0.5 · P[1][1] ·
    /// height`, negative for an orthographic view). A shadow view uses its
    /// own light view, so a cascade with big texels takes coarser clusters.
    lod_camera: vec4<f32>,
    /// The main camera, position and scale like `lod_camera`. Bulk instances
    /// disappear beyond their draw distance from it, in its shadows too.
    camera: vec4<f32>,
    /// How far from the camera a plant casts a shadow, in times its height (0 = no limit).
    plant_reach: f32,
    /// The instances that have moved by themselves, in a virtual shadow map: the first and
    /// how many.
    moving_first: u32,
    moving_count: u32,
    _pad: f32,
}

struct Immediates {
    level: u32,
    count: u32,
}

@group(0) @binding(0) var<storage, read> pages: array<u32>;
@group(0) @binding(2) var<storage, read> instances: array<Instance>;
@group(0) @binding(3) var<storage, read> meshes: array<MeshInfo>;
@group(0) @binding(5) var<uniform> view: View;
@group(0) @binding(8) var<storage, read> nodes: array<Slot>;
@group(0) @binding(9) var<storage, read> page_table: array<u32>;
@group(0) @binding(10) var<storage, read> group_bits: array<u32>;
/// Node queues, alternating between levels: (instance, global node).
@group(0) @binding(11) var<storage, read_write> queue_a: array<vec2<u32>>;
@group(0) @binding(12) var<storage, read_write> queue_b: array<vec2<u32>>;
/// Leaves to examine: (instance, first word of the page, first | count << 16, 0).
@group(0) @binding(13) var<storage, read_write> leaves: array<vec4<u32>>;
/// Clusters to draw: (instance, first word of the page, cluster, 0).
@group(0) @binding(14) var<storage, read_write> visible: array<vec4<u32>>;
/// Indirect arguments and counters of this pass, see `ARGS_*`.
@group(0) @binding(15) var<storage, read_write> args: array<atomic<u32>>;
/// Arguments of pass 1 (in pass 1: zeros). They give where the visible
/// lists continue from and how many elements the post lists have.
@group(0) @binding(20) var<storage, read> first_args: array<u32>;
@group(0) @binding(21) var hzb: texture_2d<f32>;
@group(0) @binding(22) var<storage, read> occlusion: Occlusion;
/// Post lists: instances, slots (instance, global slot), clusters like `visible`.
@group(0) @binding(23) var<storage, read_write> post_instances: array<u32>;
@group(0) @binding(24) var<storage, read_write> post_slots: array<vec2<u32>>;
@group(0) @binding(25) var<storage, read_write> post_clusters: array<vec4<u32>>;
/// Streaming: requests for missing pages. [0] = how many, then per request
/// (mesh, page, priority as bits of a positive f32).
@group(0) @binding(27) var<storage, read_write> requests: array<atomic<u32>>;
/// Streaming: per page (global index as in the page table)
/// the last frame in which the traversal used it.
@group(0) @binding(28) var<storage, read_write> page_usage: array<u32>;
/// Instances to examine: (first, how many), at most 64, one block per workgroup.
@group(0) @binding(36) var<storage, read> instance_blocks: array<vec2<u32>>;
/// The levels of a virtual shadow map (`virtual_shadows`): for each page of each level the
/// place it is drawn into in this frame, and the coarser tables.
@if(VIRTUAL_SHADOWS)
@group(0) @binding(38) var<storage, read> vsm_places: array<u32>;

// One culling serves all the levels of a virtual shadow map (`render/virtual_shadows.rs`):
// an instance enters the queues once for each level that has something of it to draw, and
// the level travels with it, in five bits above the number of the instance, then in the
// fourth word of its leaves and of its clusters. Five, because near the camera a level has
// two sets of pages: those of what stands still, drawn once and kept, and those of what
// moves (plants in the wind, objects that go), drawn at every frame. The second set is
// the level plus `VSM_MOVING`.
/// By how much the error allowed in the level this thread works for is larger than a texel.
@if(VIRTUAL_SHADOWS)
fn vsm_coarser() -> f32 {
    return select(1.0, max(vsm_frame.moving_error, 1.0), vsm_level >= VSM_MOVING);
}
@if(!VIRTUAL_SHADOWS)
fn vsm_coarser() -> f32 {
    return 1.0;
}
/// How much of the error in pixels of the camera counts, for that thread.
@if(VIRTUAL_SHADOWS)
fn vsm_seen() -> f32 {
    return select(1.0, vsm_frame.moving_seen, vsm_level >= VSM_MOVING);
}
@if(!VIRTUAL_SHADOWS)
fn vsm_seen() -> f32 {
    return 1.0;
}
@if(VIRTUAL_SHADOWS)
const VIRTUAL: bool = true;
@if(!VIRTUAL_SHADOWS)
const VIRTUAL: bool = false;
const VSM_LEVEL_SHIFT: u32 = 26u;
const VSM_INSTANCE: u32 = 0x03ffffffu;
/// The level this thread is working for, plus `VSM_MOVING` for its pages of what moves.
var<private> vsm_level: u32;

var<immediate> immediates: Immediates;

const NONE: u32 = 0xffffffffu;
const LEAF_BIT: u32 = 0x80000000u;
const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;

// Layout of `args` (words): for each level L, at 4L: dispatch x, y, z,
// number of elements. Then leaves, draw, overflows, software raster, post lists.
const MAX_LEVELS: u32 = 32u;
const ARGS_LEAVES: u32 = 128u;
const ARGS_DRAW: u32 = 132u;
const ARGS_OVERFLOW: u32 = 136u;
const ARGS_SOFTWARE: u32 = 140u;
const ARGS_POST_INSTANCES: u32 = 144u;
const ARGS_POST_SLOTS: u32 = 148u;
const ARGS_POST_CLUSTERS: u32 = 152u;
/// Triangles of the clusters chosen in this pass (statistics only).
const ARGS_TRIANGLES: u32 = 156u;

// Capacities: they must match those in `render.rs`.
const NODE_CAPACITY: u32 = 1048576u;
const LEAF_CAPACITY: u32 = 1048576u;
const VISIBLE_CAPACITY: u32 = 2097152u;
const POST_CAPACITY: u32 = 1048576u;
/// Maximum workgroups per dimension of a dispatch. The node and
/// leaf queues may ask for more (32 threads per leaf: beyond 131,070
/// leaves): the dispatch stays at this limit and each thread takes more
/// elements, at stride [`DISPATCH_STRIDE`].
const MAX_GROUPS: u32 = 65535u;
const DISPATCH_STRIDE: u32 = 4194240u;
const REQUEST_CAPACITY: u32 = 16384u;
/// The visible list has two halves: software raster from the bottom up,
/// hardware from the top down.
const HALF_CAPACITY: u32 = 1048576u;
/// Below this projected radius (pixels) a cluster goes to the software raster.
const SOFTWARE_RADIUS: f32 = 32.0;

/// Error `err` on `sphere` (local space of `instance`) projected in pixels
/// from `eye` (world position and LOD scale, see `Occlusion.lod_camera`).
fn projected_from(err: f32, sphere: vec4<f32>, instance: Instance, eye: vec4<f32>) -> f32 {
    // Orthographic view (negative scale): the pixels per unit do not depend on
    // the distance, but on the instance's scale (the error is in local units).
    if eye.w < 0.0 {
        let m = instance.world_from_local;
        let scale = max(length(m[0].xyz), max(length(m[1].xyz), length(m[2].xyz)));
        return err * scale * -eye.w;
    }
    // In local space: with a uniform scale distances and errors scale together.
    let local_eye = (instance.local_from_world * vec4(eye.xyz, 1.0)).xyz;
    let distance = length(sphere.xyz - local_eye) - sphere.w;
    return err * eye.w / max(distance, 1e-3);
}

/// Projected error in pixels of `err` on `sphere` (local space). In a shadow
/// view the smaller of two: in texels of the shadow map (what it can hold)
/// and in pixels of the main camera (what can be seen of it). Both grow with
/// the error, so the smaller does too and the cut stays a single one.
fn projected(err: f32, sphere: vec4<f32>, instance: Instance) -> f32 {
    if err == 0.0 {
        return 0.0;
    }
    let error = projected_from(err, sphere, instance, occlusion.lod_camera);
    if occlusion.lod_with_camera == 0u {
        return error;
    }
    // Each level has texels twice as large as the one before: half the error, in texels.
    // In the texels of its level; what moves may be off by more of them (it is drawn at
    // every frame, and seen through a penumbra).
    let in_level = select(error, error * exp2(-f32(vsm_level & 15u)) / vsm_coarser(), VIRTUAL);
    return min(in_level, projected_from(err, sphere, instance, occlusion.camera) * vsm_seen());
}

/// The pages of the level of this thread that a box of the world touches: the first and the
/// last, counted from the first page of the window. None when the first is after the last.
@if(VIRTUAL_SHADOWS)
fn vsm_pages_of(center: vec3<f32>, extent: vec3<f32>) -> vec4<i32> {
    let level = vsm_level & 15u;
    let middle = vsm_texels(level, center);
    let half = vec2(dot(abs(vsm_frame.axis_x.xyz), extent), dot(abs(vsm_frame.axis_y.xyz), extent)) / vsm_texel(level) + 1.0;
    let anchor = vsm_frame.levels[level].anchor_page - vsm_frame.levels[level].window;
    let first = vec2<i32>(floor((middle - half) / f32(VSM_PAGE))) + anchor;
    let last = vec2<i32>(floor((middle + half) / f32(VSM_PAGE))) + anchor;
    return vec4(max(first, vec2(0)), min(last, vec2(VSM_LEVEL_PAGES - 1)));
}

/// Whether any of those pages is drawn in this frame.
@if(VIRTUAL_SHADOWS)
fn vsm_any_to_draw(pages: vec4<i32>) -> bool {
    if any(pages.xy > pages.zw) {
        return false;
    }
    let window = vsm_frame.levels[vsm_level & 15u].window;
    let first = pages.xy + window;
    let last = pages.zw + window;
    // The coarser table in which they are two cells wide at most.
    var mip = 0u;
    while mip < 7u && any((last >> vec2(mip)) - (first >> vec2(mip)) > vec2(1)) {
        mip++;
    }
    let side = VSM_LEVEL_PAGES >> mip;
    let table = vsm_level * VSM_LEVEL_WORDS + vsm_mip_offset(mip);
    let low = first >> vec2(mip);
    let high = last >> vec2(mip);
    for (var y = low.y; y <= high.y; y++) {
        for (var x = low.x; x <= high.x; x++) {
            if vsm_places[table + u32((y & (side - 1)) * side + (x & (side - 1)))] != 0u {
                return true;
            }
        }
    }
    return false;
}

/// Local box against the frustum planes (in world). The far plane is
/// ignored: with the infinite projection it does not exist. In a level of a virtual shadow
/// map, also against the pages that are drawn in this frame.
fn in_frustum(aabb_min: vec3<f32>, aabb_max: vec3<f32>, world_from_local: mat4x4<f32>) -> bool {
    let center = (world_from_local * vec4((aabb_min + aabb_max) * 0.5, 1.0)).xyz;
    let half = (aabb_max - aabb_min) * 0.5;
    let m = mat3x3<f32>(abs(world_from_local[0].xyz), abs(world_from_local[1].xyz), abs(world_from_local[2].xyz));
    let extent = m * half;
    for (var i = 0u; i < occlusion.frustum_planes; i++) {
        let plane = view.frustum[i];
        if dot(plane.xyz, center) + plane.w + dot(abs(plane.xyz), extent) < 0.0 {
            return false;
        }
    }
@if(VIRTUAL_SHADOWS) {
    if !vsm_any_to_draw(vsm_pages_of(center, extent)) {
        return false;
    }
}
    return true;
}

/// In the `flags` of an instance: its graph material moves the vertices, or cuts the holes, with
/// the time or the weather.
const MOVES_ITSELF: u32 = 0x02000000u;

/// By how many metres World Position Offset, the relief of the ground and the weather wind
/// can move the vertices of the instance: bits 16–24 of `flags` are the margin of the first
/// two (`motion_flags` in `bulk.rs`: tenths of a metre up to 25.6 m, then four at a time), bits
/// 0–7 the wind.
fn moved(instance: Instance) -> f32 {
    let steps = f32((instance.flags >> 16u) & 0x1ffu);
    let margin = min(steps, 256.0) * 0.1 + max(steps - 256.0, 0.0) * 0.4;
    let wind = f32(instance.flags & 0x00ffu) / 32.0;
    return margin + select(0.0, clamp(wind * 2.0, 0.5, 4.0), wind > 0.0);
}

/// [`moved`] per local axis.
fn wpo_growth(instance: Instance) -> vec3<f32> {
    let margin = moved(instance);
    if margin <= 0.0 {
        return vec3(0.0);
    }
    let scale = vec3(
        length(instance.world_from_local[0].xyz),
        length(instance.world_from_local[1].xyz),
        length(instance.world_from_local[2].xyz),
    );
    return margin / max(scale, vec3(1e-6));
}

/// [`in_frustum`] with the box widened by the World Position Offset.
fn instance_in_frustum(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    let grow = wpo_growth(instance);
    return in_frustum(aabb_min - grow, aabb_max + grow, instance.world_from_local);
}

/// [`occluded`] with the box widened by the World Position Offset.
fn instance_occluded(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    let grow = wpo_growth(instance);
    return occluded(aabb_min - grow, aabb_max + grow, instance.world_from_local);
}

/// Is the box surely hidden according to the pyramid of this pass?
/// A box that crosses the near plane is never hidden (spec §6).
fn occluded(aabb_min: vec3<f32>, aabb_max: vec3<f32>, world_from_local: mat4x4<f32>) -> bool {
    if occlusion.enabled == 0u {
        return false;
    }
    var lo = vec2(1e30);
    var hi = vec2(-1e30);
    var nearest = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let corner = select(aabb_min, aabb_max, vec3((i & 1u) != 0u, (i & 2u) != 0u, (i & 4u) != 0u));
        let clip = occlusion.clip_from_world * vec4((world_from_local * vec4(corner, 1.0)).xyz, 1.0);
        if clip.w <= 1e-5 {
            return false;
        }
        let ndc = clip.xyz / clip.w;
        if ndc.z >= 1.0 {
            return false;
        }
        let pixel = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * occlusion.viewport;
        lo = min(lo, pixel);
        hi = max(hi, pixel);
        nearest = max(nearest, ndc.z);
    }
    lo = max(lo, vec2(0.0));
    hi = min(hi, occlusion.viewport - 1.0);
    if any(lo > hi) {
        // Off screen: the frustum decides.
        return false;
    }
    // Level at which the rectangle covers at most 2 texels per side (a texel of
    // level 0 covers 2×2 pixels).
    let span = max(hi.x - lo.x, hi.y - lo.y) * 0.5;
    let level = min(u32(max(ceil(log2(max(span, 1.0))), 0.0)), occlusion.levels - 1u);
    let size = vec2<i32>(textureDimensions(hzb, level));
    let scale = exp2(f32(level + 1u));
    let t_lo = clamp(vec2<i32>(floor(lo / scale)), vec2(0), size - 1);
    let t_hi = clamp(vec2<i32>(floor(hi / scale)), vec2(0), size - 1);
    var farthest = 1.0;
    for (var y = t_lo.y; y <= t_hi.y; y++) {
        for (var x = t_lo.x; x <= t_hi.x; x++) {
            farthest = min(farthest, textureLoad(hzb, vec2(x, y), level).r);
        }
    }
    return nearest < farthest;
}

fn group_available(mesh: MeshInfo, group: u32) -> bool {
    if group == NONE {
        return true;
    }
    return ((group_bits[mesh.group_bits + (group >> 5u)] >> (group & 31u)) & 1u) != 0u;
}

/// In the node queues, high bit of the instance: node visited only for
/// prefetch (asks for pages, does not draw).
const PREFETCH_BIT: u32 = 0x80000000u;

fn push_node(level: u32, item: vec2<u32>) {
    let index = atomicAdd(&args[level * 4u + 3u], 1u);
    if index >= NODE_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW], 1u);
        return;
    }
    if (level & 1u) == 0u {
        queue_a[index] = item;
    } else {
        queue_b[index] = item;
    }
    atomicMax(&args[level * 4u], min((index * 4u) / 64u + 1u, MAX_GROUPS));
}

/// Appends an element to a post list; returns the index or NONE.
fn push_post(counter: u32) -> u32 {
    let index = atomicAdd(&args[counter + 3u], 1u);
    if index >= POST_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW + 3u], 1u);
        return NONE;
    }
    atomicMax(&args[counter], index / 64u + 1u);
    return index;
}


// ---------------------------------------------------------------------------
// Instances.

/// Bulk instances disappear beyond a distance and may cast no shadow.
fn wanted(instance: Instance) -> bool {
    let shadow = occlusion.frustum_planes == 4u;
    if (instance.flags & 0x80000000u) != 0u && (shadow || VIRTUAL) {
        return false;
    }
    let away = distance(instance.world_from_local[3].xyz, occlusion.camera.xyz);
    // The height of the whole plant (`Foot::tall`), 0 for what is not one. (In a virtual shadow
    // map its level says it, `vsm_plant_texel`: a page is kept while the camera goes.)
    let tall = instance.local_from_world[0].w;
    if shadow && occlusion.plant_reach > 0.0 && tall > 0.0 && away > tall * occlusion.plant_reach {
        return false;
    }
    return instance.draw_distance <= 0.0 || away <= instance.draw_distance;
}

/// The largest texel of the levels a plant casts in, metres: of those that are read, as
/// `vsm_level_of` chooses them, from nearer than as many times its height as `plant_reach`.
@if(VIRTUAL_SHADOWS)
fn vsm_plant_texel(tall: f32) -> f32 {
    // (An orthographic view reads one level, however far away.)
    if occlusion.plant_reach <= 0.0 || tall <= 0.0 || occlusion.camera.w <= 0.0 {
        return 1e30;
    }
    return tall * occlusion.plant_reach * vsm_frame.eye.w * exp2(vsm_frame.bias);
}

@compute @workgroup_size(64, 1, 1)
fn cull_instances(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    // `level` here is the first block of the dispatch.
    let block = instance_blocks[immediates.level + group.x];
    if thread >= block.y {
        return;
    }
    let i = block.x + thread;
    let instance = instances[i];
    if instance.mesh == NONE || !wanted(instance) {
        return;
    }
    let mesh = meshes[instance.mesh];
@if(VIRTUAL_SHADOWS) {
    // Once for each level in which it touches a page that is drawn, and is not too small to
    // cast anything there.
    let m = instance.world_from_local;
    let center = (m * vec4((mesh.aabb_min + mesh.aabb_max) * 0.5, 1.0)).xyz;
    let extent = mat3x3<f32>(abs(m[0].xyz), abs(m[1].xyz), abs(m[2].xyz)) * ((mesh.aabb_max - mesh.aabb_min) * 0.5 + wpo_growth(instance));
    let radius = length(extent);
    // What moves by itself, in every level, and what the wind moves, in the levels whose
    // texels are fine enough to show it, is drawn at every frame into pages of its own.
    let goes = i >= occlusion.moving_first && i - occlusion.moving_first < occlusion.moving_count;
    let sways = (instance.flags & (0xffu | MOVES_ITSELF)) != 0u;
    let widest = vsm_plant_texel(instance.local_from_world[0].w);
    for (var level = 0u; level < 16u; level++) {
        var into = level;
        // The finest level that shows what is drawn into this one.
        var shown = level;
        if vsm_frame.moving_pages > 0u && (goes || (sways && level < vsm_frame.moving_levels)) {
            into += VSM_MOVING;
            shown = vsm_moving_to(level);
        }
        if vsm_texel(shown) > widest {
            break;
        }
        // The coarsest table of a level: whether anything of it is drawn.
        if vsm_places[into * VSM_LEVEL_WORDS + vsm_mip_offset(7u)] == 0u || radius < vsm_texel(level) * vsm_frame.smallest {
            continue;
        }
        vsm_level = into;
        if vsm_any_to_draw(vsm_pages_of(center, extent)) {
            push_node(0u, vec2(i | (into << VSM_LEVEL_SHIFT), mesh.node_offset + mesh.root_node));
        }
    }
    return;
}
@if(!VIRTUAL_SHADOWS) {
    if !instance_in_frustum(mesh.aabb_min, mesh.aabb_max, instance) {
        return;
    }
    if instance_occluded(mesh.aabb_min, mesh.aabb_max, instance) {
        let index = push_post(ARGS_POST_INSTANCES);
        if index != NONE {
            post_instances[index] = i;
        }
        return;
    }
    push_node(0u, vec2(i, mesh.node_offset + mesh.root_node));
}
}

@compute @workgroup_size(64, 1, 1)
fn cull_post_instances(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= min(first_args[ARGS_POST_INSTANCES + 3u], POST_CAPACITY) {
        return;
    }
    let i = post_instances[id.x];
    let instance = instances[i];
    let mesh = meshes[instance.mesh];
    if instance_occluded(mesh.aabb_min, mesh.aabb_max, instance) {
        return;
    }
    push_node(0u, vec2(i, mesh.node_offset + mesh.root_node));
}

// ---------------------------------------------------------------------------
// Hierarchy.

/// A slot: LOD and frustum (if `test_lod_and_frustum`), occlusion, then node
/// or leaf. With [`PREFETCH_BIT`] in the instance the slot is visited only to
/// ask for the pages that would be needed when getting closer.
fn visit_slot(tagged_instance: u32, global_slot: u32, level: u32, test_lod_and_frustum: bool) {
    let slot = nodes[global_slot];
    if slot.child == NONE {
        return;
    }
    var prefetch = (tagged_instance & PREFETCH_BIT) != 0u;
    var instance_index = tagged_instance & ~PREFETCH_BIT;
    var level_tag = 0u;
@if(VIRTUAL_SHADOWS) {
    vsm_level = (tagged_instance >> VSM_LEVEL_SHIFT) & 31u;
    level_tag = tagged_instance & ~VSM_INSTANCE;
    instance_index = tagged_instance & VSM_INSTANCE;
    prefetch = false;
}
    let instance = instances[instance_index];
    let mesh = meshes[instance.mesh];
    var error = 0.0;
    if test_lod_and_frustum {
        error = projected(slot.max_parent_error, slot.parent_sphere, instance);
        if error <= 1.0 {
            // Outside the cut: we descend further only for the prefetch.
            if error <= occlusion.prefetch_threshold || occlusion.prefetch_threshold <= 0.0 {
                return;
            }
            prefetch = true;
        }
        if !instance_in_frustum(slot.aabb_min, slot.aabb_max, instance) {
            return;
        }
        if prefetch {
            // The prefetch does not enter the lists of pass 2.
            if instance_occluded(slot.aabb_min, slot.aabb_max, instance) {
                return;
            }
        } else if occlusion.pass_index == 1u && instance_occluded(slot.aabb_min, slot.aabb_max, instance) {
            let index = push_post(ARGS_POST_SLOTS);
            if index != NONE {
                post_slots[index] = vec2(instance_index, global_slot);
            }
            return;
        }
    }
    if occlusion.pass_index == 2u && instance_occluded(slot.aabb_min, slot.aabb_max, instance) {
        return;
    }
    if (slot.child & LEAF_BIT) == 0u {
        if level + 1u < MAX_LEVELS {
            let tag = select(0u, PREFETCH_BIT, prefetch) | level_tag;
            push_node(level + 1u, vec2(instance_index | tag, mesh.node_offset + slot.child));
        }
        return;
    }
    let page_index = slot.child & ~LEAF_BIT;
    let page = page_table[mesh.page_table + page_index];
    if page == NONE {
        // Page not resident: it is requested, with the projected error that
        // we wanted to refine as priority (negative for prefetch: it comes after all
        // the others). Meanwhile the parents act as streaming leaves.
        let index = atomicAdd(&requests[0], 1u);
        if index < REQUEST_CAPACITY {
            if !test_lod_and_frustum {
                error = projected(slot.max_parent_error, slot.parent_sphere, instance);
            }
            let priority = select(min(error, 1e30), min(error, 1.0) - 1.0, prefetch);
            atomicStore(&requests[1u + index * 3u], instance.mesh);
            atomicStore(&requests[2u + index * 3u], page_index);
            atomicStore(&requests[3u + index * 3u], bitcast<u32>(priority));
        }
        return;
    }
    if prefetch {
        // Already resident: the prefetch does not mark it as used (it can be
        // freed for a real request) and draws nothing.
        return;
    }
    page_usage[mesh.page_table + page_index] = view.frame_count;
    let index = atomicAdd(&args[ARGS_LEAVES + 3u], 1u);
    if index >= LEAF_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW + 1u], 1u);
        return;
    }
    leaves[index] = vec4(instance_index, page, slot.clusters, level_tag >> VSM_LEVEL_SHIFT);
    atomicMax(&args[ARGS_LEAVES], min((index * 32u) / 64u + 1u, MAX_GROUPS));
}

@compute @workgroup_size(64, 1, 1)
fn cull_nodes(@builtin(global_invocation_id) id: vec3<u32>) {
    let threads = min(atomicLoad(&args[immediates.level * 4u + 3u]), NODE_CAPACITY) * 4u;
    for (var thread = id.x; thread < threads; thread += DISPATCH_STRIDE) {
        cull_node(thread);
    }
}

fn cull_node(thread: u32) {
    let level = immediates.level;
    let item_index = thread / 4u;
    var item: vec2<u32>;
    if (level & 1u) == 0u {
        item = queue_a[item_index];
    } else {
        item = queue_b[item_index];
    }
    visit_slot(item.x, item.y * 4u + (thread & 3u), level, true);
}

/// Pass 2: the slots hidden in pass 1. Their children enter the
/// queue of level 1 of this pass's traversal (there is no previous
/// level: we start from level 0 with the post instances).
@compute @workgroup_size(64, 1, 1)
fn cull_post_slots(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= min(first_args[ARGS_POST_SLOTS + 3u], POST_CAPACITY) {
        return;
    }
    let item = post_slots[id.x];
    visit_slot(item.x, item.y, 0u, false);
}

// ---------------------------------------------------------------------------
// Clusters.

/// In a level of a virtual shadow map: small in its texels. A level has no near plane to cross.
@if(VIRTUAL_SHADOWS)
fn use_software(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    if immediates.count == 2u {
        return false;
    }
    let m = instance.world_from_local;
    let scale = max(length(m[0].xyz), max(length(m[1].xyz), length(m[2].xyz)));
    let radius = length(aabb_max - aabb_min) * 0.5 * scale;
    return immediates.count == 1u || radius < SOFTWARE_RADIUS * vsm_texel(vsm_level & 15u);
}

/// Software raster if the cluster is small on screen and entirely in front of the near
/// plane (the software raster does not clip). In `cull_clusters`
/// `immediates.count` chooses the raster for comparisons (`--facet-raster`):
/// 0 automatic, 1 software only, 2 hardware only.
@if(!VIRTUAL_SHADOWS)
fn use_software(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    if immediates.count == 2u {
        return false;
    }
    let m = instance.world_from_local;
    let center = (m * vec4((aabb_min + aabb_max) * 0.5, 1.0)).xyz;
    let scale = max(length(m[0].xyz), max(length(m[1].xyz), length(m[2].xyz)));
    let radius = length(aabb_max - aabb_min) * 0.5 * scale;
    // Distance along the view axis: the near plane is perpendicular to it.
    let forward = -view.world_from_view[2].xyz;
    let orthographic = view.clip_from_view[3][3] == 1.0;
    let depth = dot(center - view.world_position, forward) - radius;
    let nearest = depth - moved(instance);
    let near = view.clip_from_view[3][2];
    if !orthographic && nearest <= near * 2.0 {
        return false;
    }
    if immediates.count == 1u {
        return true;
    }
    var pixels = radius * view.clip_from_view[1][1] * view.viewport.w * 0.5;
    if !orthographic {
        pixels /= depth;
    }
    return pixels < SOFTWARE_RADIUS;
}

/// A cluster for the hardware raster.
fn emit_hardware(item: vec4<u32>) {
    let index = atomicAdd(&args[ARGS_DRAW + 1u], 1u) + first_args[ARGS_DRAW + 1u];
    if index >= HALF_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
        return;
    }
    visible[VISIBLE_CAPACITY - 1u - index] = item;
}

/// In a level of a virtual shadow map the hardware draws a cluster into a square of four by
/// four pages, its viewport, which begins at the first page the cluster touches in which
/// something is drawn; a larger cluster once for each such square. The square goes with
/// the cluster in the fourth word (its first page, from the first of the window).
///
/// (With squares at fixed places a cluster of leaves near the camera, a page or two wide, was
/// drawn 2.3 times on average, all of its vertices each time; with squares as large as 32 pages
/// once, but filling with fragments all the pages around those that are drawn.)
@if(VIRTUAL_SHADOWS)
fn emit_squares(item: vec4<u32>, aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) {
    let grow = wpo_growth(instance);
    let m = instance.world_from_local;
    let center = (m * vec4((aabb_min + aabb_max) * 0.5, 1.0)).xyz;
    let extent = mat3x3<f32>(abs(m[0].xyz), abs(m[1].xyz), abs(m[2].xyz)) * ((aabb_max - aabb_min) * 0.5 + grow);
    let pages = vsm_pages_of(center, extent);
    let window = vsm_frame.levels[vsm_level & 15u].window;
    let table = vsm_level * VSM_LEVEL_WORDS;
    for (var y = pages.y; y <= pages.w; y += VSM_BLOCK) {
        for (var x = pages.x; x <= pages.z; x += VSM_BLOCK) {
            let last = min(vec2(x, y) + VSM_BLOCK - 1, pages.zw);
            if !vsm_any_to_draw(vec4(x, y, last)) {
                continue;
            }
            var corner = last + 1;
            for (var j = y; j <= last.y; j++) {
                for (var i = x; i <= last.x; i++) {
                    let slot = (vec2(i, j) + window) & vec2(VSM_LEVEL_PAGES - 1);
                    if vsm_places[table + u32(slot.y * VSM_LEVEL_PAGES + slot.x)] != 0u {
                        corner = min(corner, vec2(i, j));
                    }
                }
            }
            if all(corner <= last) {
                emit_hardware(vec4(item.xyz, u32(corner.x) | (u32(corner.y) << 8u) | (vsm_level << 16u)));
            }
        }
    }
}

fn emit_visible(item: vec4<u32>, c: u32, aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) {
    atomicAdd(&args[ARGS_TRIANGLES], (pages[c] >> 8u) & 255u);
    if use_software(aabb_min, aabb_max, instance) {
        let index = atomicAdd(&args[ARGS_SOFTWARE + 3u], 1u) + first_args[ARGS_SOFTWARE + 3u];
        if index >= HALF_CAPACITY {
            atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
            return;
        }
        visible[index] = vec4(item.xyz, select(item.w, vsm_level, VIRTUAL));
    } else {
@if(VIRTUAL_SHADOWS)
        emit_squares(item, aabb_min, aabb_max, instance);
@if(!VIRTUAL_SHADOWS)
        emit_hardware(item);
    }
}

fn cluster_aabb(c: u32) -> array<vec3<f32>, 2> {
    return array(
        vec3(bitcast<f32>(pages[c + 20u]), bitcast<f32>(pages[c + 21u]), bitcast<f32>(pages[c + 22u])),
        vec3(bitcast<f32>(pages[c + 24u]), bitcast<f32>(pages[c + 25u]), bitcast<f32>(pages[c + 26u])),
    );
}

@compute @workgroup_size(64, 1, 1)
fn cull_clusters(@builtin(global_invocation_id) id: vec3<u32>) {
    let threads = min(atomicLoad(&args[ARGS_LEAVES + 3u]), LEAF_CAPACITY) * 32u;
    for (var thread = id.x; thread < threads; thread += DISPATCH_STRIDE) {
        cull_cluster(thread);
    }
}

fn cull_cluster(thread: u32) {
    let leaf = leaves[thread / 32u];
    let k = thread & 31u;
    if k >= (leaf.z >> 16u) {
        return;
    }
    let cluster = (leaf.z & 0xffffu) + k;
    let page = leaf.y;
    let c = page + PAGE_HEADER_WORDS + cluster * CLUSTER_HEADER_WORDS;
    vsm_level = leaf.w;
    let instance = instances[leaf.x];
    let mesh = meshes[instance.mesh];

    // The `residency::draws` test.
    let group = pages[c + 19u];
    if !group_available(mesh, group) {
        return;
    }
    let parent_sphere = vec4(bitcast<f32>(pages[c + 12u]), bitcast<f32>(pages[c + 13u]), bitcast<f32>(pages[c + 14u]), bitcast<f32>(pages[c + 15u]));
    if projected(bitcast<f32>(pages[c + 17u]), parent_sphere, instance) <= 1.0 {
        return;
    }
    let generating = pages[c + 18u];
    let streaming_leaf = generating != NONE && !group_available(mesh, generating);
    let lod_sphere = vec4(bitcast<f32>(pages[c + 8u]), bitcast<f32>(pages[c + 9u]), bitcast<f32>(pages[c + 10u]), bitcast<f32>(pages[c + 11u]));
    if !streaming_leaf && projected(bitcast<f32>(pages[c + 16u]), lod_sphere, instance) > 1.0 {
        return;
    }
    let aabb = cluster_aabb(c);
    if !instance_in_frustum(aabb[0], aabb[1], instance) {
        return;
    }
    let item = vec4(leaf.x, page, cluster, 0u);
    if instance_occluded(aabb[0], aabb[1], instance) {
        if occlusion.pass_index == 1u {
            let index = push_post(ARGS_POST_CLUSTERS);
            if index != NONE {
                post_clusters[index] = item;
            }
        }
        return;
    }
    emit_visible(item, c, aabb[0], aabb[1], instance);
}

/// Pass 2: the clusters hidden in pass 1, retested on the current pyramid.
@compute @workgroup_size(64, 1, 1)
fn cull_post_clusters(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= min(first_args[ARGS_POST_CLUSTERS + 3u], POST_CAPACITY) {
        return;
    }
    let item = post_clusters[id.x];
    let c = item.y + PAGE_HEADER_WORDS + item.z * CLUSTER_HEADER_WORDS;
    let instance = instances[item.x];
    let aabb = cluster_aabb(c);
    if instance_occluded(aabb[0], aabb[1], instance) {
        return;
    }
    emit_visible(item, c, aabb[0], aabb[1], instance);
}

/// After the culling of a pass: counts limited to the capacity and
/// arguments of the dispatches that follow.
@compute @workgroup_size(1, 1, 1)
fn finish() {
    let base_hw = first_args[ARGS_DRAW + 1u];
    let drawn = min(atomicLoad(&args[ARGS_DRAW + 1u]), HALF_CAPACITY - min(base_hw, HALF_CAPACITY));
    atomicStore(&args[ARGS_DRAW + 1u], drawn);
    // Software raster: one workgroup per cluster, in 2D beyond 65535 per dimension.
    let base_sw = first_args[ARGS_SOFTWARE + 3u];
    let software = min(atomicLoad(&args[ARGS_SOFTWARE + 3u]), HALF_CAPACITY - min(base_sw, HALF_CAPACITY));
    atomicStore(&args[ARGS_SOFTWARE + 3u], software);
    atomicStore(&args[ARGS_SOFTWARE], min(software, 65535u));
    atomicStore(&args[ARGS_SOFTWARE + 1u], max((software + 65534u) / 65535u, 1u));
    // The post lists (only in pass 1) already have x from the atomicMax.
}
