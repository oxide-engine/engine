// Nuvole volumetriche (vedi `clouds.rs`).
//
// Il raggio di ogni pixel attraversa lo strato fra due sfere concentriche
// alla Terra; in ogni campione:
// - densità: copertura da una fetta larga del rumore, forma Perlin-Worley
//   erosa dal Worley, profilo d'altezza che cambia col tipo di nuvola (bassa e
//   piatta dove la copertura è scarsa, a torre dove è piena) e base irregolare,
//   come il profilo e la "floor variation" di Ultra Dynamic Sky; dettagli sui
//   bordi solo da vicino;
// - sole: sei campioni verso il sole per l'ombra delle nuvole stesse;
//   diffusione singola con la fase a due lobi, multipla come luce quasi
//   uniforme (E / π) che penetra quattro volte di più;
// - cielo: luce uniforme del suo colore in frazione del sole, più chiara in alto;
// - atmosfera: il sole passa per la trasmittanza dell'atmosfera di Bevy (le
//   nuvole si scaldano al tramonto, come in Unreal);
// - integrazione: (1 - exp(-σ·dt)) · luce, come la nebbia d'altezza.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view};
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};
import bevy_pbr::render::mesh_view_bindings as view_bindings;
import bevy_pbr::atmosphere::functions::clamp_to_surface;
import bevy_pbr::atmosphere::bruneton_functions::transmittance_lut_r_mu_to_uv;

struct Clouds {
    // albedo, w = estinzione per metro a densità 1
    color: vec4<f32>,
    // quota della base, spessore, copertura, distanza massima
    layer: vec4<f32>,
    // 1 / grandezza delle forme, 1 / grandezza dei dettagli, forza dei dettagli, campioni
    shape: vec4<f32>,
    // wind along x and y (m/s), sun intensity, multiple scattering
    lighting: vec4<f32>,
    // colore del cielo per la sua intensità (in frazione del sole)
    ambient: vec4<f32>,
    // lato della mappa d'ombra (m), forza delle ombre a terra
    shadow: vec4<f32>,
}

@group(1) @binding(0) var<uniform> clouds: Clouds;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;

@group(1) @binding(2) var noise: texture_3d<f32>;
@group(1) @binding(3) var noise_sampler: sampler;

/// The Earth radius of Bevy's atmosphere: its centre is at (0, 0, −R).
const EARTH_RADIUS: f32 = 6360000.0;
const FRAC_1_4_PI: f32 = 0.07957747154594767;
const FRAC_1_PI: f32 = 0.3183098861837907;
const LIGHT_STEPS: u32 = 6u;
/// Lato in texel della mappa d'ombra (`SHADOW_MAP_SIZE` in `clouds.rs`).
const SHADOW_MAP_SIZE: f32 = 512.0;
const SHADOW_STEPS: u32 = 24u;

fn remap(v: f32, lo: f32, hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    return new_lo + (v - lo) / max(hi - lo, 1e-5) * (new_hi - new_lo);
}

/// Le due intersezioni (ordinate) del raggio con la sfera a quota `h`, o
/// (-1, -1). Calcolate senza R², che in f32 perderebbe i metri.
fn ray_shell(o: vec3<f32>, d: vec3<f32>, h: f32) -> vec2<f32> {
    let b = dot(o, d) + EARTH_RADIUS * d.z;
    let c = dot(o, o) + 2.0 * EARTH_RADIUS * (o.z - h) - h * h;
    let disc = b * b - c;
    if disc < 0.0 {
        return vec2(-1.0);
    }
    let s = sqrt(disc);
    // Forma stabile: q e c / q.
    let q = -(b + select(-s, s, b >= 0.0));
    if abs(q) < 1e-6 {
        return vec2(0.0);
    }
    let t0 = q;
    let t1 = c / q;
    return vec2(min(t0, t1), max(t0, t1));
}

/// Quota sopra la superficie della Terra.
fn altitude(p: vec3<f32>) -> f32 {
    let r = length(vec3(p.x, p.y, p.z + EARTH_RADIUS));
    return (dot(p, p) + 2.0 * EARTH_RADIUS * p.z) / (r + EARTH_RADIUS);
}

/// Densità in [0, 1] a `p`, con `h` la quota relativa nello strato; `detail`
/// è il peso dei dettagli (0 = solo la forma, per l'ombra e da lontano).
fn density(p: vec3<f32>, h: f32, detail: f32) -> f32 {
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    // The noise is read where the wind brought it from, so the clouds go
    // where the wind blows.
    let wind = vec3(-clouds.lighting.xy, 0.0) * globals.time;
    let q = p + wind;
    // The coverage changes from place to place: a large slice of the noise.
    let map = textureSampleLevel(noise, noise_sampler, vec3(q.xy, 0.0) * clouds.shape.x * 0.25 + vec3(0.0, 0.0, 0.5), 0.0);
    let weather = map.r;
    let coverage = saturate(clouds.layer.z * mix(0.5, 1.5, weather));
    // Tipo di nuvola: dove la zona è più nuvolosa i cumuli salgono fino in
    // cima allo strato, altrove restano bassi; la base non è tutta alla
    // stessa quota.
    let top = mix(0.4, 1.0, saturate(weather * 1.5 - 0.25));
    let base_height = saturate(map.g) * 0.1;
    let profile = saturate(remap(h, base_height, base_height + 0.12, 0.0, 1.0)) * saturate(remap(h, top * 0.3, top, 1.0, 0.0));
    // R è la forma già erosa ed equalizzata: la soglia 1 - copertura lascia
    // nuvoloso circa `coverage` del volume.
    let base = textureSampleLevel(noise, noise_sampler, q * clouds.shape.x, 0.0).r * profile;
    var d = saturate(remap(base, 1.0 - coverage, 1.0, 0.0, 1.0)) * coverage;
    if detail <= 0.0 || d <= 0.0 {
        return d;
    }
    // Dettagli: in basso sfilacciati, in alto a cavolfiore.
    let dn = textureSampleLevel(noise, noise_sampler, (q + wind * 0.5) * clouds.shape.y, 0.0);
    let fine = dn.g * 0.625 + dn.b * 0.25 + dn.a * 0.125;
    let erosion = mix(fine, 1.0 - fine, saturate(h * 4.0)) * clouds.shape.z * detail;
    return saturate(remap(d, erosion, 1.0, 0.0, 1.0));
}

fn relative_height(p: vec3<f32>) -> f32 {
    return (altitude(p) - clouds.layer.x) / clouds.layer.y;
}

/// Spessore ottico dal punto verso il sole, dentro lo strato.
fn light_optical_depth(p: vec3<f32>, l: vec3<f32>) -> f32 {
    var tau = 0.0;
    var distance = 0.0;
    for (var j = 0u; j < LIGHT_STEPS; j += 1u) {
        let ds = clouds.layer.y * 0.04 * f32(j + 1u);
        let q = p + l * (distance + 0.5 * ds);
        tau += density(q, relative_height(q), 0.0) * ds;
        distance += ds;
    }
    return tau * clouds.color.w;
}

/// Quanto della luce del sole arriva a `p` attraverso l'atmosfera: arancione
/// al tramonto, zero sotto l'orizzonte. Senza l'atmosfera di Bevy vale 1.
fn sun_transmittance(p: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    var transmittance = vec3(1.0);
    @if(ATMOSPHERE) {
        let atmosphere = view_bindings::atmosphere;
        let position = clamp_to_surface(atmosphere, (atmosphere.world_to_atmosphere * vec4(p, 1.0)).xyz);
        let uv = transmittance_lut_r_mu_to_uv(atmosphere, length(position), dot(l, normalize(position)));
        transmittance = textureSampleLevel(view_bindings::atmosphere_transmittance_texture, view_bindings::atmosphere_transmittance_sampler, uv, 0.0).rgb;
    }
    return transmittance;
}

fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return FRAC_1_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// Due lobi: molto in avanti (l'alone attorno al sole) e un po' indietro.
fn phase(cos_theta: f32, scale: f32) -> f32 {
    return mix(henyey_greenstein(cos_theta, 0.8 * scale), henyey_greenstein(cos_theta, -0.3 * scale), 0.3);
}

/// The centre (x, y) of the shadow map: the camera, in steps of one texel so
/// the shadow does not shimmer when the camera moves.
fn shadow_map_center() -> vec2<f32> {
    let texel = clouds.shadow.x / SHADOW_MAP_SIZE;
    return floor(view.world_position.xy / texel) * texel;
}

/// The shadow map of the clouds: a square around the camera on the z = 0
/// plane; every texel says how much sunlight crosses the layer along the ray
/// that goes from there to the sun. It is read by carrying a point along the
/// sun onto the same plane (`cloud_shadows.wesl`).
@fragment
fn shadow_map(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    if lights.n_directional_lights == 0u {
        return vec4(1.0);
    }
    let l = lights.directional_lights[0].direction_to_light.xyz;
    if l.z <= 0.01 {
        return vec4(1.0);
    }
    let q = shadow_map_center() + (in.uv - 0.5) * clouds.shadow.x;
    let o = vec3(q, 0.0);
    let t0 = max(ray_shell(o, l, clouds.layer.x).y, 0.0);
    let t1 = ray_shell(o, l, clouds.layer.x + clouds.layer.y).y;
    if t1 <= t0 {
        return vec4(1.0);
    }
    let dt = (t1 - t0) / f32(SHADOW_STEPS);
    var tau = 0.0;
    for (var i = 0u; i < SHADOW_STEPS; i += 1u) {
        let p = o + l * (t0 + (f32(i) + 0.5) * dt);
        tau += density(p, relative_height(p), 0.0) * dt;
    }
    return vec4(exp(-tau * clouds.color.w));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let frag = in.position;
    let camera = view.world_position;
    let ndc = frag_coord_to_ndc(vec4(frag.xy, 1.0, 1.0)).xy;
    let direction = normalize(position_ndc_to_world(vec3(ndc, 1.0)) - camera);

    // Il tratto del raggio dentro lo strato.
    let bottom = clouds.layer.x;
    let top = bottom + clouds.layer.y;
    let height = altitude(camera);
    let inner = ray_shell(camera, direction, bottom);
    let outer = ray_shell(camera, direction, top);
    var t_start = 0.0;
    var t_end = 0.0;
    if height < bottom {
        t_start = inner.y;
        t_end = outer.y;
    } else if height > top {
        t_start = outer.x;
        t_end = select(outer.y, inner.x, inner.x > 0.0);
    } else {
        t_end = select(outer.y, inner.x, inner.x > 0.0);
    }
    t_start = max(t_start, 0.0);
    // Davanti alla geometria vicina non ci sono nuvole.
    let depth = textureLoad(depth_texture, vec2<i32>(frag.xy), 0);
    if depth > 0.0 {
        t_end = min(t_end, distance(position_ndc_to_world(vec3(ndc, depth)), camera));
    }
    let max_distance = clouds.layer.w;
    t_end = min(t_end, max_distance);
    if t_end <= t_start {
        return vec4(0.0);
    }

    let steps = u32(clouds.shape.w);
    let dt = (t_end - t_start) / f32(steps);
    let jitter = interleaved_gradient_noise(frag.xy, globals.frame_count);

    let has_sun = lights.n_directional_lights > 0u;
    var sun_color = vec3(0.0);
    var sun_direction = vec3(0.0, 0.0, 1.0);
    // Il cielo come radianza uniforme: una frazione dell'illuminamento del sole / π.
    var sky = vec3(0.0);
    if has_sun {
        let light = &lights.directional_lights[0];
        let sun = (*light).color.rgb * view.exposure;
        sun_color = sun * clouds.lighting.z;
        sun_direction = (*light).direction_to_light.xyz;
        sky = sun * clouds.ambient.rgb * FRAC_1_PI;
    }
    let cos_theta = dot(direction, sun_direction);
    // L'atmosfera fra il sole e lo strato, presa all'ingresso del raggio: il
    // cielo che illumina le nuvole si spegne con lo stesso ritmo, senza
    // cambiare colore.
    let entry = camera + direction * t_start;
    let atmosphere = sun_transmittance(entry, sun_direction);
    sun_color *= atmosphere;
    sky *= dot(atmosphere, vec3(0.2126, 0.7152, 0.0722));

    var transmittance = 1.0;
    var light = vec3(0.0);
    var weighted_distance = 0.0;
    // Nel vuoto passi doppi e solo la forma (la "conservative density" delle
    // nuvole di Unreal); appena si entra in una nuvola un passo indietro e poi
    // passi fini con i dettagli.
    var t = t_start + jitter * dt;
    var empty = 0u;
    for (var i = 0u; i < steps * 2u && t < t_end; i += 1u) {
        let p = camera + direction * t;
        let h = relative_height(p);
        if empty >= 3u {
            if density(p, h, 0.0) <= 0.001 {
                t += 2.0 * dt;
                continue;
            }
            empty = 0u;
            t = max(t - dt, t_start);
            continue;
        }
        // I dettagli si vedono solo da vicino: da lontano farebbero rumore.
        let d = density(p, h, 1.0 - smoothstep(0.2 * max_distance, 0.5 * max_distance, t));
        if d <= 0.001 {
            empty += 1u;
            t += dt;
            continue;
        }
        empty = 0u;
        let sigma = clouds.color.w * d;
        var incoming = sky * mix(0.5, 1.0, saturate(h));
        if has_sun {
            let tau = light_optical_depth(p, sun_direction);
            // Diffusione singola: la fase a due lobi, attenuata da tutta la nuvola.
            let single = phase(cos_theta, 1.0) * exp(-tau);
            // Multipla: dentro una nuvola spessa la luce arriva quasi uniforme
            // (radianza dell'ordine di E / π) e si spegne molto più lentamente.
            let multiple = clouds.lighting.w * FRAC_1_PI * exp(-tau * 0.25);
            incoming += sun_color * (single + multiple);
        }
        let step_transmittance = exp(-sigma * dt);
        let absorbed = transmittance * (1.0 - step_transmittance);
        light += absorbed * incoming;
        weighted_distance += absorbed * t;
        transmittance *= step_transmittance;
        if transmittance < 0.01 {
            break;
        }
        t += dt;
    }
    let coverage = 1.0 - transmittance;
    if coverage <= 0.0 {
        return vec4(0.0);
    }
    // Lontano le nuvole sfumano nel cielo invece di finire di colpo.
    let fade = 1.0 - smoothstep(0.5 * max_distance, max_distance, weighted_distance / coverage);
    return vec4(light * clouds.color.rgb * fade, coverage * fade);
}
