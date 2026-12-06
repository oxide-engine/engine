// Nuvole volumetriche (vedi `clouds.rs`).
//
// Il raggio di ogni pixel attraversa lo strato fra due sfere concentriche
// alla Terra; in ogni campione:
// - densità: copertura da una fetta larga del rumore, forma Perlin-Worley
//   erosa dal Worley, profilo d'altezza da cumulo, dettagli sui bordi;
// - sole: sei campioni verso il sole per l'ombra delle nuvole stesse, fase a
//   due lobi, tre ottave di diffusione multipla (Hillaire 2016);
// - cielo: luce uniforme in frazione del sole, più chiara in alto;
// - integrazione: (1 - exp(-σ·dt)) · luce, come la nebbia d'altezza.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view};
import bevy_pbr::render::utils::interleaved_gradient_noise;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};

struct Clouds {
    // albedo, w = estinzione per metro a densità 1
    color: vec4<f32>,
    // quota della base, spessore, copertura, distanza massima
    layer: vec4<f32>,
    // 1 / grandezza delle forme, 1 / grandezza dei dettagli, forza dei dettagli, campioni
    shape: vec4<f32>,
    // vento x, vento z (m/s), intensità del sole, cielo in frazione del sole
    lighting: vec4<f32>,
}

@group(1) @binding(0) var<uniform> clouds: Clouds;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;

@group(1) @binding(2) var noise: texture_3d<f32>;
@group(1) @binding(3) var noise_sampler: sampler;

/// Il raggio della Terra dell'atmosfera di Bevy: centro a (0, −R, 0).
const EARTH_RADIUS: f32 = 6360000.0;
const FRAC_1_4_PI: f32 = 0.07957747154594767;
const FRAC_1_PI: f32 = 0.3183098861837907;
const LIGHT_STEPS: u32 = 6u;

fn remap(v: f32, lo: f32, hi: f32, new_lo: f32, new_hi: f32) -> f32 {
    return new_lo + (v - lo) / max(hi - lo, 1e-5) * (new_hi - new_lo);
}

/// Le due intersezioni (ordinate) del raggio con la sfera a quota `h`, o
/// (-1, -1). Calcolate senza R², che in f32 perderebbe i metri.
fn ray_shell(o: vec3<f32>, d: vec3<f32>, h: f32) -> vec2<f32> {
    let b = dot(o, d) + EARTH_RADIUS * d.y;
    let c = dot(o, o) + 2.0 * EARTH_RADIUS * (o.y - h) - h * h;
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
    let r = length(vec3(p.x, p.y + EARTH_RADIUS, p.z));
    return (dot(p, p) + 2.0 * EARTH_RADIUS * p.y) / (r + EARTH_RADIUS);
}

/// Densità in [0, 1] a `p`, con `h` la quota relativa nello strato.
fn density(p: vec3<f32>, h: f32, detail: bool) -> f32 {
    if h <= 0.0 || h >= 1.0 {
        return 0.0;
    }
    let wind = vec3(clouds.lighting.x, 0.0, clouds.lighting.y) * globals.time;
    let q = p + wind;
    // La copertura cambia da zona a zona: una fetta del rumore a scala larga.
    let weather = textureSampleLevel(noise, noise_sampler, vec3(q.x, 0.0, q.z) * clouds.shape.x * 0.25 + vec3(0.0, 0.5, 0.0), 0.0).r;
    let coverage = saturate(clouds.layer.z * mix(0.5, 1.5, weather));
    // Cumulo: base arrotondata, cima che si assottiglia.
    let profile = saturate(remap(h, 0.0, 0.12, 0.0, 1.0)) * saturate(remap(h, 0.3, 1.0, 1.0, 0.0));
    let n = textureSampleLevel(noise, noise_sampler, q * clouds.shape.x, 0.0);
    let worley = n.g * 0.625 + n.b * 0.25 + n.a * 0.125;
    let base = remap(n.r, worley - 1.0, 1.0, 0.0, 1.0) * profile;
    var d = saturate(remap(base, 1.0 - coverage, 1.0, 0.0, 1.0)) * coverage;
    if !detail || d <= 0.0 {
        return d;
    }
    // Dettagli: in basso sfilacciati, in alto a cavolfiore.
    let dn = textureSampleLevel(noise, noise_sampler, (q + wind * 0.5) * clouds.shape.y, 0.0);
    let fine = dn.g * 0.625 + dn.b * 0.25 + dn.a * 0.125;
    let erosion = mix(fine, 1.0 - fine, saturate(h * 4.0)) * clouds.shape.z;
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
        tau += density(q, relative_height(q), false) * ds;
        distance += ds;
    }
    return tau * clouds.color.w;
}

fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let denom = 1.0 + g * g - 2.0 * g * cos_theta;
    return FRAC_1_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// Due lobi: molto in avanti (l'alone attorno al sole) e un po' indietro.
fn phase(cos_theta: f32, scale: f32) -> f32 {
    return mix(henyey_greenstein(cos_theta, 0.8 * scale), henyey_greenstein(cos_theta, -0.3 * scale), 0.3);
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
    var sun_direction = vec3(0.0, 1.0, 0.0);
    // Il cielo come radianza uniforme: una frazione dell'illuminamento del sole / π.
    var sky = vec3(0.0);
    if has_sun {
        let light = &lights.directional_lights[0];
        let sun = (*light).color.rgb * view.exposure;
        sun_color = sun * clouds.lighting.z;
        sun_direction = (*light).direction_to_light.xyz;
        sky = sun * clouds.lighting.w * FRAC_1_PI;
    }
    let cos_theta = dot(direction, sun_direction);

    var transmittance = 1.0;
    var light = vec3(0.0);
    var weighted_distance = 0.0;
    for (var i = 0u; i < steps; i += 1u) {
        let t = t_start + (f32(i) + jitter) * dt;
        let p = camera + direction * t;
        let h = relative_height(p);
        let d = density(p, h, true);
        if d <= 0.001 {
            continue;
        }
        let sigma = clouds.color.w * d;
        var incoming = sky * mix(0.5, 1.0, saturate(h));
        if has_sun {
            let tau = light_optical_depth(p, sun_direction);
            // Diffusione multipla: ottave sempre più deboli, più penetranti e meno direzionali.
            var scattered = 0.0;
            var a = 1.0;
            var b = 1.0;
            var c = 1.0;
            for (var k = 0u; k < 3u; k += 1u) {
                scattered += a * exp(-tau * b) * phase(cos_theta, c);
                a *= 0.5;
                b *= 0.5;
                c *= 0.5;
            }
            incoming += sun_color * scattered;
        }
        let step_transmittance = exp(-sigma * dt);
        let absorbed = transmittance * (1.0 - step_transmittance);
        light += absorbed * incoming;
        weighted_distance += absorbed * t;
        transmittance *= step_transmittance;
        if transmittance < 0.01 {
            break;
        }
    }
    let coverage = 1.0 - transmittance;
    if coverage <= 0.0 {
        return vec4(0.0);
    }
    // Lontano le nuvole sfumano nel cielo invece di finire di colpo.
    let fade = 1.0 - smoothstep(0.5 * max_distance, max_distance, weighted_distance / coverage);
    return vec4(light * clouds.color.rgb * fade, coverage * fade);
}
