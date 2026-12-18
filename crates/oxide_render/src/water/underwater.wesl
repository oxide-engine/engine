// The camera under water (see `water/underwater.rs`).
//
// Each pixel's lens point (on the near plane) is under or above the surface.
// Under it, the scene fades with the distance through the water towards the
// colour the water scatters, lit by what is left of the sun and the sky at
// that depth. A thin dark band marks the waterline.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, lights, view};
import bevy_pbr::render::view_transformations::position_ndc_to_world;

struct Underwater {
    // rgb absorption per metre, w height of the surface.
    absorption: vec4<f32>,
    // rgb scattering colour, w free.
    scattering: vec4<f32>,
}

@group(1) @binding(0) var<uniform> water: Underwater;
@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var scene_sampler: sampler;

fn ndc(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    return vec3<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), depth);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let surface = water.absorption.w;
    let t = globals.time;
    // The surface moves a little: the waterline is not a ruler.
    let near = position_ndc_to_world(ndc(in.uv, 1.0));
    let ripple = 0.015 * sin(near.x * 3.1 + t * 1.7) + 0.01 * sin(near.y * 4.3 - t * 2.3);
    let below = surface + ripple - near.z;
    if below <= 0.0 {
        var color = textureSampleLevel(scene, scene_sampler, in.uv, 0.0);
        // The meniscus: water clinging to the lens just above the line.
        let band = 1.0 - smoothstep(0.0, 0.012, -below);
        color = vec4<f32>(color.rgb * (1.0 - 0.6 * band), color.a);
        return color;
    }

    // Under water: a slow wobble of the picture.
    let wobble = vec2<f32>(sin(in.uv.y * 23.0 + t * 1.3), cos(in.uv.x * 19.0 + t * 1.1)) * 0.0025;
    let uv = clamp(in.uv + wobble, vec2<f32>(0.0), vec2<f32>(1.0));
    let behind = textureSampleLevel(scene, scene_sampler, uv, 0.0).rgb;

    let frag = vec2<i32>(in.position.xy);
    let depth = textureLoad(depth_texture, frag, 0);
    let camera = view.world_position;
    var distance = 400.0;
    var deepest = surface - camera.z;
    if depth > 0.0 {
        let point = position_ndc_to_world(ndc(in.uv, depth));
        distance = length(point - camera);
        deepest = max(deepest, surface - point.z);
    } else {
        // Looking into open water: the light seen comes from the first
        // metres the water lets through, not from the end of the view.
        let open = normalize(position_ndc_to_world(ndc(in.uv, 0.5)) - camera);
        let seen = 1.5 / max(min(water.absorption.r, min(water.absorption.g, water.absorption.b)), 0.01);
        deepest = max(deepest, surface - (camera.z + open.z * seen));
    }
    // The light at the middle of the path, after crossing the water above it.
    let middle = max((surface - camera.z + max(deepest, 0.0)) * 0.5, 0.0);
    var sun = vec3<f32>(0.0);
    if lights.n_directional_lights > 0u {
        let light = lights.directional_lights[0];
        sun = light.color.rgb * saturate(light.direction_to_light.z) / 3.14159;
    }
    // The sky's share when the level lights it with a map instead of an
    // ambient colour.
    let sky = max(lights.ambient_color.rgb, sun * 0.2);
    let light_in = (sun + sky) * view.exposure * exp(-water.absorption.rgb * middle);
    // `scattering` is the colour of deep water seen from above, light sent
    // back up. In the water the light scattered sideways and forward is
    // several times that, the most looking up towards the surface.
    let ray = normalize(position_ndc_to_world(ndc(in.uv, 0.5)) - camera);
    let around = mix(4.0, 12.0, saturate(ray.z * 0.5 + 0.5));
    let transmittance = exp(-water.absorption.rgb * distance);
    let color = behind * transmittance + water.scattering.rgb * around * light_in * (1.0 - transmittance);
    return vec4<f32>(color, 1.0);
}
