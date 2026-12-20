// The weather for the shaders: its data and what it does to a surface.
//
// Plain WGSL without bindings, put by `weather/shader.rs` into the surface pass and by
// the material graph (its Weather nodes) into the materials, so a material that looks
// after the weather itself looks like the ones that do not. Whoever includes it
// declares three variables:
//
//   oxw_data: OxwData          the weather of the view
//   oxw_map: OxwMap            the precipitation map and its matrices
//   oxw_map_depth              its depth, texture_2d<f32>
//
// Wet surfaces follow Lagarde's model (Water drop 3b): porosity is estimated from
// roughness and metalness, a porous surface darkens as it soaks, every surface gets
// smoother. All patterns are procedural.

struct OxwSurface {
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    // In the world, normalized.
    normal: vec3<f32>,
}

// ---------------------------------------------------------------------------
// Noise.

fn oxw_hash2(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn oxw_hash22(p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(oxw_hash2(p), oxw_hash2(p + vec2<f32>(17.3, 41.9)));
}

fn oxw_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = oxw_hash2(i);
    let b = oxw_hash2(i + vec2<f32>(1.0, 0.0));
    let c = oxw_hash2(i + vec2<f32>(0.0, 1.0));
    let d = oxw_hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn oxw_fbm(p: vec2<f32>) -> f32 {
    return oxw_noise(p) * 0.6 + oxw_noise(p * 2.3 + 7.1) * 0.3 + oxw_noise(p * 5.1 + 3.7) * 0.1;
}

// ---------------------------------------------------------------------------
// The weather at a point.

// There is a Sky in the level: without one only the shore of the water wets.
fn oxw_active() -> bool {
    return oxw_data.sky.w > 0.5;
}

fn oxw_map_uv(world: vec3<f32>) -> vec3<f32> {
    let clip = oxw_map.clip_from_world * vec4<f32>(world, 1.0);
    let ndc = clip.xyz / clip.w;
    return vec3<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, ndc.z);
}

// 1 in the open, 0 under a roof; soft at the edges of the cover.
fn oxw_open_sky(world: vec3<f32>, normal: vec3<f32>) -> f32 {
    if oxw_map.info.x < 0.5 {
        return 1.0;
    }
    // Lifted a little along the normal, so a surface does not cover itself.
    let m = oxw_map_uv(world + normal * 0.08);
    if any(m.xy <= vec2<f32>(0.0)) || any(m.xy >= vec2<f32>(1.0)) {
        return 1.0;
    }
    let size = vec2<i32>(textureDimensions(oxw_map_depth));
    let center = vec2<i32>(m.xy * vec2<f32>(size));
    // Half a metre of tolerance, in the depth of the map.
    let bias = 0.5 / max(oxw_map.info.y, 1.0);
    var open = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let texel = clamp(center + vec2<i32>(x, y), vec2<i32>(0), size - 1);
            let surface = textureLoad(oxw_map_depth, texel, 0).x;
            // Reverse-Z: a surface nearer to the sky than the point covers it.
            open += select(1.0, 0.0, surface > m.z + bias);
        }
    }
    // Near the edge of the map the cover fades into open sky.
    let edge = min(min(m.x, m.y), min(1.0 - m.x, 1.0 - m.y));
    return mix(1.0, open / 9.0, smoothstep(0.0, 0.05, edge));
}

// The wet band the water leaves on beaches, rocks, banks and hulls near and below
// the waterline; it is there in clear weather too.
fn oxw_shore(world: vec3<f32>, normal: vec3<f32>) -> f32 {
    if oxw_data.shore_wet.w <= 0.002 {
        return 0.0;
    }
    let water_z = oxw_data.shore_wet.z + dot(world.xy, oxw_data.shore_wet.xy);
    let wave_band = oxw_data.shore_wet.w * (0.65 + 0.55 * oxw_fbm(world.xy * 0.35 + vec2<f32>(0.0, oxw_data.wind.w * 0.04)));
    let above = world.z - water_z;
    return (1.0 - smoothstep(-0.08, wave_band, above)) * mix(0.75, 1.0, saturate(normal.z * 0.5 + 0.5));
}

// Where the wind blows towards, on the ground (+X in a calm).
fn oxw_wind_direction() -> vec3<f32> {
    let wind = oxw_data.wind.xy;
    let speed = length(wind);
    return vec3<f32>(select(vec2<f32>(1.0, 0.0), wind / max(speed, 1e-4), speed > 1e-3), 0.0);
}

// How hard the wind shakes the plants: 0 in a calm, 1 in a fresh breeze (8 m/s).
fn oxw_wind_strength() -> f32 {
    return min(length(oxw_data.wind.xy) / 8.0, 3.0);
}

// ---------------------------------------------------------------------------
// Wet.

// Rough non-metals are porous: they darken when wet.
fn oxw_porosity(s: OxwSurface) -> f32 {
    return saturate((s.roughness - 0.35) / 0.5) * (1.0 - s.metallic);
}

// `wet` of 0–1 on a surface of `porosity`.
fn oxw_soak(s_in: OxwSurface, wet: f32, porosity: f32) -> OxwSurface {
    var s = s_in;
    if wet <= 0.0 {
        return s;
    }
    // A soaked porous surface keeps about a third of its colour (water fills the pores).
    s.albedo *= mix(1.0, mix(0.85, 0.35, porosity), wet);
    // Water smooths every surface; a porous one keeps some of its grain.
    s.roughness = mix(s.roughness, mix(0.08, 0.3, porosity) * min(s.roughness * 2.0, 1.0), wet);
    return s;
}

// How much standing water: the places lower than the level that grows with `level`.
// `height` is the height of the ground, 0–1; below 0 it comes from noise.
fn oxw_puddle(world: vec3<f32>, normal: vec3<f32>, level: f32, height: f32) -> f32 {
    let up = smoothstep(0.9, 0.97, normal.z);
    if up <= 0.0 || level <= 0.0 {
        return 0.0;
    }
    let n = select(height, oxw_fbm(world.xy * 0.35), height < 0.0);
    // Without a height the water never covers more than about half of the ground: more
    // would be a lake. A material that gives its height knows what stays out of it.
    let threshold = level * select(0.8, 0.5, height < 0.0);
    return up * (1.0 - smoothstep(threshold - 0.05, threshold + 0.02, n));
}

// Rings of drops on standing water: the slope of the rings at a point.
fn oxw_ripples(world: vec2<f32>, time: f32, rain: f32) -> vec2<f32> {
    var slope = vec2<f32>(0.0);
    let cell_size = 0.35;
    for (var layer = 0; layer < 3; layer++) {
        let offset = vec2<f32>(f32(layer) * 0.37, f32(layer) * 0.71);
        let p = world / cell_size + offset;
        let cell = floor(p);
        let jitter = oxw_hash22(cell + f32(layer) * 13.0);
        let center = cell + 0.25 + jitter * 0.5;
        let speed = 1.1 + jitter.x * 0.6;
        let phase = fract(time * speed + jitter.y);
        // Fewer rings in a drizzle.
        if oxw_hash2(cell + floor(time * speed + jitter.y) * 3.1) > rain * 1.2 {
            continue;
        }
        let d = p - center;
        let dist = length(d);
        let radius = phase * 0.45;
        let x = dist - radius;
        let ring = sin(x * 40.0) * exp(-x * x * 120.0) * (1.0 - phase) * (1.0 - phase);
        slope += select(vec2<f32>(0.0), d / max(dist, 1e-4), dist > 1e-4) * ring;
    }
    return slope;
}

// All that water does to a surface: wet, puddles, rings of the drops, streaks on the
// walls. `height` and `porosity` below 0 are worked out here; `open` is the sky above
// the point and `amount` scales everything.
fn oxw_rained(s_in: OxwSurface, world: vec3<f32>, open: f32, height: f32, porosity_in: f32, amount: f32) -> OxwSurface {
    var s = s_in;
    let on = select(0.0, 1.0, oxw_active());
    let rain = oxw_data.precipitation.x * on * amount;
    let time = oxw_data.wind.w;
    let porosity = select(porosity_in, oxw_porosity(s), porosity_in < 0.0);
    // Walls get less rain than the ground.
    let exposure = open * mix(0.55, 1.0, saturate(s.normal.z * 2.0 + 0.5));
    let wet = max(oxw_data.surface.x * exposure * on, oxw_shore(world, s.normal)) * amount;
    s = oxw_soak(s, wet, porosity);
    let puddle = oxw_puddle(world, s.normal, oxw_data.surface.y * open * on * amount, height);
    if puddle > 0.0 {
        s.normal = normalize(mix(s.normal, vec3<f32>(0.0, 0.0, 1.0), puddle));
        s.roughness = mix(s.roughness, 0.02, puddle);
        s.albedo *= mix(1.0, 0.7, puddle * porosity);
    }
    if rain > 0.01 && open > 0.0 {
        let flat_wet = smoothstep(0.9, 0.98, s.normal.z) * max(puddle, wet * 0.35);
        if flat_wet > 0.0 {
            let slope = oxw_ripples(world.xy, time, rain) * flat_wet * open * 0.6;
            s.normal = normalize(s.normal + vec3<f32>(slope, 0.0));
        }
        // Streaks running down steep surfaces.
        let steep = 1.0 - saturate(abs(s.normal.z) * 1.6);
        if steep > 0.0 {
            let along = vec2<f32>(dot(world.xy, vec2<f32>(0.7, 0.7)) * 9.0, world.z * 1.2 + time * 1.4);
            let streak = smoothstep(0.55, 0.85, oxw_noise(along));
            s.roughness = mix(s.roughness, s.roughness * 0.35, streak * steep * rain * exposure);
        }
    }
    return s;
}

// ---------------------------------------------------------------------------
// Snow and dust lie on what faces up.

// How white a surface is, 0–1, under a cover of `cover`.
fn oxw_snow_amount(world: vec3<f32>, normal: vec3<f32>, cover: f32) -> f32 {
    if cover <= 0.0 {
        return 0.0;
    }
    // Facing up gets white first; the slope that holds snow drops as the cover grows.
    let n = oxw_fbm(world.xy * 0.8) - 0.5;
    let facing = normal.z + n * 0.25;
    let threshold = 1.05 - cover * 0.95;
    return smoothstep(threshold, threshold + 0.12, facing) * smoothstep(0.0, 0.15, cover);
}

fn oxw_snowed(s_in: OxwSurface, world: vec3<f32>, amount: f32) -> OxwSurface {
    var s = s_in;
    if amount <= 0.0 {
        return s;
    }
    s.albedo = mix(s.albedo, vec3<f32>(0.86, 0.88, 0.92), amount);
    s.roughness = mix(s.roughness, 0.55, amount);
    s.metallic = mix(s.metallic, 0.0, amount);
    // A sparkle: tiny tilted facets.
    let facet = oxw_hash22(floor(world.xy * 60.0)) - 0.5;
    s.normal = normalize(mix(s.normal, normalize(vec3<f32>(facet * 0.35, 1.0)), amount * 0.6));
    return s;
}

fn oxw_dusted(s_in: OxwSurface, world: vec3<f32>, cover: f32) -> OxwSurface {
    var s = s_in;
    let amount = cover * smoothstep(0.2, 0.7, s.normal.z) * (0.55 + 0.45 * oxw_fbm(world.xy * 0.6));
    if amount <= 0.0 {
        return s;
    }
    s.albedo = mix(s.albedo, vec3<f32>(0.55, 0.43, 0.3), amount * 0.65);
    s.roughness = mix(s.roughness, 1.0, amount * 0.7);
    return s;
}
