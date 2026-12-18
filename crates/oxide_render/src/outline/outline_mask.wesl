// The mask of the selection outline (`outline/mask.rs`): an outlined mesh
// with its skinning and morph targets, without jitter (the line stays still
// under TAA). Each pixel gets the class of the mesh and, in bit 2, whether
// the scene hides it there.

import bevy_pbr::render::mesh_functions;
import bevy_pbr::render::skinning;
import bevy_pbr::render::morph;
import bevy_pbr::render::mesh_bindings::mesh;
import bevy_pbr::render::mesh_view_bindings::view;

@if(MULTISAMPLED)
@group(1) @binding(0) var scene_depth: texture_depth_multisampled_2d;
@else
@group(1) @binding(0) var scene_depth: texture_depth_2d;

@if(CLASS_PRIMARY)
const CLASS: u32 = 1u;
@elif(CLASS_SELECTED)
const CLASS: u32 = 2u;
@else
const CLASS: u32 = 3u;

/// Bit of the mask: the surface is behind the scene here.
const HIDDEN: u32 = 4u;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @if(VERTEX_POSITIONS_COMPRESSED)
    @location(0) compressed_position: vec4<f32>,
    @else
    @location(0) position: vec3<f32>,
    @if(SKINNED)
    @location(1) joint_indices: vec4<u32>,
    @if(SKINNED)
    @location(2) joint_weights: vec4<f32>,
    @if(MORPH_TARGETS)
    @builtin(vertex_index) index: u32,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
}

fn local_position(vertex: Vertex) -> vec3<f32> {
@if(VERTEX_POSITIONS_COMPRESSED) {
    let metadata = mesh_functions::get_metadata(vertex.instance_index);
    return bevy_render::utils::decompress_vertex_position(vertex.compressed_position, metadata.aabb_center, metadata.aabb_half_extents);
}
@else {
    return vertex.position;
}
}

@if(MORPH_TARGETS)
fn morphed(position: vec3<f32>, vertex_index: u32, instance_index: u32) -> vec3<f32> {
    var morphed_position = position;
    let local_index = vertex_index - mesh[instance_index].first_vertex_index;
    let descriptor = mesh[instance_index].morph_descriptor_index;
    let count = morph::layer_count(descriptor);
    for (var i: u32 = 0u; i < count; i++) {
        let weight = morph::weight_at(i, descriptor);
        if weight != 0.0 {
            morphed_position += weight * morph::morph_position(local_index, i, descriptor);
        }
    }
    return morphed_position;
}

@vertex
fn vertex(vertex: Vertex) -> VertexOutput {
    var position = local_position(vertex);
@if(MORPH_TARGETS)
    position = morphed(position, vertex.index, vertex.instance_index);

@if(SKINNED)
    let world_from_local = skinning::skin_model(vertex.joint_indices, vertex.joint_weights, vertex.instance_index);
@else
    let world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);

    let world = mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(position, 1.0));
    var out: VertexOutput;
    out.position = view.unjittered_clip_from_world * world;
    return out;
}

fn scene_depth_at(pixel: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(scene_depth));
    let at = clamp(pixel, vec2<i32>(0), size - 1);
    return textureLoad(scene_depth, at, 0);
}

/// The scene is in front of `depth` at the pixel and at its four neighbours
/// (reverse Z: nearer is bigger). The neighbours absorb the half pixel of
/// TAA jitter of the scene, so a visible edge is not taken for a hidden one.
fn hidden(pixel: vec2<i32>, depth: f32) -> bool {
    let limit = depth * 1.01 + 1e-7;
    let offsets = array<vec2<i32>, 5>(vec2(0, 0), vec2(1, 0), vec2(-1, 0), vec2(0, 1), vec2(0, -1));
    for (var i = 0; i < 5; i++) {
        if scene_depth_at(pixel + offsets[i]) <= limit {
            return false;
        }
    }
    return true;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) u32 {
    let pixel = vec2<i32>(in.position.xy);
    return CLASS | select(0u, HIDDEN, hidden(pixel, in.position.z));
}
