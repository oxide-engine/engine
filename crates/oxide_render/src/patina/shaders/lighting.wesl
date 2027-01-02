// Surface cache light (ch. 04): direct with shadows traced on the distance
// fields, probe radiosity and composition into the final light that the rays read.
// Each workgroup works on an 8×8 tile of a card (R04-07).

import package::patina::shaders::sdf_scene::{
    cards, card_axes, sdf_objects, cache_depth, cache_normal, cache_albedo, cache_emissive,
    cache_final, trace_global_sdf, sample_global_hit, global_info, global_uvw, global_voxel_size, sky_light, light_of_hit,
    rgb9e5_to_vec3, vec3_to_rgb9e5, storable,
};

struct LightingParams {
    // x: lights; y: tiles in this batch; z: frame; w: updates that the radiosity averages over.
    // The coarse cards have their own number, in `values.w`.
    counts: vec4<u32>,
    // x: pre-exposure of the cache; y: shadow bias (m); z: maximum ray distance; w: updates that
    // the radiosity of a coarse card averages over.
    values: vec4<f32>,
    // Sky radiance (linear, not pre-exposed).
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
};

struct Light {
    // xyz: position (or direction towards the light for directional ones); w: type (0 dir, 1 point, 2 spot).
    position: vec4<f32>,
    // xyz: direction of the spot; w: range.
    direction: vec4<f32>,
    // rgb: colour × intensity (lux for directional lights, candela for the others); w: for the CPU.
    color: vec4<f32>,
    // x: outer cosine; y: 1 / (inner cosine − outer cosine); z: outer tangent.
    spot: vec4<f32>,
    // xyz: the top of its picture; w: the layer of the picture plus one, 0 without.
    picture: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: LightingParams;
@group(0) @binding(1) var<storage, read> lights: array<Light>;
@group(0) @binding(2) var<storage, read> tiles: array<u32>;

@if(PASS_DIRECT)
@group(0) @binding(3) var direct_out: texture_storage_2d<rgba16float, write>;
@if(PASS_DIRECT)
@group(0) @binding(4) var light_pictures: texture_2d_array<f32>;
@if(PASS_DIRECT)
@group(0) @binding(5) var light_picture_sampler: sampler;

@if(PASS_RADIOSITY)
@group(0) @binding(3) var indirect_rw: texture_storage_2d<r32uint, read_write>;
@if(PASS_RADIOSITY)
@group(0) @binding(4) var<storage, read_write> radiosity_frames: array<u32>;

@if(PASS_COMBINE)
@group(0) @binding(3) var direct_in: texture_2d<f32>;
@if(PASS_COMBINE)
@group(0) @binding(4) var indirect_in: texture_2d<u32>;
@if(PASS_COMBINE)
@group(0) @binding(5) var final_out: texture_storage_2d<rgba16float, write>;

const PI: f32 = 3.14159265;

// A tile of the batch: 4+4 bits of tile in the card, the index of the card, whether it is a
// coarse one, and in the last bit whether the place holds the light of another card, to forget.
fn tile_card(packed: u32) -> u32 {
    return (packed >> 8u) & 0x3FFFFFu;
}

fn tile_updates(packed: u32) -> u32 {
    return select(params.counts.w, u32(params.values.w), ((packed >> 30u) & 1u) == 1u);
}

// Whether the rays of the global field that start from `p` start in this clipmap, if they do not
// in a finer one (the margin of `trace_global_sdf`).
fn starts_in(clipmap: u32, p: vec3<f32>) -> bool {
    let margin = global_voxel_size(clipmap) / (2.0 * global_info.clipmaps[clipmap].w);
    let uvw = global_uvw(clipmap, p);
    return all(uvw >= vec3(margin)) && all(uvw <= vec3(1.0 - margin));
}

// In voxels, how far from its surface a ray starts where the voxels are wider than the bias. A ray
// stops within half a voxel of a surface: with one voxel it could stop where it starts, where the
// surface is not flat.
const LIFT: f32 = 1.25;
// The same for a lamp that is nearer than that, which the ray would leave behind.
const LAMP_LIFT: f32 = 0.75;

// How far along its normal the rays of a texel start: one voxel of the finest clipmap, and in
// the others as much as their own voxels ask for. With the same bias everywhere the ground
// beyond 50 m stopped most of the rays that left it: no sun, no sky. What is closer than half
// a voxel to the surface is not seen from there: the field does not tell them apart.
fn lift_of(p: vec3<f32>, n: vec3<f32>) -> f32 {
    var lift = params.values.y;
    for (var clipmap = 1u; clipmap < u32(global_info.params.y); clipmap++) {
        if starts_in(clipmap - 1u, p + n * lift) {
            break;
        }
        lift = LIFT * global_voxel_size(clipmap);
    }
    return lift;
}

struct Texel {
    // Inside the rectangle of the card.
    inside: bool,
    // With a surface (valid depth).
    valid: bool,
    atlas: vec2<i32>,
    p: vec3<f32>,
    n: vec3<f32>,
    object: u32,
};

// The texel `local` (0..7) of the tile: position and normal in the world from the card.
fn load_texel(packed: u32, local: vec2<u32>) -> Texel {
    var t = Texel(false, false, vec2(0), vec3(0.0), vec3(0.0, 1.0, 0.0), 0u);
    let card = cards[tile_card(packed)];
    let tile = vec2(packed & 15u, (packed >> 4u) & 15u);
    let texel = tile * 8u + local;
    if any(texel >= card.atlas.zw) {
        return t;
    }
    t.inside = true;
    t.atlas = vec2<i32>(card.atlas.xy + texel);
    t.object = bitcast<u32>(card.extent.w);
    let d = textureLoad(cache_depth, t.atlas, 0).r;
    if d >= 1.0 {
        return t;
    }
    t.valid = true;
    let size = vec2<f32>(card.atlas.zw);
    let uv = (vec2<f32>(texel) + 0.5) / size;
    let e = card.extent.xyz;
    let axes = card_axes(u32(card.center_direction.w));
    let local_p = card.center_direction.xyz
        + axes[0] * ((uv.x * 2.0 - 1.0) * e.x)
        + axes[1] * ((1.0 - uv.y * 2.0) * e.y)
        + axes[2] * (e.z * (1.0 - 2.0 * d));
    let object = sdf_objects[t.object];
    t.p = (object.volume_to_world * vec4(local_p, 1.0)).xyz;
    let nxy = textureLoad(cache_normal, t.atlas, 0).xy * 2.0 - 1.0;
    let n_card = vec3(nxy, sqrt(max(1.0 - dot(nxy, nxy), 0.0001)));
    let n_local = axes[0] * n_card.x + axes[1] * n_card.y + axes[2] * n_card.z;
    t.n = normalize((object.volume_to_world * vec4(n_local, 0.0)).xyz);
    return t;
}

// Pseudo-random generator per texel and frame (PCG).
fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// The ray of a texel among the 16 of its 4×4 block, as a point of the unit square: one in
// each of 4×4 cells, all moved together at every update by the R2 sequence. So the rays of a
// block cover the hemisphere evenly, and those of the next updates go in between: a small
// bright object is met about as often as it should, not in bursts. The cells turn among the
// texels, or a block cut by the edge of its card would never look in some directions.
fn block_sample(atlas: vec2<u32>, frame: u32) -> vec2<f32> {
    let block = atlas / 4u;
    let seed = hash((block.x * 73856093u) ^ (block.y * 19349663u));
    let turn = hash(seed ^ (frame * 83492791u));
    let cell = (atlas % 4u + vec2(turn, turn >> 2u)) % 4u;
    let shift = vec2(seed + frame * 3242174889u, hash(seed) + frame * 2447445413u) >> vec2(8u);
    return (vec2<f32>(cell) + vec2<f32>(shift) / 16777216.0) * 0.25;
}

// Like `vec3_to_rgb9e5`, rounded up or down at random. A long average moves by less than the
// 9 bits can tell: rounded to the nearest it would stop short of its value.
fn dithered_rgb9e5(rgb: vec3<f32>, seed: u32) -> u32 {
    let exponent = vec3_to_rgb9e5(rgb) & 0xF8000000u;
    let scale = exp2(f32(exponent >> 27u) - 24.0);
    let r = hash(seed);
    let dither = vec3(f32(r & 1023u), f32((r >> 10u) & 1023u), f32((r >> 20u) & 1023u)) / 1024.0;
    let m = min(vec3<u32>(floor(max(rgb, vec3(0.0)) / scale + dither)), vec3(511u));
    return exponent | (m.b << 18u) | (m.g << 9u) | m.r;
}

// Cosine-distributed direction around `n`.
fn cosine_direction(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    let phi = 2.0 * PI * u.y;
    let local = vec3(r * cos(phi), r * sin(phi), sqrt(max(1.0 - u.x, 0.0)));
    let t = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(n.x) > 0.5);
    let b1 = normalize(cross(n, t));
    let b2 = cross(n, b1);
    return normalize(b1 * local.x + b2 * local.y + n * local.z);
}

// How much of a spot light its picture lets through towards the point `from_light` metres away
// from it: as `spot_light_picture` of the surfaces on screen, from the small copy
// (`light_pictures.rs`).
@if(PASS_DIRECT)
fn light_picture(light: Light, from_light: vec3<f32>) -> f32 {
    let depth = dot(from_light, light.direction.xyz);
    if light.picture.w < 0.5 || depth <= 0.0 {
        return 1.0;
    }
    let top = light.picture.xyz;
    let left = cross(light.direction.xyz, top);
    let uv = 0.5 - 0.5 * vec2(dot(from_light, left), dot(from_light, top)) / (depth * light.spot.z);
    return textureSampleLevel(light_pictures, light_picture_sampler, uv, i32(light.picture.w) - 1, 0.0).r;
}

@if(PASS_DIRECT)
@compute @workgroup_size(8, 8, 1)
fn direct(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    if group.x >= params.counts.y {
        return;
    }
    let t = load_texel(tiles[group.x], local.xy);
    if !t.inside {
        return;
    }
    var irradiance = vec3(0.0);
    if t.valid {
        let bias = params.values.y;
        let lift = lift_of(t.p, t.n);
        for (var i = 0u; i < params.counts.x; i++) {
            let light = lights[i];
            var l: vec3<f32>;
            var distance: f32;
            var attenuation = 1.0;
            if light.position.w < 0.5 {
                l = light.position.xyz;
                distance = params.values.z;
            } else {
                let to_light = light.position.xyz - t.p;
                distance = length(to_light);
                l = to_light / max(distance, 1e-4);
                let range = light.direction.w;
                // Like Bevy: window at the range and inverse square.
                let factor = distance * distance / max(range * range, 1e-8);
                let window = saturate(1.0 - factor * factor);
                attenuation = window * window / max(distance * distance, 1e-4);
                if light.position.w > 1.5 {
                    let cos_angle = dot(-l, light.direction.xyz);
                    let spot = saturate((cos_angle - light.spot.x) * light.spot.y);
                    attenuation *= spot * spot * light_picture(light, -to_light);
                }
            }
            let n_dot_l = dot(t.n, l);
            if n_dot_l <= 0.0 || attenuation <= 0.0 {
                continue;
            }
            // Origin shifted along the normal and the light (R04-12). The ray ends a little before
            // a lamp, that has a shape too.
            let offset = bias + 2.0 * bias * (1.0 - saturate(n_dot_l));
            var origin = t.p + t.n * lift + l * offset;
            var towards = l;
            var reach = distance - offset - bias;
            if light.position.w > 0.5 && lift > bias {
                // In the far clipmaps the start is metres from the texel: from there the lamp is
                // in another direction. The ray ends where the field would see what the lamp hangs
                // from, and not before, or a lamp behind a wall would light the street.
                let voxel = lift / LIFT;
                origin = t.p + t.n * min(lift, max(0.5 * distance, LAMP_LIFT * voxel));
                let to_lamp = light.position.xyz - origin;
                towards = to_lamp / max(length(to_lamp), 1e-4);
                reach = length(to_lamp) - 0.5 * voxel;
            }
            let hit = trace_global_sdf(origin, towards, 0.0, max(reach, 0.0));
            if hit.hit {
                continue;
            }
            irradiance += light.color.rgb * attenuation * n_dot_l;
        }
    }
    textureStore(direct_out, t.atlas, storable(vec4(irradiance * params.values.x, 1.0)));
}

@if(PASS_RADIOSITY)
var<workgroup> ray_radiance: array<vec4<f32>, 64>;

@if(PASS_RADIOSITY)
@compute @workgroup_size(8, 8, 1)
fn radiosity(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    let index = local.y * 8u + local.x;
    var t = Texel(false, false, vec2(0), vec3(0.0), vec3(0.0, 1.0, 0.0), 0u);
    if group.x < params.counts.y {
        t = load_texel(tiles[group.x], local.xy);
    }
    // One ray per texel: the 16 texels of a 4×4 block form a probe (R04-15/16).
    var sample = vec4(0.0);
    if t.valid {
        let dir = cosine_direction(t.n, block_sample(vec2<u32>(t.atlas), params.counts.z));
        let origin = t.p + t.n * lift_of(t.p, t.n);
        let hit = trace_global_sdf(origin, dir, 0.0, params.values.z);
        // The sky lights the surfaces of the cache too, where nothing is in the way: what
        // they send on is the light of a room with a window, and of the shade outdoors.
        // One ray per texel, so each reads a wide part of the sky (see `sky_light`).
        var radiance = sky_light(dir, 0.7);
        if hit.hit {
            radiance = light_of_hit(sample_global_hit(hit.clipmap, origin + dir * hit.t, hit.normal), dir, 0.7);
        }
        radiance = storable(vec4(radiance, 0.0)).rgb;
        // Limit on the ray intensity (R04-17), relative to the pre-exposure.
        let peak = max(max(radiance.r, radiance.g), radiance.b);
        radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
        sample = vec4(radiance, 1.0);
    }
    ray_radiance[index] = sample;
    workgroupBarrier();
    // The atlas tile and its accumulated frames: the same for the whole group.
    var tile_index = 0u;
    var forget = false;
    var updates = params.counts.w;
    if group.x < params.counts.y {
        let packed = tiles[group.x];
        forget = (packed >> 31u) == 1u;
        updates = tile_updates(packed);
        let card = cards[tile_card(packed)];
        let atlas_tile = card.atlas.xy / 8u + vec2(packed & 15u, (packed >> 4u) & 15u);
        tile_index = atlas_tile.y * 256u + atlas_tile.x;
    }
    let frames = select(min(radiosity_frames[tile_index], updates), 0u, forget);
    if t.valid {
        // Average of the probe of my 4×4 block: irradiance = π · average of the
        // radiance (cosine sampling).
        let block = (local.xy / 4u) * 4u;
        var sum = vec4(0.0);
        for (var y = 0u; y < 4u; y++) {
            for (var x = 0u; x < 4u; x++) {
                sum += ray_radiance[(block.y + y) * 8u + block.x + x];
            }
        }
        let irradiance = PI * sum.rgb / max(sum.w, 1.0);
        // Temporal accumulation per tile: alpha = 1/(1 + n), n at most `updates` (R04-20).
        // The first update takes the place of what was there.
        let previous = rgb9e5_to_vec3(textureLoad(indirect_rw, t.atlas).r);
        let alpha = 1.0 / (1.0 + f32(frames));
        let seed = (u32(t.atlas.x) * 73856093u) ^ (u32(t.atlas.y) * 19349663u) ^ (params.counts.z * 83492791u);
        textureStore(indirect_rw, t.atlas, vec4(dithered_rgb9e5(mix(previous, irradiance, alpha), seed), 0u, 0u, 0u));
    }
    workgroupBarrier();
    if index == 0u && group.x < params.counts.y {
        radiosity_frames[tile_index] = min(frames + 1u, updates);
    }
}

@if(PASS_COMBINE)
@compute @workgroup_size(8, 8, 1)
fn combine(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_id) local: vec3<u32>) {
    if group.x >= params.counts.y {
        return;
    }
    let t = load_texel(tiles[group.x], local.xy);
    if !t.inside {
        return;
    }
    var radiance = vec3(0.0);
    if t.valid {
        let a = textureLoad(cache_albedo, t.atlas, 0).rgb;
        // The albedo never reaches 1, or the bounces diverge (ch. 03 §8).
        let albedo = min(a * a, vec3(0.99));
        let direct = textureLoad(direct_in, t.atlas, 0).rgb;
        let indirect = rgb9e5_to_vec3(textureLoad(indirect_in, t.atlas, 0).r);
        let emissive = textureLoad(cache_emissive, t.atlas, 0).rgb;
        radiance = (direct + indirect) * albedo / PI + emissive;
    }
    // Finite and non-negative (R04-21).
    textureStore(final_out, t.atlas, storable(vec4(radiance, 1.0)));
}
