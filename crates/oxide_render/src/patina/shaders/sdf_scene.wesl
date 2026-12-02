// Scena a distance field di Patina: mesh SDF a brick (group 1), global SDF a
// clipmap (group 2), cull grid per vista (group 3). Cap. 05 §3 e §5 della specifica.

// ---- Mesh SDF (group 1) ----------------------------------------------------

struct SdfAsset {
    // xyz: angolo minimo del volume (spazio mesh); w: lato del voxel.
    volume_min_voxel: vec4<f32>,
    // xyz: brick per asse; w: primo elemento in `indirection`.
    bricks_offset: vec4<u32>,
    // x: banda (distanza massima rappresentata).
    misc: vec4<f32>,
};

struct SdfObject {
    world_to_volume: mat4x4<f32>,
    volume_to_world: mat4x4<f32>,
    // xyz: centro della sfera che contiene il volume (mondo); w: raggio.
    sphere: vec4<f32>,
    // x: indice dell'asset.
    info: vec4<u32>,
    // x: scala minima mondo/volume (converte le distanze); y: massima.
    scale: vec4<f32>,
};

const NO_BRICK: u32 = 0xFFFFFFFFu;
const BRICK_UNIQUE: f32 = 7.0;
// Dimensioni dell'atlas in brick: devono coincidere con `sdf_gpu.rs`.
const ATLAS_BRICKS: vec3<u32> = vec3<u32>(64u, 64u, 32u);

@group(1) @binding(0) var sdf_atlas: texture_3d<f32>;
@group(1) @binding(1) var sdf_sampler: sampler;
@group(1) @binding(2) var<storage, read> sdf_assets: array<SdfAsset>;
@group(1) @binding(3) var<storage, read> sdf_indirection: array<u32>;
@group(1) @binding(4) var<storage, read> sdf_objects: array<SdfObject>;

// Distanza nel volume di un asset (unità della mesh), con la banda come massimo.
fn sample_mesh_sdf(asset_index: u32, p_volume: vec3<f32>) -> f32 {
    let asset = sdf_assets[asset_index];
    let band = asset.misc.x;
    let bricks = asset.bricks_offset.xyz;
    let u = (p_volume - asset.volume_min_voxel.xyz) / asset.volume_min_voxel.w;
    let max_u = vec3<f32>(bricks) * BRICK_UNIQUE;
    if any(u < vec3(0.0)) || any(u > max_u) {
        return band;
    }
    let brick = min(vec3<u32>(u / BRICK_UNIQUE), bricks - 1u);
    let linear = (brick.z * bricks.y + brick.y) * bricks.x + brick.x;
    let slot = sdf_indirection[asset.bricks_offset.w + linear];
    if slot == NO_BRICK {
        return band;
    }
    let local = clamp(u - vec3<f32>(brick) * BRICK_UNIQUE, vec3(0.0), vec3(BRICK_UNIQUE));
    let atlas_brick = vec3<u32>(
        slot % ATLAS_BRICKS.x,
        (slot / ATLAS_BRICKS.x) % ATLAS_BRICKS.y,
        slot / (ATLAS_BRICKS.x * ATLAS_BRICKS.y),
    );
    let texel = vec3<f32>(atlas_brick * 8u) + local + 0.5;
    let encoded = textureSampleLevel(sdf_atlas, sdf_sampler, texel / vec3<f32>(ATLAS_BRICKS * 8u), 0.0).r;
    return (encoded - 0.5) * 2.0 * band;
}

// Box del volume di un asset, nello spazio della mesh.
fn asset_box_min(asset_index: u32) -> vec3<f32> {
    return sdf_assets[asset_index].volume_min_voxel.xyz;
}

fn asset_box_max(asset_index: u32) -> vec3<f32> {
    let asset = sdf_assets[asset_index];
    return asset.volume_min_voxel.xyz + vec3<f32>(asset.bricks_offset.xyz) * BRICK_UNIQUE * asset.volume_min_voxel.w;
}

// Distanza con segno approssimata (mondo) da un oggetto; fuori dal volume, la
// distanza dal box (un limite inferiore).
fn object_distance(object_index: u32, p_world: vec3<f32>) -> f32 {
    let object = sdf_objects[object_index];
    let asset_index = object.info.x;
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    let box_min = asset_box_min(asset_index);
    let box_max = asset_box_max(asset_index);
    let outside = max(max(box_min - p, p - box_max), vec3(0.0));
    let box_distance = length(outside);
    if box_distance > 0.0 {
        return max(box_distance, sdf_assets[asset_index].misc.x) * object.scale.x;
    }
    return sample_mesh_sdf(asset_index, p) * object.scale.x;
}

struct MeshSdfHit {
    hit: bool,
    t: f32,
    normal: vec3<f32>,
    steps: u32,
    object: u32,
};

// Intersezione raggio–box (slab), nello spazio del volume.
fn ray_box(origin: vec3<f32>, inv_dir: vec3<f32>, box_min: vec3<f32>, box_max: vec3<f32>) -> vec2<f32> {
    let t0 = (box_min - origin) * inv_dir;
    let t1 = (box_max - origin) * inv_dir;
    let near = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), min(t0.z, t1.z));
    let far = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    return vec2(max(near, 0.0), far);
}

// Sphere tracing di un oggetto (§5.3): al massimo 64 passi, esaurire i passi
// conta come colpo. `t` è nello spazio del mondo.
fn trace_mesh_sdf(object_index: u32, origin_world: vec3<f32>, dir_world: vec3<f32>, t_max: f32) -> MeshSdfHit {
    var result = MeshSdfHit(false, t_max, vec3(0.0), 0u, object_index);
    let object = sdf_objects[object_index];
    let asset_index = object.info.x;
    let o = (object.world_to_volume * vec4(origin_world, 1.0)).xyz;
    let d_unscaled = (object.world_to_volume * vec4(dir_world, 0.0)).xyz;
    let volume_per_world = length(d_unscaled);
    let d = d_unscaled / volume_per_world;
    let box_min = asset_box_min(asset_index);
    let box_max = asset_box_max(asset_index);
    let span = ray_box(o, 1.0 / d, box_min, box_max);
    let t_limit = min(span.y, t_max * volume_per_world);
    if span.x >= t_limit {
        return result;
    }
    let voxel = sdf_assets[asset_index].volume_min_voxel.w;
    let bias = 0.25 * voxel;
    var t = span.x;
    for (var step = 0u; step < 64u; step++) {
        let p = o + d * t;
        let distance = sample_mesh_sdf(asset_index, p);
        result.steps = step + 1u;
        if distance < bias {
            result.hit = true;
            break;
        }
        t += max(distance, voxel * (1.0 / 16.0));
        if t >= t_limit {
            return result;
        }
    }
    // Esaurire i passi conta come colpo (R05-06).
    result.hit = true;
    let p = o + d * min(t, t_limit);
    let e = 0.5 * voxel;
    let g = vec3(
        sample_mesh_sdf(asset_index, p + vec3(e, 0.0, 0.0)) - sample_mesh_sdf(asset_index, p - vec3(e, 0.0, 0.0)),
        sample_mesh_sdf(asset_index, p + vec3(0.0, e, 0.0)) - sample_mesh_sdf(asset_index, p - vec3(0.0, e, 0.0)),
        sample_mesh_sdf(asset_index, p + vec3(0.0, 0.0, e)) - sample_mesh_sdf(asset_index, p - vec3(0.0, 0.0, e)),
    );
    // Normale nel mondo: trasposta di world_to_volume (scala non uniforme).
    let n = (transpose(object.world_to_volume) * vec4(g, 0.0)).xyz;
    result.normal = select(-dir_world, normalize(n), length(n) > 1e-6);
    result.t = min(t, t_limit) / volume_per_world;
    return result;
}

// ---- Global SDF (group 2) --------------------------------------------------

struct GlobalSdfInfo {
    // xyz: centro della clipmap; w: half-extent.
    clipmaps: array<vec4<f32>, 4>,
    // x: risoluzione per lato; y: numero di clipmap valide.
    params: vec4<f32>,
};

@group(2) @binding(0) var global_sdf: texture_3d<f32>;
@group(2) @binding(1) var global_sampler: sampler;
@group(2) @binding(2) var<uniform> global_info: GlobalSdfInfo;

fn global_voxel_size(clipmap: u32) -> f32 {
    return 2.0 * global_info.clipmaps[clipmap].w / global_info.params.x;
}

// Coordinate della clipmap (0..1), o valori fuori da [0, 1] se il punto è fuori.
fn global_uvw(clipmap: u32, p: vec3<f32>) -> vec3<f32> {
    let c = global_info.clipmaps[clipmap];
    return (p - c.xyz) / (2.0 * c.w) + 0.5;
}

// Le clipmap stanno una sopra l'altra lungo Z nella stessa texture.
fn sample_global_sdf(clipmap: u32, uvw: vec3<f32>) -> f32 {
    let res = global_info.params.x;
    let count = 4.0;
    let z = clamp(uvw.z * res, 0.5, res - 0.5);
    let atlas = vec3(uvw.xy, (z + f32(clipmap) * res) / (res * count));
    return textureSampleLevel(global_sdf, global_sampler, atlas, 0.0).r;
}

struct GlobalSdfHit {
    hit: bool,
    t: f32,
    normal: vec3<f32>,
    steps: u32,
    clipmap: u32,
};

// §5.5: dalla clipmap più fine che contiene il punto (con un voxel di margine)
// alla più grossolana; al massimo 256 passi per clipmap.
fn trace_global_sdf(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32) -> GlobalSdfHit {
    var result = GlobalSdfHit(false, t_max, vec3(0.0), 0u, 0u);
    let count = u32(global_info.params.y);
    var t = t_min;
    for (var clipmap = 0u; clipmap < count; clipmap++) {
        let voxel = global_voxel_size(clipmap);
        let margin = voxel / (2.0 * global_info.clipmaps[clipmap].w);
        for (var step = 0u; step < 256u; step++) {
            let p = origin + dir * t;
            let uvw = global_uvw(clipmap, p);
            if any(uvw < vec3(margin)) || any(uvw > vec3(1.0 - margin)) {
                break;
            }
            let distance = sample_global_sdf(clipmap, uvw);
            result.steps += 1u;
            if distance < 0.5 * voxel {
                result.hit = true;
                result.t = t;
                result.clipmap = clipmap;
                let e = 0.5 / global_info.params.x;
                let g = vec3(
                    sample_global_sdf(clipmap, uvw + vec3(e, 0.0, 0.0)) - sample_global_sdf(clipmap, uvw - vec3(e, 0.0, 0.0)),
                    sample_global_sdf(clipmap, uvw + vec3(0.0, e, 0.0)) - sample_global_sdf(clipmap, uvw - vec3(0.0, e, 0.0)),
                    sample_global_sdf(clipmap, uvw + vec3(0.0, 0.0, e)) - sample_global_sdf(clipmap, uvw - vec3(0.0, 0.0, e)),
                );
                result.normal = select(-dir, normalize(g), length(g) > 1e-3 * voxel);
                return result;
            }
            t += max(distance, 0.25 * voxel);
            if t >= t_max {
                return result;
            }
        }
    }
    return result;
}

// ---- Cull grid per vista (group 3) -----------------------------------------

struct CullGridInfo {
    // x, y: tile per asse; z: slice; w: lato della tile in pixel.
    size: vec4<u32>,
};

@group(3) @binding(0) var<uniform> cull_info: CullGridInfo;
// Per cella: (primo elemento in `cull_objects`, numero di oggetti).
@group(3) @binding(1) var<storage, read> cull_cells: array<vec2<u32>>;
@group(3) @binding(2) var<storage, read> cull_objects: array<u32>;

// Slice logaritmica di una profondità di vista in metri: `floor(log2(depth + 1) * 4)`
// (la formula della specifica, `log2(depth_cm * 0.01 + 1) * 4`, in metri).
fn cull_slice(depth: f32) -> u32 {
    return min(u32(max(log2(depth + 1.0) * 4.0, 0.0)), cull_info.size.z - 1u);
}

fn cull_cell(pixel: vec2<u32>, slice: u32) -> vec2<u32> {
    let tile = min(pixel / cull_info.size.w, cull_info.size.xy - 1u);
    let index = (slice * cull_info.size.y + tile.y) * cull_info.size.x + tile.x;
    return cull_cells[index];
}
