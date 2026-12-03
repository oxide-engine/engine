// Luce della surface cache (cap. 04): diretta con ombre tracciate sui distance
// field, radiosity a probe e composizione nella luce finale che leggono i raggi.
// Ogni workgroup lavora su una tile 8×8 di una card (R04-07).

import package::patina::shaders::sdf_scene::{
    cards, card_axes, sdf_objects, cache_depth, cache_normal, cache_albedo, cache_emissive,
    cache_final, trace_global_sdf, shade_global_hit, global_voxel_size,
    rgb9e5_to_vec3, vec3_to_rgb9e5,
};

struct LightingParams {
    // x: luci; y: tile in questo lotto; z: frame; w: lunghezza massima dell'accumulo.
    counts: vec4<u32>,
    // x: pre-esposizione della cache; y: bias delle ombre (m); z: distanza massima dei raggi.
    values: vec4<f32>,
    // Radianza del cielo (lineare, non pre-esposta).
    // w: radianza massima di un raggio (non pre-esposta).
    sky: vec4<f32>,
};

struct Light {
    // xyz: posizione (o direzione verso la luce per le direzionali); w: tipo (0 dir, 1 punto, 2 spot).
    position: vec4<f32>,
    // xyz: direzione dello spot; w: raggio d'azione.
    direction: vec4<f32>,
    // rgb: colore × intensità (lux per le direzionali, candela per le altre).
    color: vec4<f32>,
    // x: coseno esterno; y: 1 / (coseno interno − coseno esterno).
    spot: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: LightingParams;
@group(0) @binding(1) var<storage, read> lights: array<Light>;
@group(0) @binding(2) var<storage, read> tiles: array<u32>;

@if(PASS_DIRECT)
@group(0) @binding(3) var direct_out: texture_storage_2d<rgba16float, write>;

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

struct Texel {
    // Dentro il rettangolo della card.
    inside: bool,
    // Con una superficie (profondità valida).
    valid: bool,
    atlas: vec2<i32>,
    p: vec3<f32>,
    n: vec3<f32>,
    object: u32,
};

// Il texel `local` (0..7) della tile: posizione e normale nel mondo dalla card.
fn load_texel(packed: u32, local: vec2<u32>) -> Texel {
    var t = Texel(false, false, vec2(0), vec3(0.0), vec3(0.0, 1.0, 0.0), 0u);
    let card = cards[packed >> 8u];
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

// Generatore pseudo-casuale per texel e frame (PCG).
fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn random2(seed: u32) -> vec2<f32> {
    let a = hash(seed);
    let b = hash(a);
    return vec2(f32(a), f32(b)) / 4294967296.0;
}

// Direzione distribuita col coseno attorno a `n`.
fn cosine_direction(n: vec3<f32>, u: vec2<f32>) -> vec3<f32> {
    let r = sqrt(u.x);
    let phi = 2.0 * PI * u.y;
    let local = vec3(r * cos(phi), r * sin(phi), sqrt(max(1.0 - u.x, 0.0)));
    let t = select(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), abs(n.x) > 0.5);
    let b1 = normalize(cross(n, t));
    let b2 = cross(n, b1);
    return normalize(b1 * local.x + b2 * local.y + n * local.z);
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
                // Come Bevy: finestra al raggio d'azione e inverso del quadrato.
                let factor = distance * distance / (range * range);
                let window = saturate(1.0 - factor * factor);
                attenuation = window * window / max(distance * distance, 1e-4);
                if light.position.w > 1.5 {
                    let cos_angle = dot(-l, light.direction.xyz);
                    let spot = saturate((cos_angle - light.spot.x) * light.spot.y);
                    attenuation *= spot * spot;
                }
            }
            let n_dot_l = dot(t.n, l);
            if n_dot_l <= 0.0 || attenuation <= 0.0 {
                continue;
            }
            // Origine spostata lungo la normale e la luce (R04-12).
            let offset = bias + 2.0 * bias * (1.0 - saturate(n_dot_l));
            let origin = t.p + t.n * bias + l * offset;
            let hit = trace_global_sdf(origin, l, 0.0, max(distance - offset - bias, 0.0));
            if hit.hit {
                continue;
            }
            irradiance += light.color.rgb * attenuation * n_dot_l;
        }
    }
    textureStore(direct_out, t.atlas, vec4(irradiance * params.values.x, 1.0));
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
    // Un raggio per texel: i 16 texel di un blocco 4×4 formano un probe (R04-15/16).
    var sample = vec4(0.0);
    if t.valid {
        let seed = (u32(t.atlas.x) * 73856093u) ^ (u32(t.atlas.y) * 19349663u) ^ (params.counts.z * 83492791u);
        let dir = cosine_direction(t.n, random2(seed));
        let bias = params.values.y;
        let hit = trace_global_sdf(t.p + t.n * bias, dir, 0.0, params.values.z);
        var radiance = params.sky.rgb * params.values.x;
        if hit.hit {
            let shaded = shade_global_hit(hit.clipmap, t.p + t.n * bias + dir * hit.t, hit.normal);
            radiance = select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
        }
        // Limite all'intensità dei raggi (R04-17), relativo alla pre-esposizione.
        let peak = max(max(radiance.r, radiance.g), radiance.b);
        radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
        sample = vec4(radiance, 1.0);
    }
    ray_radiance[index] = sample;
    workgroupBarrier();
    // La tile dell'atlas e i suoi frame accumulati: uguali per tutto il gruppo.
    var tile_index = 0u;
    if group.x < params.counts.y {
        let packed = tiles[group.x];
        let card = cards[packed >> 8u];
        let atlas_tile = card.atlas.xy / 8u + vec2(packed & 15u, (packed >> 4u) & 15u);
        tile_index = atlas_tile.y * 256u + atlas_tile.x;
    }
    let frames = min(radiosity_frames[tile_index], params.counts.w);
    if t.valid {
        // Media del probe del mio blocco 4×4: irradianza = π · media della
        // radianza (campionamento col coseno).
        let block = (local.xy / 4u) * 4u;
        var sum = vec4(0.0);
        for (var y = 0u; y < 4u; y++) {
            for (var x = 0u; x < 4u; x++) {
                sum += ray_radiance[(block.y + y) * 8u + block.x + x];
            }
        }
        let irradiance = PI * sum.rgb / max(sum.w, 1.0);
        // Accumulo temporale per tile: alpha = 1/(1 + n), n al massimo `counts.w` (R04-20).
        let previous = rgb9e5_to_vec3(textureLoad(indirect_rw, t.atlas).r);
        let alpha = 1.0 / (1.0 + f32(frames));
        textureStore(indirect_rw, t.atlas, vec4(vec3_to_rgb9e5(mix(previous, irradiance, alpha)), 0u, 0u, 0u));
    }
    workgroupBarrier();
    if index == 0u && group.x < params.counts.y {
        radiosity_frames[tile_index] = min(frames + 1u, params.counts.w);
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
        // L'albedo non arriva mai a 1, o i rimbalzi divergono (cap. 03 §8).
        let albedo = min(a * a, vec3(0.99));
        let direct = textureLoad(direct_in, t.atlas, 0).rgb;
        let indirect = rgb9e5_to_vec3(textureLoad(indirect_in, t.atlas, 0).r);
        let emissive = textureLoad(cache_emissive, t.atlas, 0).rgb;
        radiance = (direct + indirect) * albedo / PI + emissive;
        // Finita e non negativa (R04-21).
        radiance = select(vec3(0.0), max(radiance, vec3(0.0)), radiance == radiance);
    }
    textureStore(final_out, t.atlas, vec4(radiance, 1.0));
}
