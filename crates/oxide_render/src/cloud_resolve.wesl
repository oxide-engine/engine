// Accumulo temporale delle nuvole (vedi `clouds.rs`).
//
// Il raymarch delle nuvole ha un punto di partenza diverso a ogni frame: da
// solo dà una grana sui bordi. Qui il frame nuovo si mescola con la storia
// riproiettata, come il TAA ma solo per le nuvole (così si vedono lisce anche
// con SMAA o senza antialiasing):
// - riproiezione per direzione: le nuvole sono a chilometri, conta solo dove
//   guardava la camera, non dove stava;
// - la storia si stringe fra il minimo e il massimo dei vicini nel frame
//   nuovo, così le nuvole che si spostano o la geometria che le copre non
//   lasciano scie.
// Esce due volte: la nuova storia e le nuvole sopra la scena (premoltiplicate).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;
import bevy_pbr::render::view_transformations::{frag_coord_to_ndc, position_ndc_to_world};

struct CloudHistory {
    // da mondo a clip della camera nel frame prima
    previous_clip_from_world: mat4x4<f32>,
    // peso della storia (0 = niente storia), zyw liberi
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

@fragment
fn fragment(in: FullscreenVertexOutput) -> Output {
    let pixel = vec2<i32>(in.position.xy);
    let size = vec2<i32>(textureDimensions(current));
    let now = textureLoad(current, pixel, 0);

    // I vicini 3×3 nel frame nuovo.
    var low = now;
    var high = now;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let c = textureLoad(current, clamp(pixel + vec2(x, y), vec2(0), size - 1), 0);
            low = min(low, c);
            high = max(high, c);
        }
    }

    var result = now;
    let weight = history_params.params.x;
    if weight > 0.0 {
        let ndc = frag_coord_to_ndc(vec4(in.position.xy, 1.0, 1.0)).xy;
        let direction = normalize(position_ndc_to_world(vec3(ndc, 1.0)) - view.world_position);
        // Una direzione (w = 0): solo la rotazione della camera conta.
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
