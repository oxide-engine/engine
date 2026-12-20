// Heavy rain beyond the drops around the camera (`weather/far_rain.rs`): two sheets of
// streaks on cylinders around the view, hidden by what is nearer than they are.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_render::view::View;

struct FarRain {
    /// The light on the rain, not exposed yet.
    light: vec3<f32>,
    /// How much of it there is, 0–1.
    amount: f32,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var depth_texture: texture_depth_2d;
@group(0) @binding(2) var<uniform> oxw_data: OxwData;
@group(0) @binding(3) var oxw_map_depth: texture_2d<f32>;
@group(0) @binding(4) var<uniform> oxw_map: OxwMap;
@group(0) @binding(5) var<uniform> rain: FarRain;

//<weather>

/// How fast the rain falls, m/s.
const FALL: f32 = 9.0;

/// The streaks of a sheet at `radius` metres: how much rain the ray crosses there.
fn sheet(dir: vec3<f32>, radius: f32, width: f32, length_: f32, seed: f32) -> f32 {
    let flat_ = normalize(dir.xy);
    // Metres along the circle and in height, at the camera's own height.
    let height = dir.z / max(length(dir.xy), 1e-3) * radius;
    let columns = round(6.2831853 * radius / width);
    // The wind slants the streaks where it blows across the view.
    let across = dot(oxw_data.wind.xy, vec2(-flat_.y, flat_.x)) / FALL;
    let turn = atan2(flat_.y, flat_.x) / 6.2831853 + 0.5;
    let u = turn * columns + (height + view.world_position.z) * clamp(across, -1.5, 1.5) / width;
    let column = floor(u);
    // The columns go round: the first is next to the last.
    let id = column - columns * floor(column / columns);
    let pace = oxw_hash2(vec2(id, seed));
    let fallen = (height + view.world_position.z + oxw_data.wind.w * FALL * (0.85 + 0.3 * pace)) / length_ + pace * 37.0;
    let row = floor(fallen);
    let there = oxw_hash2(vec2(id + seed * 7.0, row - 4096.0 * floor(row / 4096.0)));
    let x = abs(u - column - 0.5) * 2.0;
    let y = fract(fallen);
    let streak = (1.0 - smoothstep(0.1, 0.9, x)) * smoothstep(0.0, 0.25, y) * (1.0 - smoothstep(0.45, 1.0, y));
    // More streaks as the rain grows; gusts of rain pass as slow curtains.
    let curtain = 0.6 + 0.4 * oxw_noise(vec2(turn * 24.0 + seed, oxw_data.wind.w * 0.35 + seed));
    return streak * step(there, 0.25 + 0.5 * rain.amount) * curtain;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let depth = textureLoad(depth_texture, vec2<i32>(in.position.xy), 0);
    let ndc = vec2(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0);
    // Reverse-Z: a depth of 0 is infinitely far, so the direction comes from a nearer one.
    let toward = view.world_from_clip * vec4(ndc, max(depth, 1e-4), 1.0);
    let ray = toward.xyz / toward.w - view.world_position;
    let dir = normalize(ray);
    let distance_ = select(length(ray), 1e6, depth <= 0.0);
    // Straight up and down the cylinders run along the view: nothing to see there.
    let level_ = 1.0 - smoothstep(0.55, 0.9, abs(dir.z));
    if level_ <= 0.0 {
        discard;
    }
    let slant = max(length(dir.xy), 1e-3);
    var radii = array<f32, 2>(34.0, 70.0);
    var widths = array<f32, 2>(0.22, 0.4);
    var lengths = array<f32, 2>(5.0, 9.0);
    var weights = array<f32, 2>(0.16, 0.12);
    var covered = 0.0;
    for (var i = 0; i < 2; i++) {
        let reach = radii[i] / slant;
        // Behind what is nearer; it fades in over the last metres.
        let seen = smoothstep(reach, reach * 1.25, distance_);
        if seen <= 0.0 {
            continue;
        }
        // No rain under a roof, as far as the precipitation map goes.
        let open = oxw_open_sky(view.world_position + dir * reach, vec3(0.0, 0.0, 1.0));
        covered += sheet(dir, radii[i], widths[i], lengths[i], f32(i) * 13.0 + 1.0) * weights[i] * seen * open;
    }
    let alpha = covered * rain.amount * level_;
    return vec4(rain.light * view.exposure * alpha, alpha);
}
