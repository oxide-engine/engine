// Ray tracing hardware (F7, cap. 05 §5.6): i raggi di Patina contro la TLAS della
// scena di Solari (`bevy_solari::scene`) con le ray query. Il group 5 riprende il
// layout di Solari (bindings 0, 1, 5, 7, 9): qui si dichiara solo ciò che serve.
// La luce degli hit arriva dalla surface cache come per il global SDF.
//
// Si importa solo con `@if(HARDWARE_RT)`: senza RT gli shader non vedono né le
// ray query né i binding array.

import bevy_render::maths::affine3_to_square;
import package::patina::shaders::sdf_scene::{shade_global_hit, global_uvw, global_voxel_size, global_info};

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
    // Normale geometrica rivolta verso l'origine del raggio.
    normal: vec3<f32>,
};

fn rt_vertex(geometry: RtInstanceGeometryIds, triangle: u32, corner: u32) -> vec3<f32> {
    let index = rt_index_buffers[geometry.index_buffer_id].indices[triangle * 3u + corner + geometry.index_buffer_offset];
    return rt_vertex_buffers[geometry.vertex_buffer_id].vertices[index + geometry.vertex_buffer_offset].a.xyz;
}

// Il primo hit tra t_min e t_max, senza culling (i raggi che partono dentro un
// muro devono colpirne il retro, come nella specifica).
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

// Luce della surface cache in un hit hardware: gli oggetti della clipmap più
// fine che contiene il punto, come per gli hit del global SDF. `w` = peso.
fn hw_shade(hit: HwHit) -> vec4<f32> {
    let count = u32(global_info.params.y);
    for (var clipmap = 0u; clipmap < count; clipmap++) {
        let margin = global_voxel_size(clipmap) / (2.0 * global_info.clipmaps[clipmap].w);
        let uvw = global_uvw(clipmap, hit.position);
        if all(uvw >= vec3(margin)) && all(uvw <= vec3(1.0 - margin)) {
            return shade_global_hit(clipmap, hit.position, hit.normal);
        }
    }
    return vec4(0.0);
}
