//! Facet: i cluster dei materiali Masked a grafo, raggruppati per materiale
//! dopo il culling di ogni passata.
//!
//! La maschera di un grafo è codice suo: il raster comune (hardware e
//! software) salta questi cluster e ogni gruppo si disegna con la pipeline
//! del suo grafo (`graph_raster_vertex` in `facet/graph.rs`), sempre nel
//! raster hardware. Qui si contano i cluster per gruppo (`bin_count`), si
//! calcolano gli argomenti dei draw e dove comincia ogni gruppo (`bin_offsets`),
//! poi si scrivono gli indici dei cluster nella lista dei visibili (`bin_scatter`).
//! Il gruppo di un cluster è `raster_bin` del materiale della sua istanza
//! (0 = nessuno).

struct Instance {
    world_from_local: mat4x4<f32>,
    local_from_world: mat4x4<f32>,
    mesh: u32,
    material: u32,
    draw_distance: f32,
    flags: u32,
}

/// `AlphaMaterial` in `facet.wesl`.
struct AlphaMaterial {
    uv_x: vec2<f32>,
    uv_y: vec2<f32>,
    uv_offset: vec2<f32>,
    cutoff: f32,
    base_alpha: f32,
    texture: u32,
    raster_bin: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(1) var<storage, read> visible: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> instances: array<Instance>;
/// Argomenti di questa passata (dopo `finish`) e di quella prima (zeri nella 1).
@group(0) @binding(16) var<storage, read> args: array<u32>;
@group(0) @binding(20) var<storage, read> first_args: array<u32>;
/// Per gruppo: argomenti del draw (4 parole), poi gli inizi in `binned`, poi
/// i cursori della scrittura, poi i cluster che non ci stavano.
@group(0) @binding(33) var<storage, read_write> bins: array<atomic<u32>>;
@group(0) @binding(34) var<storage, read_write> binned: array<u32>;
@group(1) @binding(30) var<storage, read> alpha_materials: array<AlphaMaterial>;

// Come in `facet.wesl` e `render.rs`.
const VISIBLE_CAPACITY: u32 = 2097152u;
const ARGS_DRAW: u32 = 132u;
const ARGS_SOFTWARE: u32 = 140u;
const RASTER_VERTICES: u32 = 384u;
const MAX_BINS: u32 = 64u;
const BIN_OFFSETS: u32 = 256u;
const BIN_CURSORS: u32 = 320u;
const BIN_OVERFLOW: u32 = 384u;
const BINNED_CAPACITY: u32 = 1048576u;
/// Thread delle dispatch `bin_count` e `bin_scatter` (256 workgroup da 64): ognuno
/// prende un cluster ogni `THREADS`.
const THREADS: u32 = 16384u;

/// Il cluster `t` di questa passata: prima quelli del raster software (dal
/// fondo della lista), poi quelli dell'hardware (dalla cima).
fn cluster(t: u32, software: u32) -> u32 {
    if t < software {
        return first_args[ARGS_SOFTWARE + 3u] + t;
    }
    return VISIBLE_CAPACITY - 1u - (first_args[ARGS_DRAW + 1u] + t - software);
}

fn bin_of(index: u32) -> u32 {
    return alpha_materials[instances[visible[index].x].material].raster_bin;
}

@compute @workgroup_size(64, 1, 1)
fn bin_count(@builtin(global_invocation_id) id: vec3<u32>) {
    let software = args[ARGS_SOFTWARE + 3u];
    let total = software + args[ARGS_DRAW + 1u];
    for (var t = id.x; t < total; t += THREADS) {
        let bin = bin_of(cluster(t, software));
        if bin != 0u && bin < MAX_BINS {
            atomicAdd(&bins[bin * 4u + 1u], 1u);
        }
    }
}

@compute @workgroup_size(1, 1, 1)
fn bin_offsets() {
    var next = 0u;
    for (var bin = 1u; bin < MAX_BINS; bin++) {
        let wanted = atomicLoad(&bins[bin * 4u + 1u]);
        let count = min(wanted, BINNED_CAPACITY - next);
        if count < wanted {
            atomicAdd(&bins[BIN_OVERFLOW], wanted - count);
        }
        atomicStore(&bins[bin * 4u], RASTER_VERTICES);
        atomicStore(&bins[bin * 4u + 1u], count);
        atomicStore(&bins[BIN_OFFSETS + bin], next);
        atomicStore(&bins[BIN_CURSORS + bin], next);
        next += count;
    }
}

@compute @workgroup_size(64, 1, 1)
fn bin_scatter(@builtin(global_invocation_id) id: vec3<u32>) {
    let software = args[ARGS_SOFTWARE + 3u];
    let total = software + args[ARGS_DRAW + 1u];
    for (var t = id.x; t < total; t += THREADS) {
        let index = cluster(t, software);
        let bin = bin_of(index);
        if bin != 0u && bin < MAX_BINS {
            let at = atomicAdd(&bins[BIN_CURSORS + bin], 1u);
            if at < atomicLoad(&bins[BIN_OFFSETS + bin]) + atomicLoad(&bins[bin * 4u + 1u]) {
                binned[at] = index;
            }
        }
    }
}
