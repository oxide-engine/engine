// Hardware ray tracing (F7, ch. 05 §5.6): the Patina rays against the TLAS of the
// Solari scene (`bevy_solari::scene`) with ray queries. Group 5 takes up the
// Solari layout (bindings 0, 1, 5, 7, 9): only what is needed is declared here.
// The light of the hits comes from the surface cache as for the global SDF.
//
// Imported only with `@if(HARDWARE_RT)`: without RT the shaders see neither the
// ray queries nor the binding arrays.

import bevy_render::maths::affine3_to_square;
import package::patina::shaders::sdf_scene::{sample_global_hit, HitSample, global_uvw, global_voxel_size, global_info};

enable wgpu_ray_query;
enable wgpu_binding_array;

struct RtInstanceGeometryIds {
    vertex_buffer_id: u32,
    vertex_buffer_offset: u32,
    index_buffer_id: u32,
    index_buffer_offset: u32,
    triangle_count: u32,
}

struct RtVertexBuffer { vertices: array<RtPackedVertex> }

struct RtIndexBuffer { indices: array<u32> }

struct RtPackedVertex {
    a: vec4<f32>,
    b: vec4<f32>,
    tangent: vec4<f32>,
}

@group(5) @binding(0) var<storage> rt_vertex_buffers: binding_array<RtVertexBuffer>;
@group(5) @binding(1) var<storage> rt_index_buffers: binding_array<RtIndexBuffer>;
@group(5) @binding(5) var rt_tlas: acceleration_structure;
@group(5) @binding(7) var<storage> rt_transforms: array<mat3x4<f32>>;
@group(5) @binding(9) var<storage> rt_geometry_ids: array<RtInstanceGeometryIds>;

struct HwHit {
    hit: bool,
    t: f32,
    position: vec3<f32>,
    // Geometric normal facing the ray origin.
    normal: vec3<f32>,
};

fn rt_vertex(geometry: RtInstanceGeometryIds, triangle: u32, corner: u32) -> vec3<f32> {
    let index = rt_index_buffers[geometry.index_buffer_id].indices[triangle * 3u + corner + geometry.index_buffer_offset];
    return rt_vertex_buffers[geometry.vertex_buffer_id].vertices[index + geometry.vertex_buffer_offset].a.xyz;
}

// The first hit between t_min and t_max, without culling (rays that start inside a
// wall must hit its back, as in the specification).
fn hw_trace(origin: vec3<f32>, dir: vec3<f32>, t_min: f32, t_max: f32) -> HwHit {
    var result = HwHit(false, t_max, vec3(0.0), vec3(0.0));
    if t_max <= t_min {
        return result;
    }
    var rq: ray_query;
    rayQueryInitialize(&rq, rt_tlas, RayDesc(RAY_FLAG_NONE, 0xFFu, t_min, t_max, origin, dir));
    rayQueryProceed(&rq);
    let hit = rayQueryGetCommittedIntersection(&rq);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        return result;
    }
    let geometry = rt_geometry_ids[hit.instance_custom_data];
    let transform = affine3_to_square(rt_transforms[hit.instance_custom_data]);
    let a = (transform * vec4(rt_vertex(geometry, hit.primitive_index, 0u), 1.0)).xyz;
    let b = (transform * vec4(rt_vertex(geometry, hit.primitive_index, 1u), 1.0)).xyz;
    let c = (transform * vec4(rt_vertex(geometry, hit.primitive_index, 2u), 1.0)).xyz;
    var n = cross(b - a, c - a);
    let length_n = length(n);
    n = select(-dir, n / max(length_n, 1e-12), length_n > 1e-12);
    if dot(n, dir) > 0.0 {
        n = -n;
    }
    result.hit = true;
    result.t = hit.t;
    result.position = origin + dir * hit.t;
    result.normal = n;
    return result;
}

// Surface cache light at a hardware hit: the objects of the finest clipmap
// that contains the point, as for the global SDF hits.
fn hw_sample(hit: HwHit) -> HitSample {
    let count = u32(global_info.params.y);
    for (var clipmap = 0u; clipmap < count; clipmap++) {
        let margin = global_voxel_size(clipmap) / (2.0 * global_info.clipmaps[clipmap].w);
        let uvw = global_uvw(clipmap, hit.position);
        if all(uvw >= vec3(margin)) && all(uvw <= vec3(1.0 - margin)) {
            return sample_global_hit(clipmap, hit.position, hit.normal);
        }
    }
    return HitSample(vec3(0.0), vec3(0.0), 0.0);
}

// Only the light; `w` = weight. Who shows the hit in a picture (reflections) takes
// `hw_sample` and adds the environment light, which the cache does not have.
fn hw_shade(hit: HwHit) -> vec4<f32> {
    let s = hw_sample(hit);
    return vec4(s.lighting, s.weight);
}
