// A video projector of the Live stage: draws the back faces of its frustum
// and, for every pixel inside, finds the surface in the depth prepass,
// projects it into the projector and adds the projected image as light.
//
// Lambert on the surface normal (from the depth derivatives) and the inverse
// square of the distance, normalised at `color.w` metres. No occlusion from
// the projector's point of view, no surface albedo (see docs/live.md).

import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
    view_transformations::{position_ndc_to_world, uv_to_ndc, frag_coord_to_uv},
};

@if(DEPTH_PREPASS)
import bevy_pbr::prepass::utils::prepass_depth;

struct Projector {
    clip_from_world: mat4x4<f32>,
    // xyz: position, w: range in metres.
    position: vec4<f32>,
    // rgb: tint times brightness, w: distance where the brightness is exact.
    color: vec4<f32>,
    // x: soft edge (fraction of the image), y: 1 when the projector is on.
    params: vec4<f32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> projector: Projector;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var projector_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var projector_sampler: sampler;

@if(DEPTH_PREPASS)
fn surface_depth(frag_coord: vec4<f32>) -> f32 {
    return prepass_depth(frag_coord, 0u);
}

@if(!DEPTH_PREPASS)
fn surface_depth(frag_coord: vec4<f32>) -> f32 {
    return 0.0;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let depth = surface_depth(in.position);
    let ndc = vec3<f32>(uv_to_ndc(frag_coord_to_uv(in.position.xy)), depth);
    let world = position_ndc_to_world(ndc);
    // Surface normal from the neighbouring pixels, facing the viewer.
    var normal = normalize(cross(dpdx(world), dpdy(world)));
    if dot(normal, view.world_position - world) < 0.0 {
        normal = -normal;
    }
    if depth <= 0.0 || projector.params.y < 0.5 {
        discard;
    }
    let clip = projector.clip_from_world * vec4<f32>(world, 1.0);
    if clip.w <= 0.0 {
        discard;
    }
    let p = clip.xy / clip.w;
    let edge = max(abs(p.x), abs(p.y));
    if edge > 1.0 {
        discard;
    }
    let to_projector = projector.position.xyz - world;
    let distance = length(to_projector);
    if distance > projector.position.w {
        discard;
    }
    let lambert = max(dot(normal, to_projector / max(distance, 1e-4)), 0.0);
    let reference = projector.color.w;
    let falloff = (reference * reference) / max(distance * distance, 0.04);
    let soft = 1.0 - smoothstep(1.0 - max(projector.params.x, 1e-4), 1.0, edge);
    let uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    let image = textureSampleLevel(projector_texture, projector_sampler, uv, 0.0).rgb;
    return vec4<f32>(image * projector.color.rgb * lambert * falloff * soft, 1.0);
}
