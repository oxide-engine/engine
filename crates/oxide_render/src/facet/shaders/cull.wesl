//! Facet: culling e scelta del LOD sulla GPU (spec §6).
//!
//! 1. `cull_instances`: un thread per istanza, frustum sul box della mesh,
//!    la radice della gerarchia va nella coda del livello 0.
//! 2. `cull_nodes`: una dispatch per livello della gerarchia, 4 thread per nodo
//!    (uno per slot). Lo slot si visita se è nel frustum e l'errore massimo
//!    dei genitori proiettato supera un pixel; i nodi interni vanno nella
//!    coda del livello successivo, le foglie residenti nella lista delle foglie.
//! 3. `cull_clusters`: 32 thread per foglia (al più 24 cluster), il test del
//!    cluster è quello di `residency::draws`; i cluster scelti vanno nella
//!    lista dei visibili e negli argomenti del draw indiretto.
//!
//! Le code hanno capacità fissa: chi va oltre non scrive e conta lo sfioramento.

import bevy_render::view::View;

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
/// Code dei nodi, alternate fra i livelli: (istanza, nodo globale).
@group(0) @binding(11) var<storage, read_write> queue_a: array<vec2<u32>>;
@group(0) @binding(12) var<storage, read_write> queue_b: array<vec2<u32>>;
/// Foglie da esaminare: (istanza, prima parola della pagina, primo | quanti << 16, 0).
@group(0) @binding(13) var<storage, read_write> leaves: array<vec4<u32>>;
/// Cluster da disegnare: (istanza, prima parola della pagina, cluster, 0).
@group(0) @binding(14) var<storage, read_write> visible: array<vec4<u32>>;
/// Argomenti indiretti e contatori, vedi `ARGS_*`.
@group(0) @binding(15) var<storage, read_write> args: array<atomic<u32>>;

var<immediate> immediates: Immediates;

const NONE: u32 = 0xffffffffu;
const LEAF_BIT: u32 = 0x80000000u;
const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;

// Layout di `args` (parole): per ogni livello L, a 4L: dispatch x, y, z,
// numero di elementi. Poi foglie, draw, contatori di sfioramento.
const MAX_LEVELS: u32 = 32u;
const ARGS_LEAVES: u32 = 128u;
const ARGS_DRAW: u32 = 132u;
const ARGS_OVERFLOW: u32 = 136u;
const ARGS_SOFTWARE: u32 = 140u;
/// La lista dei visibili ha due metà: raster software dal fondo verso l'alto,
/// hardware dalla cima verso il basso.
const HALF_CAPACITY: u32 = 1048576u;
/// Sotto questo raggio proiettato (pixel) un cluster va al raster software.
const SOFTWARE_RADIUS: f32 = 32.0;

// Capacità: devono coincidere con quelle in `render.rs`.
const NODE_CAPACITY: u32 = 1048576u;
const LEAF_CAPACITY: u32 = 1048576u;
const VISIBLE_CAPACITY: u32 = 2097152u;

fn lod_scale() -> f32 {
    return 0.5 * view.clip_from_view[1][1] * view.viewport.w;
}

/// Errore proiettato in pixel di `err` sulla sfera (spazio locale).
fn projected(err: f32, sphere: vec4<f32>, camera: vec3<f32>) -> f32 {
    if err == 0.0 {
        return 0.0;
    }
    let distance = length(sphere.xyz - camera) - sphere.w;
    return err * lod_scale() / max(distance, 1e-3);
}

/// Box locale contro i piani del frustum (in mondo). Il piano lontano si
/// ignora: con la proiezione infinita non esiste.
fn in_frustum(aabb_min: vec3<f32>, aabb_max: vec3<f32>, world_from_local: mat4x4<f32>) -> bool {
    let center = (world_from_local * vec4((aabb_min + aabb_max) * 0.5, 1.0)).xyz;
    let half = (aabb_max - aabb_min) * 0.5;
    let m = mat3x3<f32>(abs(world_from_local[0].xyz), abs(world_from_local[1].xyz), abs(world_from_local[2].xyz));
    let extent = m * half;
    for (var i = 0u; i < 5u; i++) {
        let plane = view.frustum[i];
        if dot(plane.xyz, center) + plane.w + dot(abs(plane.xyz), extent) < 0.0 {
            return false;
        }
    }
    return true;
}

fn local_camera(instance: Instance) -> vec3<f32> {
    return (instance.local_from_world * vec4(view.world_position, 1.0)).xyz;
}

fn group_available(mesh: MeshInfo, group: u32) -> bool {
    if group == NONE {
        return true;
    }
    return ((group_bits[mesh.group_bits + (group >> 5u)] >> (group & 31u)) & 1u) != 0u;
}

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
    atomicMax(&args[level * 4u], (index * 4u) / 64u + 1u);
}

@compute @workgroup_size(64, 1, 1)
fn cull_instances(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i >= immediates.count {
        return;
    }
    let instance = instances[i];
    let mesh = meshes[instance.mesh];
    if !in_frustum(mesh.aabb_min, mesh.aabb_max, instance.world_from_local) {
        return;
    }
    push_node(0u, vec2(i, mesh.node_offset + mesh.root_node));
}

@compute @workgroup_size(64, 1, 1)
fn cull_nodes(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = immediates.level;
    let item_index = id.x / 4u;
    let count = min(atomicLoad(&args[level * 4u + 3u]), NODE_CAPACITY);
    if item_index >= count {
        return;
    }
    var item: vec2<u32>;
    if (level & 1u) == 0u {
        item = queue_a[item_index];
    } else {
        item = queue_b[item_index];
    }
    let slot = nodes[item.y * 4u + (id.x & 3u)];
    if slot.child == NONE {
        return;
    }
    let instance = instances[item.x];
    let mesh = meshes[instance.mesh];
    if projected(slot.max_parent_error, slot.parent_sphere, local_camera(instance)) <= 1.0 {
        return;
    }
    if !in_frustum(slot.aabb_min, slot.aabb_max, instance.world_from_local) {
        return;
    }
    if (slot.child & LEAF_BIT) == 0u {
        if level + 1u < MAX_LEVELS {
            push_node(level + 1u, vec2(item.x, mesh.node_offset + slot.child));
        }
        return;
    }
    let page = page_table[mesh.page_table + (slot.child & ~LEAF_BIT)];
    if page == NONE {
        // Pagina non residente: la richiesta di streaming arriva in M8.
        return;
    }
    let index = atomicAdd(&args[ARGS_LEAVES + 3u], 1u);
    if index >= LEAF_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW + 1u], 1u);
        return;
    }
    leaves[index] = vec4(item.x, page, slot.clusters, 0u);
    atomicMax(&args[ARGS_LEAVES], (index * 32u) / 64u + 1u);
}

@compute @workgroup_size(64, 1, 1)
fn cull_clusters(@builtin(global_invocation_id) id: vec3<u32>) {
    let leaf_index = id.x / 32u;
    let count = min(atomicLoad(&args[ARGS_LEAVES + 3u]), LEAF_CAPACITY);
    if leaf_index >= count {
        return;
    }
    let leaf = leaves[leaf_index];
    let k = id.x & 31u;
    if k >= (leaf.z >> 16u) {
        return;
    }
    let cluster = (leaf.z & 0xffffu) + k;
    let page = leaf.y;
    let c = page + PAGE_HEADER_WORDS + cluster * CLUSTER_HEADER_WORDS;
    let instance = instances[leaf.x];
    let mesh = meshes[instance.mesh];
    let camera = local_camera(instance);

    // Il test di `residency::draws`.
    let group = pages[c + 19u];
    if !group_available(mesh, group) {
        return;
    }
    let parent_sphere = vec4(bitcast<f32>(pages[c + 12u]), bitcast<f32>(pages[c + 13u]), bitcast<f32>(pages[c + 14u]), bitcast<f32>(pages[c + 15u]));
    if projected(bitcast<f32>(pages[c + 17u]), parent_sphere, camera) <= 1.0 {
        return;
    }
    let generating = pages[c + 18u];
    let streaming_leaf = generating != NONE && !group_available(mesh, generating);
    let lod_sphere = vec4(bitcast<f32>(pages[c + 8u]), bitcast<f32>(pages[c + 9u]), bitcast<f32>(pages[c + 10u]), bitcast<f32>(pages[c + 11u]));
    if !streaming_leaf && projected(bitcast<f32>(pages[c + 16u]), lod_sphere, camera) > 1.0 {
        return;
    }
    let aabb_min = vec3(bitcast<f32>(pages[c + 20u]), bitcast<f32>(pages[c + 21u]), bitcast<f32>(pages[c + 22u]));
    let aabb_max = vec3(bitcast<f32>(pages[c + 24u]), bitcast<f32>(pages[c + 25u]), bitcast<f32>(pages[c + 26u]));
    if !in_frustum(aabb_min, aabb_max, instance.world_from_local) {
        return;
    }
    if use_software(aabb_min, aabb_max, instance) {
        let index = atomicAdd(&args[ARGS_SOFTWARE + 3u], 1u);
        if index >= HALF_CAPACITY {
            atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
            return;
        }
        visible[index] = vec4(leaf.x, page, cluster, 0u);
    } else {
        let index = atomicAdd(&args[ARGS_DRAW + 1u], 1u);
        if index >= HALF_CAPACITY {
            atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
            return;
        }
        visible[VISIBLE_CAPACITY - 1u - index] = vec4(leaf.x, page, cluster, 0u);
    }
}

/// Raster software se il cluster è piccolo a schermo e tutto davanti al piano
/// vicino (il raster software non ritaglia).
/// In `cull_clusters` `immediates.count` sceglie il raster per i confronti
/// (`--facet-raster`): 0 automatico, 1 solo software, 2 solo hardware.
fn use_software(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    if immediates.count == 2u {
        return false;
    }
    let m = instance.world_from_local;
    let center = (m * vec4((aabb_min + aabb_max) * 0.5, 1.0)).xyz;
    let scale = max(length(m[0].xyz), max(length(m[1].xyz), length(m[2].xyz)));
    let radius = length(aabb_max - aabb_min) * 0.5 * scale;
    // Distanza lungo l'asse di vista: il piano vicino è perpendicolare a quello.
    let forward = -view.world_from_view[2].xyz;
    let depth = dot(center - view.world_position, forward) - radius;
    let near = view.clip_from_view[3][2];
    if depth <= near * 2.0 {
        return false;
    }
    if immediates.count == 1u {
        return true;
    }
    let pixels = radius * view.clip_from_view[1][1] * view.viewport.w * 0.5 / depth;
    return pixels < SOFTWARE_RADIUS;
}

/// Dopo il culling: il numero di istanze del draw non supera la capacità.
@compute @workgroup_size(1, 1, 1)
fn finish() {
    let drawn = min(atomicLoad(&args[ARGS_DRAW + 1u]), HALF_CAPACITY);
    atomicStore(&args[ARGS_DRAW + 1u], drawn);
    // Raster software: un workgroup per cluster, in 2D oltre i 65535 per dimensione.
    let software = min(atomicLoad(&args[ARGS_SOFTWARE + 3u]), HALF_CAPACITY);
    atomicStore(&args[ARGS_SOFTWARE + 3u], software);
    atomicStore(&args[ARGS_SOFTWARE], min(software, 65535u));
    atomicStore(&args[ARGS_SOFTWARE + 1u], max((software + 65534u) / 65535u, 1u));
}
