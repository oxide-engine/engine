// Composition of a global SDF clipmap from the SDF meshes (ch. 05 §3.2).
// One thread per voxel: minimum of the distances of the objects of its cell,
// limited to the ±4 voxel band of the clipmap.

import package::patina::shaders::sdf_scene::{object_distance, distance_beyond_band};

struct ComposeParams {
    // xyz: centre; w: half-extent.
    clipmap: vec4<f32>,
    // x: index of the clipmap; y: resolution; z: cells per side; w: first Z slice.
    info: vec4<u32>,
};

@if(GLOBAL_R16F)
@group(0) @binding(0) var global_out: texture_storage_3d<r16float, write>;
@if(!GLOBAL_R16F)
@group(0) @binding(0) var global_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(1) var<uniform> params: ComposeParams;
// Per cell: (first object, number of objects).
@group(0) @binding(2) var<storage, read> cells: array<u32>;
@group(0) @binding(3) var<storage, read> cell_objects: array<u32>;

@compute @workgroup_size(4, 4, 4)
fn compose(@builtin(global_invocation_id) slab_id: vec3<u32>) {
    // info.w: first Z slice of the slab composed in this frame.
    let id = slab_id + vec3(0u, 0u, params.info.w);
    let res = params.info.y;
    if any(id >= vec3(res)) {
        return;
    }
    let half_extent = params.clipmap.w;
    let voxel = 2.0 * half_extent / f32(res);
    let band = 4.0 * voxel;
    let p = params.clipmap.xyz - vec3(half_extent) + (vec3<f32>(id) + 0.5) * voxel;

    let cell_count = params.info.z;
    let cell = min(id * cell_count / res, vec3(cell_count - 1u));
    let cell_index = (cell.z * cell_count + cell.y) * cell_count + cell.x;
    let first = cells[cell_index * 2u];
    let count = cells[cell_index * 2u + 1u];

    var distance = band;
    for (var i = 0u; i < count; i++) {
        let near = object_distance(cell_objects[first + i], p);
        if near >= distance {
            continue;
        }
        // The finest clipmap has voxels that the field of any object can fill.
        if params.info.x == 0u {
            distance = near;
        } else {
            distance = min(distance, distance_beyond_band(cell_objects[first + i], p, near, voxel));
        }
    }
    distance = clamp(distance, -band, band);
    let out = vec3<u32>(id.x, id.y, id.z + params.info.x * res);
    textureStore(global_out, out, vec4(distance, 0.0, 0.0, 0.0));
}
