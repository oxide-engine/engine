// Patina visualizer: replaces the final image with an intermediate buffer.
// It runs after tonemapping: the values written are linear debug colours in [0, 1].

import bevy_render::view::View;
import package::patina::shaders::sdf_scene::{
    trace_mesh_sdf, trace_global_sdf, MeshSdfHit, cull_slice, cull_cell, cull_info, cull_objects,
    sample_surface_cache, sample_own_cards, coarse_cards, shade_mesh_hit, shade_global_hit, sdf_objects, cards, card_axes, cache_albedo, cache_depth,
};
import package::patina::shaders::radiance_cache_lookup::{
    rc_params, rc_records, rc_atlas, radiance_cache_level, radiance_cache_probe, radiance_cache_probe_radiance,
};
import package::patina::shaders::radiance_cache_common::{
    RC_FINAL_RES, RC_EMPTY, RC_GRID, RC_ATLAS_PROBES_X, RC_MAX_PROBES, rc_valid, rc_grid_position, rc_probe_center,
};

// A tile of the Overview, laid out on the CPU (`overview_layout`).
struct OverviewTile {
    // Left, top, width, height as fractions of the view.
    rect: vec4<f32>,
    // x: the mode drawn; y: 1 for the final image instead of a mode.
    mode: vec4<u32>,
}

const OVERVIEW_MAX_TILES: u32 = 11u;

struct VisualizeParams {
    mode: u32,
    // Tiles used in `tiles` (Overview only).
    tile_count: u32,
    _pad0: u32,
    _pad1: u32,
    tiles: array<OverviewTile, 11>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var gbuffer: texture_2d<u32>;
@group(0) @binding(2) var depth_buffer: texture_depth_2d;
@group(0) @binding(3) var source: texture_2d<f32>;
@group(0) @binding(4) var<uniform> params: VisualizeParams;
@group(0) @binding(5) var gather_irradiance: texture_2d<f32>;
@group(0) @binding(6) var probe_radiance: texture_2d<f32>;
struct ScreenProbe {
    position: vec4<f32>,
    normal: vec4<f32>,
};
@group(0) @binding(7) var<storage, read> screen_probes: array<ScreenProbe>;
@group(0) @binding(8) var reflection_texture: texture_2d<f32>;
@group(0) @binding(9) var translucency_volume: texture_3d<f32>;

const MODE_OVERVIEW: u32 = 0u;
const MODE_BASE_COLOR: u32 = 1u;
const MODE_NORMAL: u32 = 2u;
const MODE_ROUGHNESS: u32 = 3u;
const MODE_METALLIC: u32 = 4u;
const MODE_EMISSIVE: u32 = 5u;
const MODE_DEPTH: u32 = 6u;
const MODE_MESH_SDF: u32 = 7u;
const MODE_GLOBAL_SDF: u32 = 8u;
const MODE_CULL_GRID: u32 = 9u;
const MODE_CARD_PLACEMENT: u32 = 10u;
const MODE_CACHE_ALBEDO: u32 = 11u;
const MODE_CACHE_NORMAL: u32 = 12u;
const MODE_CACHE_EMISSIVE: u32 = 13u;
const MODE_CACHE_DEPTH: u32 = 14u;
const MODE_CACHE_COVERAGE: u32 = 15u;
const MODE_CACHE_RESOLUTION: u32 = 16u;
const MODE_CACHE_ATLAS: u32 = 17u;
const MODE_CACHE_DIRECT: u32 = 18u;
const MODE_CACHE_INDIRECT: u32 = 19u;
const MODE_CACHE_FINAL: u32 = 20u;
const MODE_SCENE: u32 = 21u;
const MODE_INDIRECT_DIFFUSE: u32 = 22u;
const MODE_SCREEN_PROBES: u32 = 23u;
const MODE_SCREEN_PROBE_RADIANCE: u32 = 24u;
const MODE_REFLECTIONS: u32 = 25u;
const MODE_REFLECTION_RAYS: u32 = 26u;
const MODE_RADIANCE_CACHE: u32 = 27u;
const MODE_RADIANCE_CACHE_ATLAS: u32 = 28u;
const MODE_RT_COMPARE: u32 = 29u;
const MODE_TRANSLUCENCY_VOLUME: u32 = 30u;

// The froxel at the visible depth (32 px, slice log2(d + 1) · 4), or at 20 m
// on the sky: the average radiance of the volume.
fn visualize_translucency_volume(pixel: vec2<i32>) -> vec3<f32> {
    let grid = vec3<i32>(textureDimensions(translucency_volume));
    let raw = textureLoad(depth_buffer, pixel, 0);
    let depth = select(20.0, view.clip_from_view[3][2] / max(raw, 1e-12), raw > 0.0);
    let slice = clamp(i32(log2(depth + 1.0) * 4.0), 0, grid.z - 1);
    let froxel = vec3(min(pixel / 32, grid.xy - 1), slice);
    var color = show_lighting(textureLoad(translucency_volume, froxel, 0).rgb);
    // Froxel grid.
    if any(pixel % 32 == vec2(0)) {
        color = mix(color, vec3(0.2), 0.5);
    }
    return color;
}

// Radiance cache (F5): the probes as spheres with their filtered radiance, or the atlas.
fn visualize_radiance_cache(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_buffer));
    if mode == MODE_RADIANCE_CACHE_ATLAS {
        // The whole atlas on screen, proportions kept.
        let atlas = vec2<f32>(textureDimensions(rc_atlas));
        let scale = max(atlas.x / size.x, atlas.y / size.y);
        let t = vec2<f32>(pixel) * scale;
        if any(t >= atlas) {
            return vec3(0.02);
        }
        let texel = vec2<u32>(t);
        let slot = texel / RC_FINAL_RES;
        let probe = slot.y * RC_ATLAS_PROBES_X + slot.x;
        if probe >= RC_MAX_PROBES || !rc_valid(rc_records[probe]) {
            return vec3(0.03);
        }
        if rc_records[probe].last_traced == 0u {
            return vec3(0.25, 0.0, 0.0);
        }
        return show_lighting(textureLoad(rc_atlas, vec2<i32>(texel), 0).rgb);
    }
    // Background: the dimmed scene, coloured by the clipmap that covers it.
    let origin = view.world_position;
    let dir = camera_ray(pixel);
    let depth = textureLoad(depth_buffer, pixel, 0);
    var scene_t = 1e30;
    var color = sky_pattern(pixel);
    if depth > 0.0 {
        let uv = (vec2<f32>(pixel) + 0.5) / size;
        let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
        let p = w.xyz / w.w;
        scene_t = distance(origin, p);
        let level = radiance_cache_level(p);
        let base = pow(unpack4x8unorm(textureLoad(gbuffer, pixel, 0).x).rgb, vec3(2.2)) * 0.25;
        color = select(base, base + hue(u32(level)) * 0.2, level >= 0);
    }
    // March along the ray in half-cell steps: the spheres of the eight probes
    // around each point (radius 0.12 cells), the nearest wins.
    var best = scene_t;
    var t = 0.05;
    for (var i = 0u; i < 96u; i++) {
        if t >= best {
            break;
        }
        let q = origin + dir * t;
        let level = radiance_cache_level(q);
        if level < 0 {
            break;
        }
        let clipmap = rc_params.clipmaps[u32(level)];
        let radius = 0.12 * clipmap.w;
        let base = vec3<i32>(floor(rc_grid_position(clipmap, q) - 0.5));
        for (var k = 0u; k < 8u; k++) {
            let c = base + vec3<i32>(i32(k & 1u), i32((k >> 1u) & 1u), i32(k >> 2u));
            if any(c < vec3(0)) || any(c >= vec3(i32(RC_GRID))) {
                continue;
            }
            let probe = radiance_cache_probe(vec3<u32>(c), u32(level));
            if probe == RC_EMPTY {
                continue;
            }
            let center = rc_probe_center(clipmap, vec3<u32>(c));
            let oc = origin - center;
            let b = dot(oc, dir);
            let disc = b * b - (dot(oc, oc) - radius * radius);
            if disc <= 0.0 {
                continue;
            }
            let hit_t = -b - sqrt(disc);
            if hit_t > 0.0 && hit_t < best {
                best = hit_t;
                let n = normalize(origin + dir * hit_t - center);
                color = show_lighting(radiance_cache_probe_radiance(probe, n).rgb);
            }
        }
        t += 0.5 * clipmap.w;
    }
    return color;
}

fn visualize_gather(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    let size = vec2<u32>(textureDimensions(depth_buffer));
    if mode == MODE_REFLECTIONS || mode == MODE_REFLECTION_RAYS {
        if textureLoad(depth_buffer, pixel, 0) <= 0.0 {
            return sky_pattern(pixel);
        }
        if mode == MODE_REFLECTIONS {
            return show_lighting(textureLoad(reflection_texture, pixel, 0).rgb);
        }
        let roughness = unpack4x8unorm(textureLoad(gbuffer, pixel, 0).x).a;
        let traced = saturate((0.4 - roughness) / 0.1);
        return mix(vec3(0.1, 0.2, 0.9), vec3(0.1, 0.9, 0.2), traced) * (0.4 + 0.6 * traced);
    }
    if mode == MODE_INDIRECT_DIFFUSE {
        if textureLoad(depth_buffer, pixel, 0) <= 0.0 {
            return sky_pattern(pixel);
        }
        return show_lighting(textureLoad(gather_irradiance, pixel, 0).rgb / 3.14159265);
    }
    if mode == MODE_SCREEN_PROBE_RADIANCE {
        // The probe atlas (8×8 texels each) is half the screen: it is doubled.
        let atlas = vec2<i32>(textureDimensions(probe_radiance));
        let t = pixel / 2;
        if any(t >= atlas) {
            return vec3(0.02);
        }
        return show_lighting(textureLoad(probe_radiance, t, 0).rgb);
    }
    // Screen probes: a dot per probe over the dimmed base colour.
    let probes = (size + 15u) / 16u;
    let tile = vec2<u32>(pixel) / 16u;
    let probe = screen_probes[tile.y * probes.x + tile.x];
    let g = textureLoad(gbuffer, pixel, 0);
    var color = pow(unpack4x8unorm(g.x).rgb, vec3(2.2)) * 0.3;
    if textureLoad(depth_buffer, pixel, 0) <= 0.0 {
        color = sky_pattern(pixel);
    }
    let packed = bitcast<u32>(probe.normal.w);
    let probe_pixel = vec2<f32>(f32(packed & 0xFFFFu), f32(packed >> 16u));
    if probe.position.w > 0.0 && distance(vec2<f32>(pixel), probe_pixel) < 2.5 {
        return vec3(0.1, 1.0, 0.2);
    }
    let center = vec2<f32>(tile * 16u + 8u);
    if probe.position.w <= 0.0 && distance(vec2<f32>(pixel), center) < 2.0 {
        return vec3(1.0, 0.1, 0.1);
    }
    return color;
}

// Pre-exposed cache light → visible colour: the fixed pre-exposure is removed,
// the view exposure and a simple tonemapping are applied.
fn show_lighting(pre_exposed: vec3<f32>) -> vec3<f32> {
    let radiance = pre_exposed * 16.0 * view.exposure;
    return radiance / (1.0 + radiance);
}

struct FullscreenInput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// --- Decoding of the Bevy 0.20 deferred G-buffer (bevy_pbr/deferred) -------
// x: base color sRGB (pow 1/2.2) + perceptual roughness, unorm 4x8
// y: emissive rgb9e5
// z: reflectance, metallic, occlusion, clearcoat, unorm 4x8
// w: octahedral normal 2x12 bits + 8 bits of flags

fn octahedral_decode(v: vec2<f32>) -> vec3<f32> {
    let f = v * 2.0 - 1.0;
    var n = vec3(f.xy, 1.0 - abs(f.x) - abs(f.y));
    let t = saturate(-n.z);
    let w = select(vec2(t), vec2(-t), n.xy >= vec2(0.0));
    n = vec3(n.xy + w, n.z);
    return normalize(n);
}

fn unpack_normal(packed: u32) -> vec3<f32> {
    let x = f32(packed & 0xFFFu) / 4095.0;
    let y = f32((packed >> 12u) & 0xFFFu) / 4095.0;
    return octahedral_decode(vec2(x, y));
}

fn rgb9e5_to_vec3(v: u32) -> vec3<f32> {
    let exponent = i32(extractBits(v, 27u, 5u)) - 15 - 9;
    let scale = exp2(f32(exponent));
    return vec3(
        f32(extractBits(v, 0u, 9u)),
        f32(extractBits(v, 9u, 9u)),
        f32(extractBits(v, 18u, 9u)),
    ) * scale;
}

// --- Debug colours ------------------------------------------------------------

// Approximate "turbo" ramp (Google, Mikhailov polynomial), for the heatmaps.
fn turbo(x_in: f32) -> vec3<f32> {
    let x = saturate(x_in);
    let r = vec4(0.13572138, 4.61539260, -42.66032258, 132.13108234);
    let g = vec4(0.09140261, 2.19418839, 4.84296658, -14.18503333);
    let b = vec4(0.10667330, 12.64194608, -60.58204836, 110.36276771);
    let r2 = vec2(-152.94239396, 59.28637943);
    let g2 = vec2(4.27729857, 2.82956604);
    let b2 = vec2(-89.90310912, 27.34824973);
    let v4 = vec4(1.0, x, x * x, x * x * x);
    let v2 = v4.zw * v4.z;
    return vec3(
        dot(v4, r) + dot(v2, r2),
        dot(v4, g) + dot(v2, g2),
        dot(v4, b) + dot(v2, b2),
    );
}

// The sky (no surface) in dark checkered grey, to tell it from black.
fn sky_pattern(pixel: vec2<i32>) -> vec3<f32> {
    let checker = ((pixel.x / 16) + (pixel.y / 16)) & 1;
    return select(vec3(0.05), vec3(0.08), checker == 1);
}

// Stable colour for an index (object, clipmap).
fn hue(index: u32) -> vec3<f32> {
    let h = fract(f32(index) * 0.61803398875);
    return saturate(abs(fract(h + vec3(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0) * 0.6 + 0.4;
}

// Simple shading to read the shape: fixed light from above and to the side.
fn shade(normal: vec3<f32>) -> f32 {
    return 0.35 + 0.65 * max(dot(normal, normalize(vec3(0.4, 0.8, 0.3))), 0.0);
}

// Camera ray for a pixel (pixel centre), in the world.
fn camera_ray(pixel: vec2<i32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(depth_buffer));
    let uv = (vec2<f32>(pixel) + 0.5) / size;
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let far = view.world_from_clip * vec4(ndc, 1e-4, 1.0);
    return normalize(far.xyz / far.w - view.world_position);
}

fn visualize_sdf(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    let origin = view.world_position;
    let dir = camera_ray(pixel);
    if mode == MODE_GLOBAL_SDF {
        let hit = trace_global_sdf(origin, dir, 0.0, 400.0);
        if !hit.hit {
            return sky_pattern(pixel);
        }
        return hue(hit.clipmap + 3u) * shade(hit.normal);
    }
    if mode == MODE_CULL_GRID {
        let depth = textureLoad(depth_buffer, pixel, 0);
        if depth <= 0.0 {
            return sky_pattern(pixel);
        }
        let linear_depth = view.clip_from_view[3][2] / depth;
        let count = cull_cell(vec2<u32>(pixel), cull_slice(linear_depth)).y;
        let g = textureLoad(gbuffer, pixel, 0);
        let n = unpack_normal(g.w);
        return turbo(f32(count) / 32.0) * shade(n);
    }
    // SDF meshes: all the slices of the tile, object by object; the nearest wins.
    var best = MeshSdfHit(false, 1e6, vec3(0.0), 0u, 0u);
    for (var slice = 0u; slice < cull_info.size.z; slice++) {
        let cell = cull_cell(vec2<u32>(pixel), slice);
        for (var i = 0u; i < cell.y; i++) {
            let object = cull_objects[cell.x + i];
            let hit = trace_mesh_sdf(object, origin, dir, best.t);
            if hit.hit && hit.t < best.t {
                best = hit;
            }
        }
    }
    if !best.hit {
        return sky_pattern(pixel);
    }
    return hue(best.object) * shade(best.normal);
}

// Nearest hit against the SDF meshes along a camera ray.
fn trace_view_mesh_sdf(pixel: vec2<i32>, origin: vec3<f32>, dir: vec3<f32>) -> MeshSdfHit {
    var best = MeshSdfHit(false, 1e6, vec3(0.0), 0u, 0u);
    for (var slice = 0u; slice < cull_info.size.z; slice++) {
        let cell = cull_cell(vec2<u32>(pixel), slice);
        for (var i = 0u; i < cell.y; i++) {
            let object = cull_objects[cell.x + i];
            let hit = trace_mesh_sdf(object, origin, dir, best.t);
            if hit.hit && hit.t < best.t {
                best = hit;
            }
        }
    }
    return best;
}

fn visualize_surface_cache(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    if mode == MODE_CACHE_ATLAS {
        // The whole atlas, square, on the left; grid of the 128 pages.
        let size = vec2<f32>(textureDimensions(depth_buffer));
        let side = min(size.x * 0.5, size.y);
        var uv = vec2<f32>(pixel) / side;
        // Albedo on the left, saved depth on the right (purple: no surface).
        let show_depth = uv.x > 1.0;
        uv.x = select(uv.x, uv.x - 1.0, show_depth);
        if uv.x > 1.0 || uv.y > 1.0 {
            return vec3(0.02);
        }
        let atlas_size = vec2<f32>(textureDimensions(cache_albedo));
        let t = vec2<i32>(uv * atlas_size);
        let page = fract(uv * atlas_size / 128.0);
        if any(page * 128.0 < vec2(atlas_size.x / side)) {
            return vec3(0.25, 0.25, 0.3);
        }
        let a = textureLoad(cache_albedo, t, 0).rgb;
        let d = textureLoad(cache_depth, t, 0).r;
        if d >= 1.0 {
            return vec3(0.06, 0.0, 0.06);
        }
        return select(a * a, turbo(d), show_depth);
    }
    if mode == MODE_CARD_PLACEMENT {
        // The cards that contain the visible point, coloured by direction.
        let depth = textureLoad(depth_buffer, pixel, 0);
        if depth <= 0.0 {
            return sky_pattern(pixel);
        }
        let size = vec2<f32>(textureDimensions(depth_buffer));
        let uv = (vec2<f32>(pixel) + 0.5) / size;
        let clip = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
        let w = view.world_from_clip * clip;
        let p_world = w.xyz / w.w;
        let linear_depth = view.clip_from_view[3][2] / depth;
        let cell = cull_cell(vec2<u32>(pixel), cull_slice(linear_depth));
        let g = textureLoad(gbuffer, pixel, 0);
        var color = pow(unpack4x8unorm(g.x).rgb, vec3(2.2)) * 0.35;
        var hits = 0.0;
        var edge = 0.0;
        for (var i = 0u; i < cell.y; i++) {
            let object = sdf_objects[cull_objects[cell.x + i]];
            let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
            for (var c = 0u; c < object.info.z; c++) {
                let card = cards[object.info.y + c];
                let axes = card_axes(u32(card.center_direction.w));
                let q = p - card.center_direction.xyz;
                let local = vec3(dot(q, axes[0]), dot(q, axes[1]), dot(q, axes[2]));
                let e = card.extent.xyz;
                if all(abs(local) <= e * 1.001) {
                    color += hue(u32(card.center_direction.w) + 7u) * 0.25;
                    hits += 1.0;
                    let border = min(e.x - abs(local.x), e.y - abs(local.y));
                    edge = max(edge, select(0.0, 1.0, border < 0.02 * max(e.x, e.y)));
                }
            }
        }
        return select(color, vec3(1.0), edge > 0.0);
    }
    let origin = view.world_position;
    let dir = camera_ray(pixel);
    let hit = trace_view_mesh_sdf(pixel, origin, dir);
    if !hit.hit {
        // Beyond the cull grid the rays have only the global field.
        if mode == MODE_SCENE || mode == MODE_CACHE_FINAL || mode == MODE_CACHE_COVERAGE {
            let far = trace_global_sdf(origin, dir, 0.0, 400.0);
            if far.hit {
                let light = shade_global_hit(far.clipmap, origin + dir * far.t, far.normal);
                if light.w <= 0.0 {
                    return vec3(1.0, 0.0, 1.0) * 0.5;
                }
                if mode == MODE_CACHE_COVERAGE {
                    return vec3(shade(far.normal) * 0.4 + 0.1);
                }
                return show_lighting(light.rgb);
            }
        }
        return sky_pattern(pixel);
    }
    let object = sdf_objects[hit.object];
    let p = origin + dir * hit.t;
    let s = sample_surface_cache(hit.object, p, hit.normal, 0.2);
    if mode == MODE_CACHE_COVERAGE {
        // Yellow: object without cards; pink: cards present but no valid sample.
        if object.info.z == 0u && coarse_cards(hit.object).y == 0u {
            return vec3(1.0, 1.0, 0.0);
        }
        // Green: only the coarse cards of its group see it.
        if s.weight > 0.0 && sample_own_cards(hit.object, p, hit.normal, 0.2).weight <= 0.0 {
            return vec3(0.15, 0.8, 0.3) * (shade(hit.normal) * 0.6 + 0.2);
        }
        // Like the GI rays: if the object has no sample, the neighbours.
        if s.weight <= 0.0 && shade_mesh_hit(hit.object, p, hit.normal).w > 0.0 {
            return vec3(shade(hit.normal) * 0.4 + 0.1);
        }
        if s.weight <= 0.0 {
            // Cyan: the distance field hit is not the visible surface
            // (more than 30 cm from the G-buffer point).
            let raw = textureLoad(depth_buffer, pixel, 0);
            if raw > 0.0 {
                let size = vec2<f32>(textureDimensions(depth_buffer));
                let uv = (vec2<f32>(pixel) + 0.5) / size;
                let w = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, raw, 1.0);
                if distance(w.xyz / w.w, p) > 0.3 {
                    return vec3(0.0, 1.0, 1.0);
                }
            }
            return coverage_failure(hit.object, p, hit.normal);
        }
        return vec3(dot(s.albedo, vec3(0.3, 0.59, 0.11))) * shade(hit.normal) * 0.8 + 0.1;
    }
    if s.weight <= 0.0 {
        return vec3(1.0, 0.0, 1.0) * 0.5;
    }
    switch mode {
        case MODE_CACHE_ALBEDO: {
            return s.albedo;
        }
        case MODE_CACHE_DIRECT: {
            // Irradiance → radiance of a white diffuser.
            return show_lighting(s.direct / 3.14159265);
        }
        case MODE_CACHE_INDIRECT: {
            return show_lighting(s.indirect / 3.14159265);
        }
        case MODE_CACHE_FINAL, MODE_SCENE: {
            return show_lighting(s.lighting);
        }
        case MODE_CACHE_NORMAL: {
            return s.normal * 0.5 + 0.5;
        }
        case MODE_CACHE_EMISSIVE: {
            // Radiance in the cache, like the light: shown at the view exposure.
            return show_lighting(s.emissive);
        }
        case MODE_CACHE_DEPTH: {
            return turbo(s.depth);
        }
        default: {
            // Resolution: longest side of the most heavily weighted card, 8 → 128 texels.
            let card = cards[s.best_card];
            let texels = f32(max(card.atlas.z, card.atlas.w));
            return turbo((log2(texels) - 3.0) / 4.0) * shade(hit.normal);
        }
    }
}


// Why a point has no surface cache sample (coverage visualizer):
// red = no card looks at the normal; orange = cards facing the right way but the
// point is outside their boxes; blue = card not captured yet; pink = card
// captured but the depth does not match (the captured surface is elsewhere).
fn coverage_failure(object_index: u32, p_world: vec3<f32>, n_world: vec3<f32>) -> vec3<f32> {
    let object = sdf_objects[object_index];
    let p = (object.world_to_volume * vec4(p_world, 1.0)).xyz;
    let n = normalize((transpose(object.volume_to_world) * vec4(n_world, 0.0)).xyz);
    var facing_cards = 0u;
    var inside = 0u;
    var captured = 0u;
    var empty = 0u;
    var in_front = 0u;
    var behind = 0u;
    // Distance (in the world, approximately) from the box of the nearest facing card.
    var nearest = 1e9;
    for (var i = 0u; i < object.info.z; i++) {
        let card = cards[object.info.y + i];
        let axes = card_axes(u32(card.center_direction.w));
        // Only the cards that really look at the surface (within 60°): edge-on
        // ones contain the point but cannot see it.
        if dot(n, axes[2]) < 0.5 {
            continue;
        }
        facing_cards += 1u;
        let q = p - card.center_direction.xyz;
        let local = vec3(dot(q, axes[0]), dot(q, axes[1]), dot(q, axes[2]));
        let outside = max(abs(local) - card.extent.xyz, vec3(0.0));
        nearest = min(nearest, length(outside) * object.scale.x);
        if any(abs(local) > card.extent.xyz * 1.05 + vec3(0.05)) {
            continue;
        }
        inside += 1u;
        if card.atlas.w > 0u {
            captured += 1u;
            // What is in the capture, at the texel nearest to the point.
            let uv = clamp(vec2(local.x / card.extent.x * 0.5 + 0.5, 0.5 - local.y / card.extent.y * 0.5), vec2(0.0), vec2(0.999));
            let t = vec2<i32>(card.atlas.xy) + vec2<i32>(uv * vec2<f32>(card.atlas.zw));
            let d = textureLoad(cache_depth, t, 0).r;
            let hit_depth = 0.5 - 0.5 * local.z / card.extent.z;
            if d >= 1.0 {
                empty += 1u;
            } else if d < hit_depth {
                // The captured surface is in front of the point (an occluder).
                in_front += 1u;
            } else {
                behind += 1u;
            }
        }
    }
    if facing_cards == 0u {
        return vec3(1.0, 0.0, 0.0);
    }
    if inside == 0u {
        // Dark orange: slightly outside (less than 25 cm); orange: far.
        return select(vec3(1.0, 0.5, 0.0), vec3(0.45, 0.25, 0.0), nearest < 0.25);
    }
    if captured == 0u {
        return vec3(0.0, 0.3, 1.0);
    }
    // Pink: captured surface in front of the point; green: behind (the distance
    // field hit where there is nothing); purple: empty texel in the capture.
    if in_front > 0u {
        return vec3(1.0, 0.0, 1.0);
    }
    if behind > 0u {
        return vec3(0.0, 1.0, 0.0);
    }
    return vec3(0.15, 0.0, 0.4);
}

fn visualize_mode(mode: u32, pixel: vec2<i32>) -> vec3<f32> {
    // SDF / hardware RT: the gather traces the right half with ray queries.
    if mode == MODE_TRANSLUCENCY_VOLUME {
        return visualize_translucency_volume(pixel);
    }
    if mode == MODE_RT_COMPARE {
        let half = i32(textureDimensions(depth_buffer).x / 2u);
        if abs(pixel.x - half) < 1 {
            return vec3(1.0);
        }
        return visualize_gather(MODE_INDIRECT_DIFFUSE, pixel);
    }
    if mode >= MODE_RADIANCE_CACHE {
        return visualize_radiance_cache(mode, pixel);
    }
    if mode >= MODE_INDIRECT_DIFFUSE {
        return visualize_gather(mode, pixel);
    }
    if mode >= MODE_CARD_PLACEMENT {
        return visualize_surface_cache(mode, pixel);
    }
    if mode >= MODE_MESH_SDF {
        return visualize_sdf(mode, pixel);
    }
    let depth = textureLoad(depth_buffer, pixel, 0);
    if mode != MODE_OVERVIEW && depth <= 0.0 {
        return sky_pattern(pixel);
    }
    let g = textureLoad(gbuffer, pixel, 0);
    let color_roughness = unpack4x8unorm(g.x);
    let props = unpack4x8unorm(g.z);
    switch mode {
        case MODE_BASE_COLOR: {
            return pow(color_roughness.rgb, vec3(2.2));
        }
        case MODE_NORMAL: {
            return unpack_normal(g.w) * 0.5 + 0.5;
        }
        case MODE_ROUGHNESS: {
            return vec3(color_roughness.a);
        }
        case MODE_METALLIC: {
            return vec3(props.y);
        }
        case MODE_EMISSIVE: {
            // The emissive in the G-buffer is already multiplied by the view exposure.
            let e = rgb9e5_to_vec3(g.y);
            return e / (1.0 + e);
        }
        case MODE_DEPTH: {
            // Infinite reverse-Z: linear depth = near / depth.
            let linear_depth = view.clip_from_view[3][2] / depth;
            // Logarithmic scale from 0.1 m to 1 km.
            let t = (log2(linear_depth) - log2(0.1)) / (log2(1000.0) - log2(0.1));
            return turbo(t);
        }
        default: {
            return vec3(1.0, 0.0, 1.0);
        }
    }
}

@fragment
fn fragment(in: FullscreenInput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(source));
    // What the camera drew, G-buffer and light, is smaller than the view under a temporal
    // upscaling: the modes work in its pixels.
    let drawn = vec2<f32>(textureDimensions(depth_buffer));
    if params.mode != MODE_OVERVIEW {
        return vec4(visualize_mode(params.mode, vec2<i32>(min(in.uv * drawn, drawn - 1.0))), 1.0);
    }

    // Overview: tiles that are the whole view scaled down (so they keep its
    // aspect ratio), each with a one-pixel dark edge. Outside the tiles, a
    // dark background.
    for (var i = 0u; i < min(params.tile_count, OVERVIEW_MAX_TILES); i++) {
        let tile = params.tiles[i];
        let corner = tile.rect.xy;
        let extent = tile.rect.zw;
        if any(in.uv < corner) || any(in.uv >= corner + extent) {
            continue;
        }
        let local_uv = (in.uv - corner) / extent;
        let tile_pixel = local_uv * extent * size;
        if any(tile_pixel < vec2(1.0)) || any(tile_pixel > extent * size - 1.0) {
            return vec4(0.0, 0.0, 0.0, 1.0);
        }
        let at = local_uv * size;
        if tile.mode.y == 1u {
            // The final image scaled down: four taps a texel apart in the
            // tile, so it does not shimmer as a single point sample would.
            let step = 0.25 / extent;
            var color = vec3(0.0);
            for (var k = 0u; k < 4u; k++) {
                let offset = vec2(select(-1.0, 1.0, (k & 1u) == 1u), select(-1.0, 1.0, k >= 2u)) * step;
                color += textureLoad(source, vec2<i32>(clamp(at + offset, vec2(0.0), size - 1.0)), 0).rgb;
            }
            return vec4(color * 0.25, 1.0);
        }
        return vec4(visualize_mode(tile.mode.x, vec2<i32>(clamp(local_uv * drawn, vec2(0.0), drawn - 1.0))), 1.0);
    }
    return vec4(0.02, 0.02, 0.025, 1.0);
}
