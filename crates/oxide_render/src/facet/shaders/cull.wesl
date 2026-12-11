//! Facet: culling e scelta del LOD sulla GPU (spec §6), in due passate per
//! l'occlusione.
//!
//! Passata 1 (occlusione con l'HZB del frame precedente, vista precedente):
//! 1. `cull_instances`: un thread per istanza, frustum sul box della mesh,
//!    la radice della gerarchia va nella coda del livello 0.
//! 2. `cull_nodes`: una dispatch per livello, 4 thread per nodo (uno per slot).
//!    Lo slot si visita se è nel frustum e l'errore massimo dei genitori
//!    proiettato supera un pixel; i nodi interni vanno nella coda del livello
//!    successivo, le foglie residenti nella lista delle foglie.
//! 3. `cull_clusters`: 32 thread per foglia, il test di `residency::draws`;
//!    i cluster scelti vanno nella lista dei visibili, metà software o hardware.
//!
//! Ciò che l'HZB precedente dice nascosto non si scarta: va nelle liste
//! "post" (istanze, slot, cluster). Dopo il raster della passata 1 si
//! ricostruisce l'HZB con la profondità attuale e la passata 2 ritesta le
//! liste post (`cull_post_*`) e prosegue la traversata da lì; ciò che resta
//! nascosto ora si scarta. Il risultato è conservativo anche se la scena si muove.
//!
//! Le code hanno capacità fissa: chi va oltre non scrive e conta lo sfioramento.

import bevy_render::view::View;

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

/// Vista e piramide per il test di occlusione di questa passata.
struct Occlusion {
    clip_from_world: mat4x4<f32>,
    /// Dimensione della vista in pixel.
    viewport: vec2<f32>,
    /// 0 = nessun test (primo frame o occlusione spenta).
    enabled: u32,
    /// 1 o 2.
    pass_index: u32,
    /// Livelli della piramide.
    levels: u32,
    /// Piani del frustum da testare: 5 per le camere (lati e vicino), 4 per le
    /// viste delle ombre (chi sta dietro il piano vicino proietta comunque).
    frustum_planes: u32,
    /// Prefetch: gli slot con errore proiettato fra questa soglia e 1 pixel
    /// (servirebbero con la camera più vicina) chiedono le loro pagine con
    /// priorità negativa. 0 = spento.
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
/// Argomenti indiretti e contatori di questa passata, vedi `ARGS_*`.
@group(0) @binding(15) var<storage, read_write> args: array<atomic<u32>>;
/// Argomenti della passata 1 (nella passata 1: zeri). Danno da dove proseguono
/// le liste dei visibili e quanti elementi hanno le liste post.
@group(0) @binding(20) var<storage, read> first_args: array<u32>;
@group(0) @binding(21) var hzb: texture_2d<f32>;
@group(0) @binding(22) var<storage, read> occlusion: Occlusion;
/// Liste post: istanze, slot (istanza, slot globale), cluster come `visible`.
@group(0) @binding(23) var<storage, read_write> post_instances: array<u32>;
@group(0) @binding(24) var<storage, read_write> post_slots: array<vec2<u32>>;
@group(0) @binding(25) var<storage, read_write> post_clusters: array<vec4<u32>>;
/// Streaming: richieste di pagine mancanti. [0] = quante, poi per richiesta
/// (mesh, pagina, priorità come bit di un f32 positivo).
@group(0) @binding(27) var<storage, read_write> requests: array<atomic<u32>>;
/// Streaming: per pagina (indice globale come nella tabella delle pagine)
/// l'ultimo frame in cui la traversata l'ha usata.
@group(0) @binding(28) var<storage, read_write> page_usage: array<u32>;

var<immediate> immediates: Immediates;

const NONE: u32 = 0xffffffffu;
const LEAF_BIT: u32 = 0x80000000u;
const PAGE_HEADER_WORDS: u32 = 4u;
const CLUSTER_HEADER_WORDS: u32 = 32u;

// Layout di `args` (parole): per ogni livello L, a 4L: dispatch x, y, z,
// numero di elementi. Poi foglie, draw, sfioramenti, raster software, liste post.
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

// Capacità: devono coincidere con quelle in `render.rs`.
const NODE_CAPACITY: u32 = 1048576u;
const LEAF_CAPACITY: u32 = 1048576u;
const VISIBLE_CAPACITY: u32 = 2097152u;
const POST_CAPACITY: u32 = 1048576u;
/// Workgroup al massimo per dimensione di una dispatch. Le code dei nodi e
/// delle foglie possono chiederne di più (32 thread per foglia: oltre 131 070
/// foglie): la dispatch resta a questo limite e ogni thread prende più
/// elementi, a passo [`DISPATCH_STRIDE`].
const MAX_GROUPS: u32 = 65535u;
const DISPATCH_STRIDE: u32 = 4194240u;
const REQUEST_CAPACITY: u32 = 16384u;
/// La lista dei visibili ha due metà: raster software dal fondo verso l'alto,
/// hardware dalla cima verso il basso.
const HALF_CAPACITY: u32 = 1048576u;
/// Sotto questo raggio proiettato (pixel) un cluster va al raster software.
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
    return min(error, projected_from(err, sphere, instance, occlusion.camera));
}

/// Box locale contro i piani del frustum (in mondo). Il piano lontano si
/// ignora: con la proiezione infinita non esiste.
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
    return true;
}

/// Di quanto il World Position Offset del materiale può spostare i vertici
/// dell'istanza, per asse locale: i bit 16–30 di `flags` sono il margine in
/// centimetri nel mondo, diviso per la scala di ciascun asse.
fn wpo_growth(instance: Instance) -> vec3<f32> {
    let margin = f32((instance.flags >> 16u) & 0x7fffu) * 0.01;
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

/// [`in_frustum`] col box allargato dal World Position Offset.
fn instance_in_frustum(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    let grow = wpo_growth(instance);
    return in_frustum(aabb_min - grow, aabb_max + grow, instance.world_from_local);
}

/// [`occluded`] col box allargato dal World Position Offset.
fn instance_occluded(aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) -> bool {
    let grow = wpo_growth(instance);
    return occluded(aabb_min - grow, aabb_max + grow, instance.world_from_local);
}

/// Il box è sicuramente nascosto secondo la piramide di questa passata?
/// Un box che attraversa il piano vicino non è mai nascosto (spec §6).
fn occluded(aabb_min: vec3<f32>, aabb_max: vec3<f32>, world_from_local: mat4x4<f32>) -> bool {
    if occlusion.enabled == 0u {
        return false;
    }
    var lo = vec2(1e30);
    var hi = vec2(-1e30);
    var nearest = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let corner = select(aabb_min, aabb_max, vec3((i & 1u) != 0u, (i & 2u) != 0u, (i & 4u) != 0u));
        let clip = occlusion.clip_from_world * (world_from_local * vec4(corner, 1.0));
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
        // Fuori dallo schermo: lo decide il frustum.
        return false;
    }
    // Livello in cui il rettangolo copre al più 2 texel per lato (un texel del
    // livello 0 copre 2×2 pixel).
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

/// Nelle code dei nodi, bit alto dell'istanza: nodo visitato solo per il
/// prefetch (chiede pagine, non disegna).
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

/// Accoda un elemento a una lista post; restituisce l'indice o NONE.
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
// Istanze.

/// Le istanze in blocco spariscono oltre una distanza e possono non fare ombra.
fn wanted(instance: Instance) -> bool {
    if (instance.flags & 0x80000000u) != 0u && occlusion.frustum_planes == 4u {
        return false;
    }
    return instance.draw_distance <= 0.0
        || distance(instance.world_from_local[3].xyz, occlusion.camera.xyz) <= instance.draw_distance;
}

@compute @workgroup_size(64, 1, 1)
fn cull_instances(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= immediates.count {
        return;
    }
    // `level` qui è la prima istanza della serie.
    let i = immediates.level + id.x;
    let instance = instances[i];
    if instance.mesh == NONE || !wanted(instance) {
        return;
    }
    let mesh = meshes[instance.mesh];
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
// Gerarchia.

/// Uno slot: LOD e frustum (se `test_lod_and_frustum`), occlusione, poi nodo
/// o foglia. Con [`PREFETCH_BIT`] nell'istanza lo slot si visita solo per
/// chiedere le pagine che servirebbero avvicinandosi.
fn visit_slot(tagged_instance: u32, global_slot: u32, level: u32, test_lod_and_frustum: bool) {
    let slot = nodes[global_slot];
    if slot.child == NONE {
        return;
    }
    var prefetch = (tagged_instance & PREFETCH_BIT) != 0u;
    let instance_index = tagged_instance & ~PREFETCH_BIT;
    let instance = instances[instance_index];
    let mesh = meshes[instance.mesh];
    var error = 0.0;
    if test_lod_and_frustum {
        error = projected(slot.max_parent_error, slot.parent_sphere, instance);
        if error <= 1.0 {
            // Fuori dal taglio: si scende ancora solo per il prefetch.
            if error <= occlusion.prefetch_threshold || occlusion.prefetch_threshold <= 0.0 {
                return;
            }
            prefetch = true;
        }
        if !instance_in_frustum(slot.aabb_min, slot.aabb_max, instance) {
            return;
        }
        if prefetch {
            // Il prefetch non entra nelle liste della passata 2.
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
            let tag = select(0u, PREFETCH_BIT, prefetch);
            push_node(level + 1u, vec2(instance_index | tag, mesh.node_offset + slot.child));
        }
        return;
    }
    let page_index = slot.child & ~LEAF_BIT;
    let page = page_table[mesh.page_table + page_index];
    if page == NONE {
        // Pagina non residente: la si chiede, con priorità l'errore proiettato
        // che si voleva raffinare (negativa per il prefetch: viene dopo tutte
        // le altre). Intanto i genitori fanno da foglie di streaming.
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
        // Già residente: il prefetch non la marca come usata (la si può
        // liberare per una richiesta vera) e non disegna nulla.
        return;
    }
    page_usage[mesh.page_table + page_index] = view.frame_count;
    let index = atomicAdd(&args[ARGS_LEAVES + 3u], 1u);
    if index >= LEAF_CAPACITY {
        atomicAdd(&args[ARGS_OVERFLOW + 1u], 1u);
        return;
    }
    leaves[index] = vec4(instance_index, page, slot.clusters, 0u);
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

/// Passata 2: gli slot nascosti nella passata 1. I loro figli entrano nella
/// coda del livello 1 della traversata di questa passata (non c'è un livello
/// precedente: si parte dal livello 0 con le istanze post).
@compute @workgroup_size(64, 1, 1)
fn cull_post_slots(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= min(first_args[ARGS_POST_SLOTS + 3u], POST_CAPACITY) {
        return;
    }
    let item = post_slots[id.x];
    visit_slot(item.x, item.y, 0u, false);
}

// ---------------------------------------------------------------------------
// Cluster.

/// Raster software se il cluster è piccolo a schermo e tutto davanti al piano
/// vicino (il raster software non ritaglia). In `cull_clusters`
/// `immediates.count` sceglie il raster per i confronti (`--facet-raster`):
/// 0 automatico, 1 solo software, 2 solo hardware.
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
    let orthographic = view.clip_from_view[3][3] == 1.0;
    let depth = dot(center - view.world_position, forward) - radius;
    let near = view.clip_from_view[3][2];
    if !orthographic && depth <= near * 2.0 {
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

fn emit_visible(item: vec4<u32>, c: u32, aabb_min: vec3<f32>, aabb_max: vec3<f32>, instance: Instance) {
    atomicAdd(&args[ARGS_TRIANGLES], (pages[c] >> 8u) & 255u);
    if use_software(aabb_min, aabb_max, instance) {
        let index = atomicAdd(&args[ARGS_SOFTWARE + 3u], 1u) + first_args[ARGS_SOFTWARE + 3u];
        if index >= HALF_CAPACITY {
            atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
            return;
        }
        visible[index] = item;
    } else {
        let index = atomicAdd(&args[ARGS_DRAW + 1u], 1u) + first_args[ARGS_DRAW + 1u];
        if index >= HALF_CAPACITY {
            atomicAdd(&args[ARGS_OVERFLOW + 2u], 1u);
            return;
        }
        visible[VISIBLE_CAPACITY - 1u - index] = item;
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
    let instance = instances[leaf.x];
    let mesh = meshes[instance.mesh];

    // Il test di `residency::draws`.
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

/// Passata 2: i cluster nascosti nella passata 1, ritestati sulla piramide attuale.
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

/// Dopo il culling di una passata: conteggi limitati alla capacità e
/// argomenti delle dispatch che seguono.
@compute @workgroup_size(1, 1, 1)
fn finish() {
    let base_hw = first_args[ARGS_DRAW + 1u];
    let drawn = min(atomicLoad(&args[ARGS_DRAW + 1u]), HALF_CAPACITY - min(base_hw, HALF_CAPACITY));
    atomicStore(&args[ARGS_DRAW + 1u], drawn);
    // Raster software: un workgroup per cluster, in 2D oltre i 65535 per dimensione.
    let base_sw = first_args[ARGS_SOFTWARE + 3u];
    let software = min(atomicLoad(&args[ARGS_SOFTWARE + 3u]), HALF_CAPACITY - min(base_sw, HALF_CAPACITY));
    atomicStore(&args[ARGS_SOFTWARE + 3u], software);
    atomicStore(&args[ARGS_SOFTWARE], min(software, 65535u));
    atomicStore(&args[ARGS_SOFTWARE + 1u], max((software + 65534u) / 65535u, 1u));
    // Le liste post (solo nella passata 1) hanno già x dagli atomicMax.
}
