// Patina distance field scene: brick SDF meshes (group 1), clipmap global SDF
// (group 2), cull grid per view (group 3). Ch. 05 §3 and §5 of the specification.

// ---- SDF meshes (group 1) --------------------------------------------------

struct SdfAsset {
    // xyz: minimum corner of the volume (mesh space); w: voxel side.
    volume_min_voxel: vec4<f32>,
    // xyz: bricks per axis; w: first element in `indirection`.
    bricks_offset: vec4<u32>,
    // x: band (maximum represented distance); yzw: maximum corner of the box of the mesh.
    misc: vec4<f32>,
};

struct SdfObject {
    world_to_volume: mat4x4<f32>,
    volume_to_world: mat4x4<f32>,
    // xyz: centre of the sphere that contains the volume (world); w: radius.
    sphere: vec4<f32>,
    // x: index of the asset; y: first card; z: cards; w: 1 for the crown of a tree (see
    // `object_open`), and the coarse cards (see `coarse_cards`).
    info: vec4<u32>,
    // x: minimum world/volume scale (converts the distances); y: maximum; z: how far from
    // the centre of the sphere its coarse cards go.
    scale: vec4<f32>,
};

const NO_BRICK: u32 = 0xFFFFFFFFu;
const BRICK_UNIQUE: f32 = 7.0;
// The wide field (`MeshSdf::wide` in `mesh_sdf.rs`): samples along a brick, and steps in a voxel
// from as many voxels as the band has, behind the surface. Its bytes come after the bricks of the
// asset in `sdf_indirection`.
const WIDE_PER_BRICK: u32 = 2u;
const WIDE_STEPS: f32 = 7.0;
const BAND_VOXELS: f32 = 4.0;
// Bricks of a layer of the atlas: they must match `sdf_gpu.rs`. How many layers it has
// depends on the quality.
const ATLAS_BRICKS: vec2<u32> = vec2<u32>(64u, 64u);

@group(1) @binding(0) var sdf_atlas: texture_3d<f32>;
@group(1) @binding(1) var sdf_sampler: sampler;
@group(1) @binding(2) var<storage, read> sdf_assets: array<SdfAsset>;
@group(1) @binding(3) var<storage, read> sdf_indirection: array<u32>;
@group(1) @binding(4) var<storage, read> sdf_objects: array<SdfObject>;

// Distance in the volume of an asset (mesh units), with the band as maximum.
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
    let encoded = textureSampleLevel(sdf_atlas, sdf_sampler, texel / vec3<f32>(textureDimensions(sdf_atlas)), 0.0).r;
    return (encoded - 0.5) * 2.0 * band;
}

// Box of the volume of an asset, in mesh space.
fn asset_box_min(asset_index: u32) -> vec3<f32> {
    return sdf_assets[asset_index].volume_min_voxel.xyz;
}

fn asset_box_max(asset_index: u32) -> vec3<f32> {
    let asset = sdf_assets[asset_index];
    return asset.volume_min_voxel.xyz + vec3<f32>(asset.bricks_offset.xyz) * BRICK_UNIQUE * asset.volume_min_voxel.w;
}

// How far (world) the box of the surface of an object is from `p`, in its volume; 0 inside.
//
// The distances of the volume are in the space of the mesh: with a different scale on each axis
// only the smallest is safe. The box can be measured along the axes of the world. Without it a
// cube made into a roof of 14 by 14 by 0.3 metres was half a metre from everything, and took the
// sun from the whole level (#245). The volume is a band larger than the box, and on the high side
// up to seven empty voxels more: with those the ground was as far as its band where it was more
// than a metre away.
fn box_distance(object_index: u32, asset_index: u32, p: vec3<f32>) -> f32 {
    let asset = sdf_assets[asset_index];
    let low = asset.volume_min_voxel.xyz + asset.misc.x;
    let beyond = p - clamp(p, low, max(low, asset.misc.yzw));
    return length((sdf_objects[object_index].volume_to_world * vec4(beyond, 0.0)).xyz);
}

// Approximate signed distance (world) from an object, never more than the true one.
fn object_distance(object_index: u32, p_world: vec3<f32>) -> f32 {
    let object = sdf_objects[object_index];
    let asset_index = object.info.x;
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    let of_box = box_distance(object_index, asset_index, p);
    if any(p < asset_box_min(asset_index)) || any(p > asset_box_max(asset_index)) {
        return max(of_box, sdf_assets[asset_index].misc.x * object.scale.x);
    }
    let distance = sample_mesh_sdf(asset_index, p) * object.scale.x;
    return select(distance, max(distance, of_box), of_box > 0.0);
}

// The distance in the volume of an asset from a sample every half brick, with no band: up to 32
// voxels away. Between the samples it can say a few centimetres more than it is, never less.
fn sample_wide_sdf(asset_index: u32, p_volume: vec3<f32>) -> f32 {
    let asset = sdf_assets[asset_index];
    let bricks = asset.bricks_offset.xyz;
    let samples = bricks * WIDE_PER_BRICK + 1u;
    let first = asset.bricks_offset.w + bricks.x * bricks.y * bricks.z;
    let voxel = asset.volume_min_voxel.w;
    let u = (p_volume - asset.volume_min_voxel.xyz) / (BRICK_UNIQUE / f32(WIDE_PER_BRICK) * voxel);
    let base = min(vec3<u32>(max(u, vec3(0.0))), samples - 2u);
    let f = clamp(u - vec3<f32>(base), vec3(0.0), vec3(1.0));
    var sum = 0.0;
    for (var corner = 0u; corner < 8u; corner++) {
        let o = vec3(corner & 1u, (corner >> 1u) & 1u, corner >> 2u);
        let at = base + o;
        let index = (at.z * samples.y + at.y) * samples.x + at.x;
        let value = (sdf_indirection[first + index / 4u] >> (8u * (index % 4u))) & 0xFFu;
        let weight = select(1.0 - f, f, o == vec3(1u));
        sum += weight.x * weight.y * weight.z * f32(value);
    }
    return (sum / WIDE_STEPS - BAND_VOXELS) * voxel;
}

// The distance of an object (world) beyond its band too, or `most` when it is more than that.
// `object_distance` never says more than the band in the volume of the object: 40 cm for a piece
// of ground, where a ray of the far clipmaps stops at 50 cm or a metre from a surface. A hillside
// in chunks was a pile of closed boxes there, and of a road and the ground under it nobody could
// say which is closer. Outside the volume it is the distance from the box of the surface, or what
// the nearest point of the volume says: over the low end of a slope its box is near, and it is not.
// The surface is at least a band behind that point along every axis, so going away from it by `out`
// the square of the distance grows by `out * (out + 2 * band)`, or more.
fn wide_distance(object_index: u32, p_world: vec3<f32>, most: f32) -> f32 {
    let object = sdf_objects[object_index];
    let asset = object.info.x;
    let band = sdf_assets[asset].misc.x;
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    let box_min = asset_box_min(asset);
    let box_max = asset_box_max(asset);
    let of_box = box_distance(object_index, asset, p);
    if of_box >= most {
        return most;
    }
    let inside = clamp(p, box_min, box_max);
    let out = distance(p, inside);
    let near = sample_mesh_sdf(asset, inside);
    if out == 0.0 && near < 0.98 * band {
        let distance = near * object.scale.x;
        return min(select(distance, max(distance, of_box), of_box > 0.0), most);
    }
    let wide = max(sample_wide_sdf(asset, inside), 0.98 * band);
    return min(max(sqrt(wide * wide + out * (out + 2.0 * band)) * object.scale.x, of_box), most);
}

struct MeshSdfHit {
    hit: bool,
    t: f32,
    normal: vec3<f32>,
    steps: u32,
    object: u32,
};

// Ray–box intersection (slab), in volume space.
fn ray_box(origin: vec3<f32>, inv_dir: vec3<f32>, box_min: vec3<f32>, box_max: vec3<f32>) -> vec2<f32> {
    let t0 = (box_min - origin) * inv_dir;
    let t1 = (box_max - origin) * inv_dir;
    let near = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), min(t0.z, t1.z));
    let far = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    return vec2(max(near, 0.0), far);
}

// Sphere tracing of an object (§5.3): at most 64 steps, running out of steps
// counts as a hit. `t` is in world space.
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
    // 96 steps with a minimum step of a quarter of a voxel: with the 10 cm voxels
    // of the chunks, grazing rays (a wall seen along the corridor) at 1/16
    // of a voxel ran out of steps a few cm from the origin and the exhaustion,
    // which counts as a hit, put a ghost hit in front of the surface.
    // A quarter of a voxel does not skip the surface: inside the band the distance
    // is negative and the hit is seen at the next step.
    for (var step = 0u; step < 96u; step++) {
        let p = o + d * t;
        let distance = sample_mesh_sdf(asset_index, p);
        result.steps = step + 1u;
        // Surface expansion that grows with the distance from the origin
        // (R05-06): a ray starting from a surface does not hit it right away.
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
    // Running out of steps counts as a hit (R05-06).
    result.hit = true;
    let p = o + d * min(t, t_limit);
    let e = 0.5 * voxel;
    let g = vec3(
        sample_mesh_sdf(asset_index, p + vec3(e, 0.0, 0.0)) - sample_mesh_sdf(asset_index, p - vec3(e, 0.0, 0.0)),
        sample_mesh_sdf(asset_index, p + vec3(0.0, e, 0.0)) - sample_mesh_sdf(asset_index, p - vec3(0.0, e, 0.0)),
        sample_mesh_sdf(asset_index, p + vec3(0.0, 0.0, e)) - sample_mesh_sdf(asset_index, p - vec3(0.0, 0.0, e)),
    );
    // Normal in the world: transpose of world_to_volume (non-uniform scale).
    let n = (transpose(object.world_to_volume) * vec4(g, 0.0)).xyz;
    result.normal = select(-dir_world, normalize(n), length(n) > 1e-6);
    // Open meshes or ones with flipped triangles have the wrong sign in the
    // distance field: the normal always goes towards the ray origin, otherwise
    // no card looks at the point and the cache sample is discarded.
    if dot(result.normal, dir_world) > 0.0 {
        result.normal = -result.normal;
    }
    result.t = min(t, t_limit) / volume_per_world;
    return result;
}

// ---- Surface cache (group 1, binding 5..9) -----------------------------------

struct Card {
    // xyz: centre (mesh space); w: direction 0..5.
    center_direction: vec4<f32>,
    extent: vec4<f32>,
    // Atlas rectangle: x, y, w, h; h = 0 if not captured.
    atlas: vec4<u32>,
};

@group(1) @binding(5) var<storage, read> cards: array<Card>;
@group(1) @binding(6) var cache_albedo: texture_2d<f32>;
@group(1) @binding(7) var cache_normal: texture_2d<f32>;
@group(1) @binding(8) var cache_emissive: texture_2d<f32>;
@group(1) @binding(9) var cache_depth: texture_2d<f32>;
// Surface cache light (ch. 04), pre-exposed. In the passes that write
// a light atlas, that binding is a placeholder.
@group(1) @binding(10) var cache_direct: texture_2d<f32>;
@group(1) @binding(11) var cache_indirect: texture_2d<u32>;
@group(1) @binding(12) var cache_final: texture_2d<f32>;

// ---- rgb9e5 (indirect light in a u32) ----------------------------------------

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

// Axes of a card in mesh space: y is Z (or Y for cards along Z),
// z the outgoing normal, x = y × z (like `cards::direction_axes`).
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
    // Final light, direct and indirect (pre-exposed).
    lighting: vec3<f32>,
    direct: vec3<f32>,
    indirect: vec3<f32>,
    // Normal from the cache, in the world.
    normal: vec3<f32>,
    depth: f32,
    // How far along the cards the surface they have is from the hit, in metres: only of the
    // coarse ones.
    gap: f32,
    weight: f32,
    // Index of the card with the greatest weight (for the visualizers).
    best_card: u32,
};

// The coarse cards of an object: the first and how many. They are those of the whole group of
// chunks it is of, at a metre or so a texel, and they are there as far as the global field
// goes: a chunk loses its own at 50 m. None for an object in one piece.
fn coarse_cards(object_index: u32) -> vec2<u32> {
    let info = sdf_objects[object_index].info;
    return vec2(info.y - (info.w >> 7u), (info.w >> 1u) & 63u);
}

// From the hit to the surface at the centre of a texel `offset` away, along the normal of a
// coarse card: what the slope of the hit says. Never more than a texel is wide, that is a
// slope of 45 degrees: steeper ones have another card that looks at them.
fn coarse_rise(normal: vec3<f32>, offset: vec2<f32>, texel: f32) -> f32 {
    return clamp(-dot(normal.xy, offset) / max(normal.z, 0.1), -texel, texel);
}

// What the width of a texel adds to the depth test, at most, and how far from the hit the slope
// can lead it, with the tolerance: in metres. A giant mesh has texels of fifteen metres, and the
// storey under a roof is three metres below it. Where the normal of a hit is bent, as at the edge
// of a balcony, the slope is not there.
const COARSE_SLACK: f32 = 0.5;
const COARSE_DEPTH: f32 = 2.4;

// How much a texel of a coarse card is of the surface that was hit, when its depth is `behind`
// that of the hit: all of it from level with the hit to the slope, with `tolerance` on both
// sides. Level ground has no more than the tolerance, so what is under a floor stays there, and a
// slope no more than `most` in all.
fn coarse_visibility(behind: f32, rise: f32, tolerance: f32, most: f32) -> f32 {
    let room = max(most - tolerance, 0.0);
    let slope = clamp(rise, -room, room);
    let out = max(min(slope, 0.0) - behind, behind - max(slope, 0.0));
    return 1.0 - saturate((out - tolerance) / (0.25 * tolerance));
}

// The surface cache at a hit on an object: its own cards, or the coarse ones where none of
// its own is captured or sees the point. `min_bias` in metres.
fn sample_surface_cache(object_index: u32, p_world: vec3<f32>, n_world: vec3<f32>, min_bias: f32) -> CacheSample {
    let own = sample_own_cards(object_index, p_world, n_world, min_bias);
    if own.weight > 0.0 {
        return own;
    }
    return sample_coarse_cards(object_index, p_world, n_world, min_bias);
}

fn sample_own_cards(object_index: u32, p_world: vec3<f32>, n_world: vec3<f32>, min_bias: f32) -> CacheSample {
    let info = sdf_objects[object_index].info;
    return sample_cards(object_index, info.yz, false, p_world, n_world, min_bias);
}

fn sample_coarse_cards(object_index: u32, p_world: vec3<f32>, n_world: vec3<f32>, min_bias: f32) -> CacheSample {
    return sample_cards(object_index, coarse_cards(object_index), true, p_world, n_world, min_bias);
}

// Whether one of its own cards that looks where the hit does is captured. If it does not see the
// point something covers it, and what covers it has its own.
fn has_own_light(object_index: u32, n_world: vec3<f32>) -> bool {
    let object = sdf_objects[object_index];
    let n = normalize((transpose(object.volume_to_world) * vec4(n_world, 0.0)).xyz);
    for (var i = 0u; i < object.info.z; i++) {
        let card = cards[object.info.y + i];
        if card.atlas.w > 0u && dot(n, card_axes(u32(card.center_direction.w))[2]) > 0.5 {
            return true;
        }
    }
    return false;
}

// Surface cache sampling at a hit (ch. 03 §8, R03-21/22): cards
// chosen by the normal, bilinear weights for depth coherence.
// `range`: the first card and how many.
fn sample_cards(object_index: u32, range: vec2<u32>, coarse: bool, p_world: vec3<f32>, n_world: vec3<f32>, min_bias: f32) -> CacheSample {
    var result = CacheSample(vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), vec3(0.0), 0.0, 0.0, 0.0, 0xFFFFFFFFu);
    let object = sdf_objects[object_index];
    // SDF mesh hits are within about one voxel of the surface: the bias
    // cannot be smaller (large meshes have large voxels). In
    // mesh space, like the cards.
    let voxel = sdf_assets[object.info.x].volume_min_voxel.w;
    let bias = max(min_bias / max(object.scale.x, 1e-6), voxel);
    let first = range.x;
    let count = range.y;
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    // Normals go into mesh space with the transpose of volume_to_world.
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
        // Coordinates in the rectangle, without leaving the card (R03-22).
        let coord = clamp(uv * size, vec2(0.5), size - 0.5 - 1.0 / 512.0) - 0.5;
        let base = vec2<i32>(floor(coord));
        let f = coord - floor(coord);
        let hit_depth = 0.5 - 0.5 * local.z / extent.z;
        let threshold = bias / (2.0 * extent.z);
        let falloff = 0.25 * threshold;
        let texel_size = 2.0 * extent.xy / size;
        let widest = max(texel_size.x, texel_size.y);
        let n_hit = vec3(dot(n, axes[0]), dot(n, axes[1]), facing);
        var albedo = vec3(0.0);
        var emissive = vec3(0.0);
        var lighting = vec3(0.0);
        var direct = vec3(0.0);
        var indirect = vec3(0.0);
        var normal = vec2(0.0);
        var depth = 0.0;
        var gap = 0.0;
        var texel_weight = 0.0;
        for (var k = 0u; k < 4u; k++) {
            let o = vec2<i32>(i32(k & 1u), i32(k >> 1u));
            let t = vec2<i32>(card.atlas.xy) + clamp(base + o, vec2(0), vec2<i32>(card.atlas.zw) - 1);
            let bilinear = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
            let d = textureLoad(cache_depth, t, 0).r;
            var visibility = 0.0;
            var away = 0.0;
            if d < 1.0 && coarse {
                let at = clamp(vec2<f32>(base + o), vec2(0.0), size - 1.0) + 0.5;
                let offset = vec2(at.x * texel_size.x - extent.x, extent.y - at.y * texel_size.y) - local.xy;
                let behind = extent.z * (1.0 - 2.0 * d) - local.z;
                let tolerance = max(bias, min(0.25 * widest, COARSE_SLACK / object.scale.y));
                visibility = coarse_visibility(behind, coarse_rise(n_hit, offset, widest), tolerance, COARSE_DEPTH / object.scale.y);
                away = abs(behind);
            } else if d < 1.0 {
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
                gap += away * w;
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
        result.gap += gap * inv * object.scale.y * card_weight;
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
        result.gap *= inv;
    }
    return result;
}

// ---- Global SDF (group 2) --------------------------------------------------

struct GlobalSdfInfo {
    // xyz: centre of the clipmap; w: half-extent.
    clipmaps: array<vec4<f32>, 4>,
    // x: resolution per side; y: number of valid clipmaps.
    params: vec4<f32>,
};

@group(2) @binding(0) var global_sdf: texture_3d<f32>;
@group(2) @binding(1) var global_sampler: sampler;
@group(2) @binding(2) var<uniform> global_info: GlobalSdfInfo;
// Object grid of each clipmap (16³ cells): (first, count) and indices.
@group(2) @binding(3) var<storage, read> global_grid_cells: array<u32>;
@group(2) @binding(4) var<storage, read> global_grid_objects: array<u32>;

const GLOBAL_GRID_CELLS: u32 = 16u;
// Objects looked at per cell: with meshes split into chunks the Sponza cells
// have well over 24, and half of the hits came back black. A cell of the farthest clipmap
// can see 250 pieces of the ground.
const GLOBAL_GRID_OBJECTS: u32 = 128u;
// Groups of chunks looked at per cell, for their coarse cards. They come after all the
// objects of the cell: how many, and an object of each.
const GLOBAL_GRID_GROUPS: u32 = 64u;

// ---- What is averaged over the frames ----------------------------------------

// What a texture of half floats can keep of `value`: nothing of what is not a number or is
// below zero, and of what is too large the most it holds. An average over the frames never
// gets rid of a texel that is not a number, and hands it on to those around it: what goes into
// one passes from here, and so does the light of a ray before it is added to the others.
// Asked of the bits, because a compiler may take `x == x` for always true.
fn storable(value: vec4<f32>) -> vec4<f32> {
    let is_number = (bitcast<vec4<u32>>(value) & vec4(0x7FFFFFFFu)) <= vec4(0x7F800000u);
    return select(vec4(0.0), clamp(value, vec4(0.0), vec4(65000.0)), is_number);
}

// ---- The sky (group 2) -------------------------------------------------------

struct SkyInfo {
    // Rotation of the environment map (quaternion, world to cubemap).
    rotation: vec4<f32>,
    // rgb: the ambient light, a sky of one colour (`GlobalAmbientLight`).
    ambient: vec4<f32>,
    // x: intensity of the environment map (0: the scene has none); y: pre-exposure of the
    // cache; z: the share of the sky that the crown of a tree lets through.
    values: vec4<f32>,
};

// The environment map of the view Patina lights, as Bevy filters it for what surfaces
// mirror: sharp in its first level, blurred as for a rough surface in the last.
@group(2) @binding(5) var sky_map: texture_cube<f32>;
@group(2) @binding(6) var sky_map_sampler: sampler;
@group(2) @binding(7) var<uniform> sky_info: SkyInfo;

// The light of the sky along `dir`, as the cache keeps light (pre-exposed): what a ray that
// leaves the scene brings back. With an environment map (the sky of the atmosphere, its
// clouds, the ground of its planet below the horizon) it is the sky Bevy draws, so what is in
// the way of a ray hides exactly its part of it; the ambient light adds to it, as in Bevy.
// `blur` (0..1) reads a wider part of the sky at once, for the rays that stand for many.
fn sky_light(dir: vec3<f32>, blur: f32) -> vec3<f32> {
    let q = sky_info.rotation;
    let t = 2.0 * cross(q.xyz, dir);
    let towards = dir + q.w * t + cross(q.xyz, t);
    let level = blur * f32(textureNumLevels(sky_map) - 1u);
    let map = textureSampleLevel(sky_map, sky_map_sampler, towards.yzx, level).rgb;
    return (sky_info.ambient.rgb + map * sky_info.values.x) * sky_info.values.y;
}

// The surface cache at a hit: final light and albedo, averaged by `weight`
// (0 = no sample). `open`: 1 where the hit is on the crown of a tree.
struct HitSample {
    lighting: vec3<f32>,
    albedo: vec3<f32>,
    weight: f32,
    open: f32,
};

// What a ray of diffuse light brings back from a hit: the light of the surface, and through
// the crown of a tree part of the sky behind it. A tree is in the scene as one solid shape
// with the outline of its crown, and under a wood no ray would ever reach the sky: the ground
// there was black where a real crown lets the sky through its gaps. Only for a ray that
// goes up: behind a crown seen from the side or from above there are more trees and the ground.
fn light_of_hit(hit: HitSample, dir: vec3<f32>, blur: f32) -> vec3<f32> {
    var light = select(vec3(0.0), hit.lighting, hit.weight > 0.0);
    let through = hit.open * sky_info.values.z * smoothstep(0.0, 0.3, dir.z);
    if through > 0.0 {
        light += sky_light(dir, blur) * through;
    }
    return light;
}

// Whether the object is the crown of a tree (1) or anything else (0).
fn object_open(object: u32) -> f32 {
    return f32(sdf_objects[object].info.w & 1u);
}

// Surface cache radiance at a global SDF hit (ch. 05 §5.5): see `sample_global_hit`.
// `w` = total weight (0 = no sample).
fn shade_global_hit(clipmap: u32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let s = sample_global_hit(clipmap, p, n);
    return vec4(s.lighting, s.weight);
}

fn hit_sample(s: CacheSample, open: f32) -> HitSample {
    return HitSample(s.lighting, s.albedo, s.weight, open);
}

const NO_OBJECT: u32 = 0xFFFFFFFFu;

// How far an object of a cell is from a hit, or `far` when that is more. The cheap test first:
// almost all the objects of the cell are far away. Beyond the finest clipmap a hit is farther from
// its surface than the band of a chunk.
fn distance_within(clipmap: u32, object: u32, p: vec3<f32>, far: f32) -> f32 {
    let sphere = sdf_objects[object].sphere;
    let offset = p - sphere.xyz;
    let reach = sphere.w + far;
    if dot(offset, offset) > reach * reach {
        return far;
    }
    if clipmap > 0u {
        return wide_distance(object, p, far);
    }
    return min(object_distance(object, p), far);
}

// The coarse cards of the groups of a cell, whose list begins at `list`: of those that see the
// point, the ones whose surface is the closest to it.
fn sample_groups(list: u32, p: vec3<f32>, n: vec3<f32>, voxel: f32, open: f32) -> HitSample {
    var result = HitSample(vec3(0.0), vec3(0.0), 0.0, open);
    var gap = 1e30;
    let groups = min(global_grid_objects[list], GLOBAL_GRID_GROUPS);
    for (var i = 0u; i < groups; i++) {
        let object = global_grid_objects[list + 1u + i];
        let offset = p - sdf_objects[object].sphere.xyz;
        let reach = sdf_objects[object].scale.z + voxel;
        if dot(offset, offset) > reach * reach {
            continue;
        }
        let s = sample_coarse_cards(object, p, n, voxel);
        if s.weight > 0.0 && s.gap < gap {
            gap = s.gap;
            result = hit_sample(s, open);
        }
    }
    return result;
}

// The surface cache at a global SDF hit: first the surface that was hit, that is the object
// closest to the point, with its own cards or, where it has none for that side, the coarse
// ones. A road lies less than a voxel above the ground that stands for a terrain, and beyond
// 50 m only the ground has cards of its own: looked at in any order, the road was as green and
// as dark as what is under it. Then the objects within two voxels, averaged by weight, and the
// coarse cards of the groups of the cell.
fn sample_global_hit(clipmap: u32, p: vec3<f32>, n: vec3<f32>) -> HitSample {
    var result = HitSample(vec3(0.0), vec3(0.0), 0.0, 0.0);
    let uvw = global_uvw(clipmap, p);
    if any(uvw < vec3(0.0)) || any(uvw >= vec3(1.0)) {
        return result;
    }
    let cell = min(vec3<u32>(uvw * f32(GLOBAL_GRID_CELLS)), vec3(GLOBAL_GRID_CELLS - 1u));
    let index = clipmap * GLOBAL_GRID_CELLS * GLOBAL_GRID_CELLS * GLOBAL_GRID_CELLS
        + (cell.z * GLOBAL_GRID_CELLS + cell.y) * GLOBAL_GRID_CELLS + cell.x;
    let first = global_grid_cells[index * 2u];
    let objects = global_grid_cells[index * 2u + 1u];
    let count = min(objects, GLOBAL_GRID_OBJECTS);
    let voxel = global_voxel_size(clipmap);
    let far = 2.0 * voxel;
    var nearest = NO_OBJECT;
    var nearest_distance = far;
    var nearest_seen = false;
    // In the finest clipmap two voxels are half a metre, and the first object that sees the
    // point will do.
    if clipmap > 0u {
        for (var i = 0u; i < count; i++) {
            let object = global_grid_objects[first + i];
            let distance = distance_within(clipmap, object, p, nearest_distance);
            if distance < nearest_distance {
                nearest = object;
                nearest_distance = distance;
            }
        }
        if nearest != NO_OBJECT {
            result.open = object_open(nearest);
        }
        // In a crowded cell the surface can be of an object past those looked at: then its group
        // is asked before the others.
        if objects > count && nearest_distance > max(sample_global_sdf(clipmap, uvw), 0.0) + 0.25 * voxel {
            let s = sample_groups(first + objects, p, n, voxel, 0.0);
            if s.weight > 0.0 {
                return s;
            }
        } else if nearest != NO_OBJECT {
            let own = sample_own_cards(nearest, p, n, voxel);
            if own.weight > 0.25 {
                return hit_sample(own, result.open);
            }
            if !has_own_light(nearest, n) {
                let coarse = sample_coarse_cards(nearest, p, n, voxel);
                if coarse.weight > 0.0 {
                    return hit_sample(coarse, result.open);
                }
            }
        }
    }
    for (var i = 0u; i < count; i++) {
        let object = global_grid_objects[first + i];
        let distance = distance_within(clipmap, object, p, far);
        if distance >= far {
            continue;
        }
        let s = sample_own_cards(object, p, n, voxel);
        if clipmap == 0u {
            result.open = max(result.open, object_open(object));
            if distance < nearest_distance {
                nearest = object;
                nearest_distance = distance;
                nearest_seen = s.weight > 0.0;
            }
        }
        if s.weight > 0.0 {
            result.lighting += s.lighting * s.weight;
            result.albedo += s.albedo * s.weight;
            result.weight += s.weight;
            // One full sample is enough: the other objects are the same surface.
            if result.weight > 0.75 {
                break;
            }
        }
    }
    // A level that opens: what is near has no card yet either.
    if clipmap == 0u && nearest != NO_OBJECT && !nearest_seen && !has_own_light(nearest, n) {
        let coarse = sample_coarse_cards(nearest, p, n, voxel);
        if coarse.weight > 0.0 {
            return hit_sample(coarse, result.open);
        }
    }
    if result.weight <= 0.0 {
        return sample_groups(first + objects, p, n, voxel, result.open);
    }
    result.lighting /= result.weight;
    result.albedo /= result.weight;
    return result;
}

// Surface cache radiance at an SDF mesh hit; `w` = weight (0 = nothing).
// If the hit object has no valid sample the neighbours are searched: two sheets
// closer than a voxel (the double walls of Sponza) cover each other. But one that has no card of
// its own for that side yet has the coarse ones, before the light of something else.
fn shade_mesh_hit(object: u32, p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    let s = sample_mesh_hit(object, p, n);
    return vec4(s.lighting, s.weight);
}

fn sample_mesh_hit(object: u32, p: vec3<f32>, n: vec3<f32>) -> HitSample {
    let open = object_open(object);
    let s = sample_own_cards(object, p, n, 0.2);
    if s.weight > 0.0 {
        return hit_sample(s, open);
    }
    if !has_own_light(object, n) {
        let coarse = sample_coarse_cards(object, p, n, 0.2);
        if coarse.weight > 0.0 {
            return hit_sample(coarse, open);
        }
    }
    for (var clipmap = 0u; clipmap < u32(global_info.params.y); clipmap++) {
        let uvw = global_uvw(clipmap, p);
        if all(uvw > vec3(0.0)) && all(uvw < vec3(1.0)) {
            var near = sample_global_hit(clipmap, p, n);
            near.open = max(near.open, open);
            return near;
        }
    }
    return HitSample(vec3(0.0), vec3(0.0), 0.0, open);
}

fn global_voxel_size(clipmap: u32) -> f32 {
    return 2.0 * global_info.clipmaps[clipmap].w / global_info.params.x;
}

// Clipmap coordinates (0..1), or values outside [0, 1] if the point is outside.
fn global_uvw(clipmap: u32, p: vec3<f32>) -> vec3<f32> {
    let c = global_info.clipmaps[clipmap];
    return (p - c.xyz) / (2.0 * c.w) + 0.5;
}

// The clipmaps sit one above the other along Z in the same texture.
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

// §5.5: from the finest clipmap that contains the point (with a voxel of margin)
// to the coarsest; at most 256 steps per clipmap.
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

// ---- Cull grid per view (group 3) -----------------------------------------

struct CullGridInfo {
    // x, y: tiles per axis; z: slices; w: side of the tile in pixels.
    size: vec4<u32>,
};

@group(3) @binding(0) var<uniform> cull_info: CullGridInfo;
// Per cell: (first element in `cull_objects`, number of objects).
@group(3) @binding(1) var<storage, read> cull_cells: array<vec2<u32>>;
@group(3) @binding(2) var<storage, read> cull_objects: array<u32>;

// Logarithmic slice of a view depth in metres: `floor(log2(depth + 1) * 4)`
// (the formula of the specification, `log2(depth_cm * 0.01 + 1) * 4`, in metres).
fn cull_slice(depth: f32) -> u32 {
    return min(u32(max(log2(depth + 1.0) * 4.0, 0.0)), cull_info.size.z - 1u);
}

fn cull_cell(pixel: vec2<u32>, slice: u32) -> vec2<u32> {
    let tile = min(pixel / cull_info.size.w, cull_info.size.xy - 1u);
    let index = (slice * cull_info.size.y + tile.y) * cull_info.size.x + tile.x;
    return cull_cells[index];
}
