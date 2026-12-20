// `GpuWeatherData` (`weather/gpu.rs`).
struct OxwData {
    // rain, snow, dust, thunder
    precipitation: vec4<f32>,
    // clouds, fog, gusts, 1 when there is a Sky
    sky: vec4<f32>,
    // wetness, puddles, snow cover, dust cover
    surface: vec4<f32>,
    // wind x, wind y (m/s, gust included), gust factor, time in seconds
    wind: vec4<f32>,
    // Shoreline wetness: slope x, slope y, level at origin, wet band height (m)
    shore_wet: vec4<f32>,
}

// `GpuPrecipitationMap` (`weather/depth_map.rs`).
struct OxwMap {
    clip_from_world: mat4x4<f32>,
    world_from_clip: mat4x4<f32>,
    // x 1 when there is a map, y depth range in metres, z side in metres, w texels per side
    info: vec4<f32>,
}
