// Temporal accumulation of the clouds (see `clouds.rs`).
//
// The cloud raymarch has a different starting point on every frame: on its
// own it gives a grain on the edges. Here the new frame is blended with the
// reprojected history, like TAA but only for the clouds (so they look smooth
// even with SMAA or without antialiasing):
// - reprojection by direction: the clouds are kilometres away, only where the
//   camera looked matters, not where it stood;
// - the history is clamped between the minimum and the maximum of the neighbours in the new
//   frame, so clouds that move or geometry that covers them
//   leave no trails;
// - the sky is compared only with the sky, and what stands in front of it only with
//   itself. The leaves have no clouds on them: as neighbours they let the sky beside
//   them keep a history without clouds, and every tree had a halo.
// It outputs twice: the new history and the clouds over the scene (premultiplied).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};

struct CloudHistory {
    // from world to clip of the camera in the previous frame
    previous_clip_from_world: mat4x4<f32>,
    // weight of the history (0 = no history), zyw free
    params: vec4<f32>,
}

@group(1) @binding(0) var<uniform> history_params: CloudHistory;
@group(1) @binding(1) var current: texture_2d<f32>;
@group(1) @binding(2) var history: texture_2d<f32>;
@group(1) @binding(3) var history_sampler: sampler;

struct Output {
    @location(0) history: vec4<f32>,
    @location(1) scene: vec4<f32>,
}

// The clouds of a pixel in the new frame, and whether something stands in front of the
// sky there (see `fragment` in `clouds.wesl`).
struct Clouds {
    color: vec4<f32>,
    covered: bool,
}

fn clouds_at(pixel: vec2<i32>) -> Clouds {
    let c = textureLoad(current, pixel, 0);
    let covered = c.a < -0.5;
    return Clouds(vec4(c.rgb, select(c.a, -1.0 - c.a, covered)), covered);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> Output {
    let pixel = vec2<i32>(in.position.xy);
    let size = vec2<i32>(textureDimensions(current));
    let here = clouds_at(pixel);
    let now = here.color;

    // The 3×3 neighbours of the same kind in the new frame.
    var low = now;
    var high = now;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let c = clouds_at(clamp(pixel + vec2(x, y), vec2(0), size - 1));
            if c.covered == here.covered {
                low = min(low, c.color);
                high = max(high, c.color);
            }
        }
    }

    var result = now;
    let weight = history_params.params.x;
    if weight > 0.0 {
        let ndc = frag_coord_to_ndc(vec4(in.position.xy, 1.0, 1.0)).xy;
        let direction = normalize(position_ndc_to_world(vec3(ndc, 1.0)) - view.world_position);
        // A direction (w = 0): only the camera rotation matters.
        let clip = history_params.previous_clip_from_world * vec4(direction, 0.0);
        if clip.w > 0.0 {
            let previous_ndc = clip.xy / clip.w;
            let uv = previous_ndc * vec2(0.5, -0.5) + 0.5;
            if all(uv >= vec2(0.0)) && all(uv <= vec2(1.0)) {
                let past = clamp(textureSampleLevel(history, history_sampler, uv, 0.0), low, high);
                result = mix(now, past, weight);
            }
        }
    }
    return Output(result, result);
}
