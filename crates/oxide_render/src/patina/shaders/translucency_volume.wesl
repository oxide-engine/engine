// Indirect light volume for translucents and fog (ch. 09 §4), simplified:
// one thread per froxel, 9 rays (3×3 equal-area octahedron with jitter) against the
// global SDF up to the handoff to the opaque radiance cache, then the cache, then the
// rest of the ray or the sky. The average radiance (rgb) and band 1 of the
// luminance (xyz) are stored, with the reprojected temporal accumulation (history 0.9).

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{trace_global_sdf, shade_global_hit, storable};
import package::patina::shaders::radiance_cache_lookup::{
    radiance_cache_level, radiance_cache_min_distance, sample_radiance_cache,
};
import package::patina::shaders::radiance_cache_common::{rc_square_to_sphere, RC_PI};
import package::patina::shaders::translucency_common::{
    VolumeParams, froxel_depth, froxel_slice, froxel_world_position,
};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<uniform> params: VolumeParams;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var history_ambient: texture_3d<f32>;
@group(0) @binding(4) var history_directional: texture_3d<f32>;
@group(0) @binding(5) var history_sampler: sampler;
@group(0) @binding(6) var out_ambient: texture_storage_3d<rgba16float, write>;
@group(0) @binding(7) var out_directional: texture_storage_3d<rgba16float, write>;

fn hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn halton(index: u32, base: u32) -> f32 {
    var f = 1.0;
    var r = 0.0;
    var i = index;
    while i > 0u {
        f /= f32(base);
        r += f * f32(i % base);
        i /= base;
    }
    return r;
}

// Pre-exposed radiance along a ray of the froxel.
fn froxel_ray(p: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    let level = radiance_cache_level(p);
    var max_distance = params.values.y;
    if level >= 0 {
        max_distance = min(radiance_cache_min_distance(level), max_distance);
    }
    let near = trace_global_sdf(p, dir, 0.0, max_distance);
    if near.hit {
        let shaded = shade_global_hit(near.clipmap, p + dir * near.t, near.normal);
        return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
    }
    if level >= 0 {
        // The opaque cache is not marked by the froxels: it is used only if almost
        // all eight probes are there (the "verify" variant of §2.4).
        let cached = sample_radiance_cache(level, p, dir);
        if cached.w > 0.9 {
            return cached.rgb;
        }
        let far = trace_global_sdf(p, dir, max_distance, params.values.y);
        if far.hit {
            let shaded = shade_global_hit(far.clipmap, p + dir * far.t, far.normal);
            return select(vec3(0.0), shaded.rgb, shaded.w > 0.0);
        }
    }
    return params.sky.rgb * params.values.x;
}

@compute @workgroup_size(4, 4, 4)
fn trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = textureDimensions(out_ambient);
    if any(id >= grid) {
        return;
    }
    let frame = params.info.x;
    // Visibility: the scene depth at the centre of the froxel, with one slice
    // of margin for the trilinear footprint (§4.2).
    let screen = vec2<f32>(textureDimensions(depth_buffer));
    let center_uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(grid.xy);
    let center_pixel = vec2<i32>(min(center_uv * screen, screen - 1.0));
    let raw_depth = textureLoad(depth_buffer, center_pixel, 0);
    let scene_depth = select(1e30, view.clip_from_view[3][2] / max(raw_depth, 1e-12), raw_depth > 0.0);
    let min_depth = froxel_depth(params, max(f32(id.z) - 1.0, 0.0));

    var ambient = vec3(0.0);
    var directional = vec3(0.0);
    var traced = false;
    if min_depth < scene_depth {
        traced = true;
        // Position jitter (Halton 2, 3, 5) and direction jitter (§4.3).
        let j = frame % 1024u + 1u;
        let jitter = vec3(halton(j, 2u), halton(j, 3u), halton(j, 5u));
        let uv = (vec2<f32>(id.xy) + jitter.xy) / vec2<f32>(grid.xy);
        var depth = froxel_depth(params, f32(id.z) + jitter.z);
        // In front of the surface if the sample is just behind it.
        let thickness = froxel_depth(params, f32(id.z) + 1.0) - froxel_depth(params, f32(id.z));
        if depth > scene_depth && depth - scene_depth < thickness {
            depth = max(scene_depth - 0.5 * thickness, 0.05);
        }
        let p = froxel_world_position(view, uv, depth);
        let h = hash((id.x * 73856093u) ^ (id.y * 19349663u) ^ (id.z * 83492791u) ^ ((frame % 8u) * 2654435761u));
        let direction_jitter = vec2(f32(h & 0xFFFFu), f32(h >> 16u)) / 65536.0;
        for (var i = 0u; i < 9u; i++) {
            let cell = vec2(f32(i % 3u), f32(i / 3u));
            let dir = rc_square_to_sphere((cell + direction_jitter) / 3.0);
            var radiance = storable(vec4(froxel_ray(p, dir), 0.0)).rgb;
            let peak = max(max(radiance.r, radiance.g), radiance.b);
            radiance *= min(1.0, params.sky.w * params.values.x / max(peak, 1e-6));
            ambient += radiance / 9.0;
            let luminance = dot(radiance, vec3(0.2126, 0.7152, 0.0722));
            directional += vec3(dir.y, dir.z, dir.x) * 0.488603 * luminance * (4.0 * RC_PI / 9.0);
        }
    }

    // History: the centre of the froxel reprojected into the view of the previous frame.
    let center = froxel_world_position(view, center_uv, froxel_depth(params, f32(id.z) + 0.5));
    let previous_clip = params.previous_clip_from_world * vec4(center, 1.0);
    var alpha = 0.0;
    var history_a = vec4(0.0);
    var history_d = vec4(0.0);
    if previous_clip.w > 0.0 && params.info.y != 0u {
        let ndc = previous_clip.xy / previous_clip.w;
        let previous_uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        let previous_z = (froxel_slice(params, previous_clip.w) + 0.0) / f32(grid.z);
        let uvw = vec3(previous_uv, previous_z);
        if all(uvw >= vec3(0.0)) && all(uvw <= vec3(1.0)) {
            history_a = textureSampleLevel(history_ambient, history_sampler, uvw, 0.0);
            history_d = textureSampleLevel(history_directional, history_sampler, uvw, 0.0);
            alpha = select(1.0, params.values.z, traced);
        }
    }
    let result_a = mix(ambient, history_a.rgb, alpha);
    let result_d = mix(directional, history_d.xyz, alpha);
    textureStore(out_ambient, id, vec4(result_a, 1.0));
    textureStore(out_directional, id, vec4(result_d, 0.0));
}
