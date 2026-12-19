// The surface pass of the weather (`weather/surface.rs`): wet, puddles, ripples,
// streaks, snow and dust written into the G-buffer before the lighting.
//
// Wet surfaces follow Lagarde's model (Water drop 3b): porosity is estimated from
// roughness and metalness, a porous surface darkens as it soaks, every surface gets
// smoother. All patterns are procedural.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;
import bevy_render::utils::{octahedral_encode, octahedral_decode};
import bevy_pbr::deferred::types::{
    unpack_24bit_normal, unpack_flags, pack_24bit_normal_and_flags, unpack_unorm4x8_, pack_unorm4x8_, DEFERRED_FLAGS_UNLIT_BIT,
};

struct WeatherData {
    /// rain, snow, dust, thunder
    precipitation: vec4<f32>,
    /// clouds, fog, gusts, active
    sky: vec4<f32>,
    /// wetness, puddles, snow cover, dust cover
    surface: vec4<f32>,
    /// wind x, wind y, gust, time
    wind: vec4<f32>,
    /// Shoreline wetness: slope x, slope y, level at origin, wet band height (m)
    shore_wet: vec4<f32>,
}

struct PrecipitationMap {
    clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    /// x 1 when there is a map, y depth range in metres, z side in metres, w texels per side.
    info: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var gbuffer: texture_2d<u32>;
@group(0) @binding(2) var depth_texture: texture_depth_2d;
@group(0) @binding(3) var<uniform> weather: WeatherData;
@group(0) @binding(4) var precip_depth: texture_2d<f32>;
@group(0) @binding(5) var<uniform> precip: PrecipitationMap;

/// A material that looks after the weather itself (Weather: None or Custom).
const DEFERRED_FLAGS_WEATHER_HANDLED_BIT: u32 = 8u;

/// The G-buffer as it is, into the copy.
@fragment
fn copy(in: FullscreenVertexOutput) -> @location(0) vec4<u32> {
    return textureLoad(gbuffer, vec2<i32>(in.position.xy), 0);
}

// ---------------------------------------------------------------------------
// Noise.

fn hash2(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn hash22(p: vec2<f32>) -> vec2<f32> {
    return vec2(hash2(p), hash2(p + vec2(17.3, 41.9)));
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2(1.0, 0.0));
    let c = hash2(i + vec2(0.0, 1.0));
    let d = hash2(i + vec2(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn fbm(p: vec2<f32>) -> f32 {
    return value_noise(p) * 0.6 + value_noise(p * 2.3 + 7.1) * 0.3 + value_noise(p * 5.1 + 3.7) * 0.1;
}

// ---------------------------------------------------------------------------
// Cover: whether the rain reaches a point (the precipitation map).

fn map_uv(world: vec3<f32>) -> vec3<f32> {
    let clip = precip.clip_from_world * vec4(world, 1.0);
    let ndc = clip.xyz / clip.w;
    return vec3(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, ndc.z);
}

/// 1 in the open, 0 under a roof; soft at the edges of the cover.
fn open_sky(world: vec3<f32>, normal: vec3<f32>) -> f32 {
    if precip.info.x < 0.5 {
        return 1.0;
    }
    // Lifted a little along the normal, so a surface does not cover itself.
    let m = map_uv(world + normal * 0.08);
    if any(m.xy <= vec2(0.0)) || any(m.xy >= vec2(1.0)) {
        return 1.0;
    }
    let size = vec2<i32>(textureDimensions(precip_depth));
    let center = vec2<i32>(m.xy * vec2<f32>(size));
    // Half a metre of tolerance, in the depth of the map.
    let bias = 0.5 / max(precip.info.y, 1.0);
    var open = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let texel = clamp(center + vec2(x, y), vec2(0), size - 1);
            let surface = textureLoad(precip_depth, texel, 0).x;
            // Reverse-Z: a surface nearer to the sky than the point covers it.
            open += select(1.0, 0.0, surface > m.z + bias);
        }
    }
    // Near the edge of the map the cover fades into open sky.
    let edge = min(min(m.x, m.y), min(1.0 - m.x, 1.0 - m.y));
    return mix(1.0, open / 9.0, smoothstep(0.0, 0.05, edge));
}

// ---------------------------------------------------------------------------
// The effects. Exposed so the material nodes can reuse them (Wet Surface, Snow Surface).

struct Surface {
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    normal: vec3<f32>,
}

/// Rough non-metals are porous: they darken when wet.
fn porosity(s: Surface) -> f32 {
    return saturate((s.roughness - 0.35) / 0.5) * (1.0 - s.metallic);
}

fn wet_surface(s_in: Surface, wet: f32) -> Surface {
    var s = s_in;
    if wet <= 0.0 {
        return s;
    }
    let p = porosity(s);
    // A soaked porous surface keeps about a third of its colour (water fills the pores).
    s.albedo *= mix(1.0, mix(0.85, 0.35, p), wet);
    // Water smooths every surface; a porous one keeps some of its grain.
    s.roughness = mix(s.roughness, mix(0.08, 0.3, p) * min(s.roughness * 2.0, 1.0), wet);
    return s;
}

/// Puddles fill the hollows of the ground as `level` grows.
fn puddle_mask(world: vec3<f32>, normal: vec3<f32>, level: f32) -> f32 {
    let up = smoothstep(0.9, 0.97, normal.z);
    if up <= 0.0 || level <= 0.0 {
        return 0.0;
    }
    let n = fbm(world.xy * 0.35);
    let threshold = level * 0.8;
    return up * (1.0 - smoothstep(threshold - 0.05, threshold + 0.02, n));
}

/// Rings of drops on standing water: the slope of the rings at a point.
fn ripples(world: vec2<f32>, time: f32, rain: f32) -> vec2<f32> {
    var slope = vec2(0.0);
    let cell_size = 0.35;
    for (var layer = 0; layer < 3; layer++) {
        let offset = vec2(f32(layer) * 0.37, f32(layer) * 0.71);
        let p = world / cell_size + offset;
        let cell = floor(p);
        let jitter = hash22(cell + f32(layer) * 13.0);
        let center = cell + 0.25 + jitter * 0.5;
        let speed = 1.1 + jitter.x * 0.6;
        let phase = fract(time * speed + jitter.y);
        // Fewer rings in a drizzle.
        if hash2(cell + floor(time * speed + jitter.y) * 3.1) > rain * 1.2 {
            continue;
        }
        let d = p - center;
        let dist = length(d);
        let radius = phase * 0.45;
        let x = dist - radius;
        let ring = sin(x * 40.0) * exp(-x * x * 120.0) * (1.0 - phase) * (1.0 - phase);
        slope += select(vec2(0.0), d / dist, dist > 1e-4) * ring;
    }
    return slope;
}

fn snow_surface(s_in: Surface, world: vec3<f32>, cover: f32) -> Surface {
    var s = s_in;
    if cover <= 0.0 {
        return s;
    }
    // Facing up gets white first; the slope that holds snow drops as the cover grows.
    let n = fbm(world.xy * 0.8) - 0.5;
    let facing = s.normal.z + n * 0.25;
    let threshold = 1.05 - cover * 0.95;
    let amount = smoothstep(threshold, threshold + 0.12, facing) * smoothstep(0.0, 0.15, cover);
    if amount <= 0.0 {
        return s;
    }
    s.albedo = mix(s.albedo, vec3(0.86, 0.88, 0.92), amount);
    s.roughness = mix(s.roughness, 0.55, amount);
    s.metallic = mix(s.metallic, 0.0, amount);
    // A sparkle: tiny tilted facets.
    let facet = hash22(floor(world.xy * 60.0)) - 0.5;
    s.normal = normalize(mix(s.normal, normalize(vec3(0.0, 0.0, 1.0) + vec3(facet * 0.35, 0.0)), amount * 0.6));
    return s;
}

fn dust_surface(s_in: Surface, world: vec3<f32>, cover: f32) -> Surface {
    var s = s_in;
    let amount = cover * smoothstep(0.2, 0.7, s.normal.z) * (0.55 + 0.45 * fbm(world.xy * 0.6));
    if amount <= 0.0 {
        return s;
    }
    s.albedo = mix(s.albedo, vec3(0.55, 0.43, 0.3), amount * 0.65);
    s.roughness = mix(s.roughness, 1.0, amount * 0.7);
    return s;
}

// ---------------------------------------------------------------------------

@fragment
fn apply(in: FullscreenVertexOutput) -> @location(0) vec4<u32> {
    let pixel = vec2<i32>(in.position.xy);
    var g = textureLoad(gbuffer, pixel, 0);
    let depth = textureLoad(depth_texture, pixel, 0);
    if depth <= 0.0 {
        // The sky.
        discard;
    }
    let flags = unpack_flags(g.a);
    if (flags & (DEFERRED_FLAGS_UNLIT_BIT | DEFERRED_FLAGS_WEATHER_HANDLED_BIT)) != 0u {
        discard;
    }
    let ndc = vec2(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    let world_h = view.world_from_clip * vec4(ndc, depth, 1.0);
    let world = world_h.xyz / world_h.w;

    let base_rough = unpack_unorm4x8_(g.r);
    var props = unpack_unorm4x8_(g.b);
    var s: Surface;
    s.albedo = pow(base_rough.rgb, vec3(2.2));
    s.roughness = base_rough.a;
    s.metallic = props.g;
    s.normal = octahedral_decode(unpack_24bit_normal(g.a));

    let weather_active = weather.sky.w > 0.5;
    let rain = select(0.0, weather.precipitation.x, weather_active);
    let time = weather.wind.w;
    let open = select(1.0, open_sky(world, s.normal), weather_active);
    // Walls get less rain than the ground.
    let exposure = open * mix(0.55, 1.0, saturate(s.normal.z * 2.0 + 0.5));

    // Shoreline wetness: dark, smooth wet band on beaches, rocks, banks and
    // hulls near and below the waterline (works even in clear weather).
    var shore_w = 0.0;
    if weather.shore_wet.w > 0.002 {
        let water_z = weather.shore_wet.z + dot(world.xy, weather.shore_wet.xy);
        let wave_band = weather.shore_wet.w * (0.65 + 0.55 * fbm(world.xy * 0.35 + vec2(0.0, time * 0.04)));
        let above = world.z - water_z;
        shore_w = (1.0 - smoothstep(-0.08, wave_band, above)) * mix(0.75, 1.0, saturate(s.normal.z * 0.5 + 0.5));
    }

    // Wet, puddles and ripples.
    let weather_wet = select(0.0, weather.surface.x * exposure, weather_active);
    let wet = max(weather_wet, shore_w);
    s = wet_surface(s, wet);
    let puddle = select(0.0, puddle_mask(world, s.normal, weather.surface.y * open), weather_active);
    if puddle > 0.0 {
        s.normal = normalize(mix(s.normal, vec3(0.0, 0.0, 1.0), puddle));
        s.roughness = mix(s.roughness, 0.02, puddle);
        s.albedo *= mix(1.0, 0.7, puddle * porosity(s));
    }
    if rain > 0.01 && open > 0.0 {
        let flat_wet = smoothstep(0.9, 0.98, s.normal.z) * max(puddle, wet * 0.35);
        if flat_wet > 0.0 {
            let slope = ripples(world.xy, time, rain) * flat_wet * open * 0.6;
            s.normal = normalize(s.normal + vec3(slope, 0.0));
        }
        // Streaks running down steep surfaces.
        let steep = 1.0 - saturate(abs(s.normal.z) * 1.6);
        if steep > 0.0 {
            let along = vec2(dot(world.xy, vec2(0.7, 0.7)) * 9.0, world.z * 1.2 + time * 1.4);
            let streak = smoothstep(0.55, 0.85, value_noise(along));
            s.roughness = mix(s.roughness, s.roughness * 0.35, streak * steep * rain * exposure);
        }
    }

    // Snow and dust lie on what faces up, in the open.
    if weather_active {
        s = snow_surface(s, world, weather.surface.z * open);
        s = dust_surface(s, world, weather.surface.w * open);
    }

    g.r = pack_unorm4x8_(vec4(pow(max(s.albedo, vec3(0.0)), vec3(1.0 / 2.2)), saturate(s.roughness)));
    props.g = saturate(s.metallic);
    g.b = pack_unorm4x8_(props);
    g.a = pack_24bit_normal_and_flags(octahedral_encode(normalize(s.normal)), flags);
    return g;
}
