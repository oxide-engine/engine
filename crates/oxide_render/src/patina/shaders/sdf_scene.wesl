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
    // 96 passi con un passo minimo di un quarto di voxel: con i voxel da 10 cm
    // dei pezzi, i raggi radenti (una parete vista lungo il corridoio) a 1/16
    // di voxel finivano i passi a pochi cm dall'origine e l'esaurimento,
    // che conta come colpo, metteva un hit fantasma davanti alla superficie.
    // Un quarto di voxel non salta la superficie: dentro la banda la distanza
    // è negativa e il colpo si vede al passo dopo.
    for (var step = 0u; step < 96u; step++) {
        let p = o + d * t;
        let distance = sample_mesh_sdf(asset_index, p);
        result.steps = step + 1u;
        // Espansione della superficie che cresce con la distanza dall'origine
        // (R05-06): un raggio che parte da una superficie non la colpisce subito.
        let expand = bias * saturate(t / (2.0 * bias));
        if distance < expand {
            result.hit = true;
            break;
        }
        t += max(distance, voxel * 0.25);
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
    // Mesh aperte o con i triangoli girati hanno il segno del distance field
    // sbagliato: la normale va sempre verso l'origine del raggio, altrimenti
    // nessuna card guarda il punto e il campione della cache si scarta.
    if dot(result.normal, dir_world) > 0.0 {
        result.normal = -result.normal;
    }
    result.t = min(t, t_limit) / volume_per_world;
    return result;
}

// ---- Surface cache (group 1, binding 5..9) ----------------------------------

struct Card {
    // xyz: centro (spazio della mesh); w: direzione 0..5.
    center_direction: vec4<f32>,
    extent: vec4<f32>,
    // Rettangolo dell'atlas: x, y, w, h; h = 0 se non catturata.
    atlas: vec4<u32>,
};

@group(1) @binding(5) var<storage, read> cards: array<Card>;
@group(1) @binding(6) var cache_albedo: texture_2d<f32>;
@group(1) @binding(7) var cache_normal: texture_2d<f32>;
@group(1) @binding(8) var cache_emissive: texture_2d<f32>;
@group(1) @binding(9) var cache_depth: texture_2d<f32>;
// Luce della surface cache (cap. 04), pre-esposta. Nelle passate che scrivono
// un atlas di luce, quel binding è un segnaposto.
@group(1) @binding(10) var cache_direct: texture_2d<f32>;
@group(1) @binding(11) var cache_indirect: texture_2d<u32>;
@group(1) @binding(12) var cache_final: texture_2d<f32>;

// ---- rgb9e5 (luce indiretta in un u32) ----------------------------------------

fn rgb9e5_to_vec3(v: u32) -> vec3<f32> {
    let exponent = i32(extractBits(v, 27u, 5u)) - 15 - 9;
    let scale = exp2(f32(exponent));
    return vec3(f32(extractBits(v, 0u, 9u)), f32(extractBits(v, 9u, 9u)), f32(extractBits(v, 18u, 9u))) * scale;
}

fn vec3_to_rgb9e5(rgb_in: vec3<f32>) -> u32 {
    let max_value = 65408.0;
    let rgb = clamp(rgb_in, vec3(0.0), vec3(max_value));
    let max_channel = max(max(rgb.r, rgb.g), rgb.b);
    var exp_shared = max(-15 - 1, i32(floor(log2(max(max_channel, 1e-30))))) + 1 + 15;
    var scale = exp2(f32(exp_shared - 15 - 9));
    let max_mantissa = u32(floor(max_channel / scale + 0.5));
    if max_mantissa == 512u {
        scale *= 2.0;
        exp_shared += 1;
    }
    let m = vec3<u32>(floor(rgb / scale + 0.5));
    return (u32(max(exp_shared, 0)) << 27u) | (m.b << 18u) | (m.g << 9u) | m.r;
}

// Assi di una card nello spazio della mesh: y è Z (o Y per le card lungo Z),
// z la normale uscente, x = y × z (come `cards::direction_axes`).
fn card_axes(direction: u32) -> mat3x3<f32> {
    let axis = direction / 2u;
    let sign = select(-1.0, 1.0, (direction & 1u) == 1u);
    var z = vec3(0.0);
    z[axis] = sign;
    let y = select(vec3(0.0, 0.0, 1.0), vec3(0.0, 1.0, 0.0), axis == 2u);
    return mat3x3(cross(y, z), y, z);
}

struct CacheSample {
    albedo: vec3<f32>,
    emissive: vec3<f32>,
    // Luce finale, diretta e indiretta (pre-esposte).
    lighting: vec3<f32>,
    direct: vec3<f32>,
    indirect: vec3<f32>,
    // Normale dalla cache, nel mondo.
    normal: vec3<f32>,
    depth: f32,
    weight: f32,
    // Indice della card con il peso maggiore (per i visualizer).
    best_card: u32,
};

// Campionamento della surface cache a un hit (cap. 03 §8, R03-21/22): card
// scelte con la normale, pesi bilineari per la coerenza di profondità.
// `bias` in metri.
fn sample_surface_cache(object_index: u32, p_world: vec3<f32>, n_world: vec3<f32>, min_bias: f32) -> CacheSample {
    var result = CacheSample(vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), 0.0, 0.0, 0xFFFFFFFFu);
    let object = sdf_objects[object_index];
    // Gli hit delle mesh SDF stanno entro circa un voxel dalla superficie: il bias
    // non può essere più piccolo (le mesh grandi hanno voxel grandi). Nello
    // spazio della mesh, come le card.
    let voxel = sdf_assets[object.info.x].volume_min_voxel.w;
    let bias = max(min_bias / max(object.scale.x, 1e-6), voxel);
    let first = object.info.y;
    let count = object.info.z;
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    // Le normali vanno nello spazio della mesh con la trasposta di volume_to_world.
    let n = normalize((transpose(object.volume_to_world) * vec4(n_world, 0.0)).xyz);
    var best = 0.0;
    for (var i = 0u; i < count; i++) {
        let card = cards[first + i];
        if card.atlas.w == 0u {
            continue;
        }
        let axes = card_axes(u32(card.center_direction.w));
        let facing = dot(n, axes[2]);
        if facing <= 0.0 {
            continue;
        }
        let axis_weight = facing * facing;
        let q = p - card.center_direction.xyz;
        let local = vec3(dot(q, axes[0]), dot(q, axes[1]), dot(q, axes[2]));
        let extent = card.extent.xyz;
        if any(abs(local) > extent + vec3(0.5 * bias)) {
            continue;
        }
        let uv = clamp(vec2(local.x / extent.x * 0.5 + 0.5, 0.5 - local.y / extent.y * 0.5), vec2(0.0), vec2(1.0));
        let size = vec2<f32>(card.atlas.zw);
        // Coordinate nel rettangolo, senza uscire dalla card (R03-22).
        let coord = clamp(uv * size, vec2(0.5), size - 0.5 - 1.0 / 512.0) - 0.5;
        let base = vec2<i32>(floor(coord));
        let f = coord - floor(coord);
        let hit_depth = 0.5 - 0.5 * local.z / extent.z;
        let threshold = bias / (2.0 * extent.z);
        let falloff = 0.25 * threshold;
        var albedo = vec3(0.0);
        var emissive = vec3(0.0);
        var lighting = vec3(0.0);
        var direct = vec3(0.0);
        var indirect = vec3(0.0);
        var normal = vec2(0.0);
        var depth = 0.0;
        var texel_weight = 0.0;
        for (var k = 0u; k < 4u; k++) {
            let o = vec2<i32>(i32(k & 1u), i32(k >> 1u));
            let t = vec2<i32>(card.atlas.xy) + clamp(base + o, vec2(0), vec2<i32>(card.atlas.zw) - 1);
            let bilinear = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
            let d = textureLoad(cache_depth, t, 0).r;
            var visibility = 0.0;
            if d < 1.0 {
                visibility = 1.0 - saturate((abs(hit_depth - d) - threshold) / max(falloff, 1e-5));
            }
            let w = bilinear * visibility;
            if w > 0.0 {
                let a = textureLoad(cache_albedo, t, 0).rgb;
                albedo += a * a * w;
                emissive += textureLoad(cache_emissive, t, 0).rgb * w;
                lighting += textureLoad(cache_final, t, 0).rgb * w;
                direct += textureLoad(cache_direct, t, 0).rgb * w;
                indirect += rgb9e5_to_vec3(textureLoad(cache_indirect, t, 0).r) * w;
                normal += (textureLoad(cache_normal, t, 0).xy * 2.0 - 1.0) * w;
                depth += d * w;
                texel_weight += w;
            }
        }
        if texel_weight <= 0.0 {
            continue;
        }
        let card_weight = axis_weight * texel_weight;
        let inv = 1.0 / texel_weight;
        let nxy = normal * inv;
        let n_card = vec3(nxy, sqrt(max(1.0 - dot(nxy, nxy), 0.0001)));
        let n_local = axes[0] * n_card.x + axes[1] * n_card.y + axes[2] * n_card.z;
        result.albedo += albedo * inv * card_weight;
        result.emissive += emissive * inv * card_weight;
        result.lighting += lighting * inv * card_weight;
        result.direct += direct * inv * card_weight;
        result.indirect += indirect * inv * card_weight;
        result.normal += normalize((object.volume_to_world * vec4(n_local, 0.0)).xyz) * card_weight;
        result.depth += depth * inv * card_weight;
        result.weight += card_weight;
        if card_weight > best {
            best = card_weight;
            result.best_card = first + i;
        }
    }
    if result.weight > 0.0 {
        let inv = 1.0 / result.weight;
        result.albedo *= inv;
        result.emissive *= inv;
        result.lighting *= inv;
        result.direct *= inv;
        result.indirect *= inv;
        result.normal = normalize(result.normal);
        result.depth *= inv;
    }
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
// Griglia di oggetti di ogni clipmap (16³ celle): (primo, numero) e indici.
@group(2) @binding(3) var<storage, read> global_grid_cells: array<u32>;
@group(2) @binding(4) var<storage, read> global_grid_objects: array<u32>;

const GLOBAL_GRID_CELLS: u32 = 16u;
// Oggetti guardati per cella: con le mesh divise in pezzi le celle di Sponza ne
// hanno ben più di 24, e metà degli hit tornava nera.
const GLOBAL_GRID_OBJECTS: u32 = 128u;

// Radianza della surface cache a un hit del global SDF (cap. 05 §5.5): gli
// oggetti della cella della clipmap vicini al punto (entro due voxel) si
// campionano e si mediano per peso. `w` = peso totale (0 = nessun campione).
fn shade_global_hit(clipmap: u32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let uvw = global_uvw(clipmap, p);
    if any(uvw < vec3(0.0)) || any(uvw >= vec3(1.0)) {
        return vec4(0.0);
    }
    let cell = min(vec3<u32>(uvw * f32(GLOBAL_GRID_CELLS)), vec3(GLOBAL_GRID_CELLS - 1u));
    let index = clipmap * GLOBAL_GRID_CELLS * GLOBAL_GRID_CELLS * GLOBAL_GRID_CELLS
        + (cell.z * GLOBAL_GRID_CELLS + cell.y) * GLOBAL_GRID_CELLS + cell.x;
    let first = global_grid_cells[index * 2u];
    let count = min(global_grid_cells[index * 2u + 1u], GLOBAL_GRID_OBJECTS);
    let voxel = global_voxel_size(clipmap);
    var radiance = vec3(0.0);
    var weight = 0.0;
    for (var i = 0u; i < count; i++) {
        let object = global_grid_objects[first + i];
        // Prima il test economico: quasi tutti gli oggetti della cella sono lontani.
        let sphere = sdf_objects[object].sphere;
        let offset = p - sphere.xyz;
        let reach = sphere.w + 2.0 * voxel;
        if dot(offset, offset) > reach * reach || object_distance(object, p) > 2.0 * voxel {
            continue;
        }
        let s = sample_surface_cache(object, p, n, voxel);
        if s.weight > 0.0 {
            radiance += s.lighting * s.weight;
            weight += s.weight;
            // Un campione pieno basta: gli altri oggetti sono la stessa superficie.
            if weight > 0.75 {
                break;
            }
        }
    }
    if weight > 0.0 {
        radiance /= weight;
    }
    return vec4(radiance, weight);
}

// Radianza della surface cache a un hit di una mesh SDF; `w` = peso (0 = niente).
// Se l'oggetto colpito non ha un campione valido si cercano i vicini: due fogli
// più vicini di un voxel (le pareti doppie di Sponza) si coprono a vicenda.
fn shade_mesh_hit(object: u32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let s = sample_surface_cache(object, p, n, 0.2);
    if s.weight > 0.0 {
        return vec4(s.lighting, s.weight);
    }
    for (var clipmap = 0u; clipmap < u32(global_info.params.y); clipmap++) {
        let uvw = global_uvw(clipmap, p);
        if all(uvw > vec3(0.0)) && all(uvw < vec3(1.0)) {
            return shade_global_hit(clipmap, p, n);
        }
    }
    return vec4(0.0);
}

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
                if dot(result.normal, dir) > 0.0 {
                    result.normal = -result.normal;
                }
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
