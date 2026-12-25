// Reflections of the water in Patina (R08-03): the water is drawn forward
// and transparent, so it is not in the G-buffer Patina's reflections trace
// from. Its depth is kept instead (`oxide_render::water::scene`: where the
// depth after the transparent pass differs from the opaque one), and here, on
// the next frame, each water pixel is rebuilt with that frame's camera, its
// normal from its neighbours (the shape of the waves, smooth: right for a
// mirror ray), and sends Patina's ray along the same chain as
// `reflections.wesl`'s `trace`: hardware ray queries
// when the view traces in hardware (Ultra, GPU support, TLAS ready), else the
// SDF meshes (from High) and the global SDF, light from the surface cache, the
// sky past everything. The screen trace is left to the water itself, which
// reads this frame's colour.
//
// The two frames may be drawn in a different number of pixels: every pixel of
// this one looks for the water where it is in the picture of the other.
//
// Out: what the ray sees, in the view's exposure, and in a 1 where it takes the
// place of the sky of the environment map: on a hit. The water takes that sky
// away itself, as it does for what it finds on screen, because only there it is
// known which one Bevy's light gave it (the direction of the full waves, their
// roughness). Without an environment map there is none, and a miss is the sky.

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, MeshSdfHit, trace_global_sdf, sample_global_hit, sample_mesh_hit, global_voxel_size,
    cull_slice, cull_cell, cull_objects,
};
@if(HARDWARE_RT)
import package::patina::shaders::hardware_rt::{hw_trace, hw_sample};

// As `reflections.wesl`'s, with the previous frame's camera.
struct WaterReflectionParams {
    // x: frame; y: hardware ray tracing (0 no, 1 yes, 2 right half); z: 1 when
    // Bevy lights the view with an environment map.
    counts: vec4<u32>,
    // x: pre-exposure; y: distance of the SDF meshes (0: none); z: maximum distance.
    values: vec4<f32>,
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
    // z: intensity of the environment map.
    temporal: vec4<f32>,
    environment_rotation: vec4<f32>,
    // The camera the water's depth was drawn with.
    previous_world_from_clip: mat4x4<f32>,
    // The pixels it was drawn in: corner and size.
    previous_viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: WaterReflectionParams;
@group(0) @binding(2) var water_depth: texture_2d<f32>;
@group(0) @binding(3) var water_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var sky_sampler: sampler;
@group(0) @binding(5) var sky_irradiance: texture_cube<f32>;

// A water pixel of the previous frame in the world; w 0 where there is none.
fn water_point(pixel: vec2<i32>) -> vec4<f32> {
    let uv = (vec2<f32>(pixel) + 0.5 - params.previous_viewport.xy) / params.previous_viewport.zw;
    if any(uv < vec2(0.0)) || any(uv >= vec2(1.0)) {
        return vec4(0.0);
    }
    let depth = textureLoad(water_depth, pixel, 0).r;
    if depth <= 0.0 {
        return vec4(0.0);
    }
    let w = params.previous_world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return vec4(w.xyz / w.w, 1.0);
}

fn environment_irradiance(n: vec3<f32>) -> vec3<f32> {
    let q = params.environment_rotation;
    let t = 2.0 * cross(q.xyz, n);
    let d = n + q.w * t + cross(q.xyz, t);
    return textureSampleLevel(sky_irradiance, sky_sampler, d.yzx, 0.0).rgb * params.temporal.z * params.values.x;
}

@compute @workgroup_size(8, 8, 1)
fn water_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(view.viewport.zw);
    if any(id.xy >= size) {
        return;
    }
    let out_pixel = vec2<i32>(view.viewport.xy) + vec2<i32>(id.xy);
    let uv = (vec2<f32>(id.xy) + 0.5) / view.viewport.zw;
    let pixel = vec2<i32>(params.previous_viewport.xy + uv * params.previous_viewport.zw);
    let here = water_point(pixel);
    if here.w == 0.0 {
        textureStore(water_out, out_pixel, vec4(0.0));
        return;
    }
    let p = here.xyz;
    // The normal from the neighbours that are water too, facing up.
    var across = water_point(pixel + vec2(1, 0));
    var across_sign = 1.0;
    if across.w == 0.0 {
        across = water_point(pixel - vec2(1, 0));
        across_sign = -1.0;
    }
    var along = water_point(pixel + vec2(0, 1));
    var along_sign = 1.0;
    if along.w == 0.0 {
        along = water_point(pixel - vec2(0, 1));
        along_sign = -1.0;
    }
    var n = vec3(0.0, 0.0, 1.0);
    if across.w > 0.0 && along.w > 0.0 {
        let c = cross((across.xyz - p) * across_sign, (along.xyz - p) * along_sign);
        if length(c) > 1e-12 {
            n = normalize(c);
            if n.z < 0.0 {
                n = -n;
            }
        }
    }
    // Halfway to the vertical, as the water's screen reflection: one ray
    // along the full detail of the small waves scatters into grain; the
    // stretched image water shows is the reflection of the smoother surface.
    n = normalize(mix(n, vec3(0.0, 0.0, 1.0), 0.5));
    let v = normalize(view.world_position - p);
    var dir = reflect(-v, n);
    // Water reflects upwards: a ray into the water is the mirror of the flat
    // surface instead.
    if dir.z <= 0.0 {
        dir = reflect(-v, vec3(0.0, 0.0, 1.0));
    }
    let origin = p + vec3(0.0, 0.0, 0.05);
    // The cull cell of this frame's picture, where the point is now.
    let clip = view.clip_from_world * vec4(p, 1.0);
    let ndc = clip.xyz / max(clip.w, 1e-6);
    let now_pixel = clamp((ndc.xy * vec2(0.5, -0.5) + 0.5) * view.viewport.zw, vec2(0.0), view.viewport.zw - 1.0);
    let linear_depth = view.clip_from_view[3][2] / max(ndc.z, 1e-7);
    let cell = cull_cell(vec2<u32>(now_pixel), cull_slice(linear_depth));
    var radiance = params.sky.rgb * params.values.x;
    var hit_something = false;
    var hardware = false;
    @if(HARDWARE_RT)
    {
        hardware = params.counts.y == 1u || (params.counts.y == 2u && id.x >= size.x / 2u);
        if hardware {
            let hit = hw_trace(origin, dir, 0.0, params.values.z);
            if hit.hit {
                let s = hw_sample(hit);
                radiance = select(vec3(0.0), s.lighting + s.albedo * environment_irradiance(hit.normal), s.weight > 0.0);
                hit_something = true;
            }
        }
    }
    var best = MeshSdfHit(false, params.values.y, vec3(0.0), 0u, 0u);
    for (var i = 0u; i < select(min(cell.y, 64u), 0u, hardware || params.values.y <= 0.0); i++) {
        let hit = trace_mesh_sdf(cull_objects[cell.x + i], origin, dir, best.t);
        if hit.hit && hit.t < best.t {
            best = hit;
        }
    }
    if hardware {
    } else if best.hit {
        let s = sample_mesh_hit(best.object, origin + dir * best.t, best.normal);
        radiance = s.lighting + s.albedo * environment_irradiance(best.normal);
        hit_something = true;
    } else {
        let global = trace_global_sdf(origin, dir, max(params.values.y - 0.1, 2.0 * global_voxel_size(0u)), params.values.z);
        if global.hit {
            let s = sample_global_hit(global.clipmap, origin + dir * global.t, global.normal);
            radiance = select(vec3(0.0), s.lighting + s.albedo * environment_irradiance(global.normal), s.weight > 0.0);
            hit_something = true;
        }
    }
    // Intensity limit of the rays (R08-15).
    let peak = max(max(radiance.r, radiance.g), radiance.b);
    radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
    if params.counts.z == 1u && !hit_something {
        textureStore(water_out, out_pixel, vec4(0.0));
        return;
    }
    // From the cache's fixed pre-exposure to the view's exposure.
    textureStore(water_out, out_pixel, vec4(radiance / params.values.x * view.exposure, 1.0));
}
