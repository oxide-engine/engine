// Which pages of the ground a view would like (`ground_pages.rs`): from its depth, on a pixel
// out of 8×8, another one at every frame. The ground itself is not needed: what is near it,
// the grass, the rocks and what blends with it, wants the same pages.

import bevy_render::view::View;
import oxide_render::ground::{GROUND_REACH, Ground, ground_place};

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var<storage, read> asked_ground: Ground;
@group(0) @binding(3) var heights: texture_2d_array<f32>;
@group(0) @binding(4) var<storage, read_write> requests: array<atomic<u32>>;

struct Immediates {
    pixel: vec2<u32>,
}
var<immediate> immediates: Immediates;

const STEP: u32 = 8u;
const PAGE: f32 = 128.0;
const ANISOTROPY: f32 = 4.0;
// `REQUEST_CAPACITY` in `virtual_texture/requests.rs`.
const REQUEST_CAPACITY: u32 = 8191u;
// Metres above or below the ground where something may still blend with it.
const NEAR_GROUND: f32 = 2.5;

fn world_at(pixel: vec2<i32>, z: f32) -> vec3<f32> {
    let uv = (vec2<f32>(pixel) + 0.5) / view.viewport.zw;
    let world = view.world_from_clip * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, z, 1.0);
    return world.xyz / world.w;
}

fn local_at(pixel: vec2<i32>, z: f32) -> vec3<f32> {
    return (asked_ground.local_from_world * vec4<f32>(world_at(pixel, z), 1.0)).xyz;
}

// From a pixel to the next one along an axis, on the ground that passes under `here` with
// the normal `up`: what is in the pixel may be a blade of grass or a trunk, whose sides are
// upright and would ask for pages far finer than the ground around them.
fn along(pixel: vec2<i32>, axis: vec2<i32>, here: vec3<f32>, z: f32, up: vec3<f32>) -> vec2<f32> {
    let next = local_at(pixel + axis, z);
    let ray = normalize(next - local_at(pixel + axis, 1.0));
    // Seen almost from the side, or from behind, it would go on forever.
    let facing = dot(up, ray);
    let toward = select(-1.0, 1.0, facing >= 0.0) * max(abs(facing), 0.02);
    return (next + ray * (dot(up, here - next) / toward)).xy - here.xy;
}

// Where what is in a pixel looks, from the depth of two pixels beside it.
fn looks(pixel: vec2<i32>, here: vec3<f32>, side: i32) -> vec3<f32> {
    let a = pixel + vec2<i32>(side, 0);
    let b = pixel + vec2<i32>(0, side);
    let depths = vec2<f32>(textureLoad(depth, a, 0), textureLoad(depth, b, 0));
    // The sky, or the border of the picture.
    if any(depths <= vec2<f32>(0.0)) {
        return vec3<f32>(0.0);
    }
    let out = cross(local_at(a, depths.x) - here, local_at(b, depths.y) - here);
    let up = out / max(length(out), 1e-20);
    return select(up, -up, up.z < 0.0);
}

// Where the ground looks, as it is seen, and in `w` 1 for what is not ground: leaves and trunks
// look elsewhere at each pixel, or to the side. On ground that rises in front of the view a level
// taken for flat ground would be far too coarse.
fn seen_up(pixel: vec2<i32>, here: vec3<f32>) -> vec4<f32> {
    const STEEPEST: f32 = 0.4;
    let up = looks(pixel, here, 1);
    let other = looks(pixel, here, -1);
    if up.z < STEEPEST || dot(up, other) < 0.95 {
        // As a slope that faces the view: texels as large as the pixel.
        let away = here.xy - asked_ground.eye.xy;
        return vec4<f32>(-away / max(length(away), 1e-6) * 0.7071, 0.7071, 1.0);
    }
    return vec4<f32>(up, 0.0);
}

fn height_at(texel: vec2<i32>, level: i32) -> f32 {
    let size = i32(asked_ground.size);
    // The levels wrap around.
    return textureLoad(heights, ((texel % size) + size) % size, level, 0).r;
}

// Asks for the page of a point in a level, or for the finest one whose window has it.
fn ask(wanted: i32, xy: vec2<f32>) {
    let side = i32(asked_ground.page_window);
    let last = i32(asked_ground.page_levels) - 1;
    var level = wanted;
    var page: vec2<i32>;
    loop {
        page = vec2<i32>(floor(xy / (asked_ground.page_texel * PAGE * exp2(f32(level)))));
        let two = asked_ground.page_origins[level >> 1u];
        let inside = page - select(two.xy, two.zw, (level & 1) == 1);
        if all(inside >= vec2<i32>(0)) && all(inside < vec2<i32>(side)) {
            break;
        }
        level += 1;
        if level > last {
            return;
        }
    }
    let cell = page & vec2<i32>(side - 1);
    let index = u32((level * side + cell.y) * side + cell.x);
    let word = REQUEST_CAPACITY + 1u + (index >> 5u);
    let bit = 1u << (index & 31u);
    if (atomicOr(&requests[word], bit) & bit) != 0u {
        return;
    }
    let at = atomicAdd(&requests[0], 1u);
    if at < REQUEST_CAPACITY {
        // The window may have moved when this is read: the page says itself which one it is
        // (`request_of` in `ground_pages.rs`).
        atomicStore(&requests[at + 1u], (u32(level) << 28u) | ((u32(page.y) & 0x3fffu) << 14u) | (u32(page.x) & 0x3fffu));
    }
}

@compute @workgroup_size(8, 8)
fn ground_feedback(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = vec2<i32>(id.xy * STEP + immediates.pixel);
    if any(vec2<f32>(pixel) >= view.viewport.zw) || asked_ground.page_levels == 0u {
        return;
    }
    let z = textureLoad(depth, pixel, 0);
    // The sky.
    if z <= 0.0 {
        return;
    }
    let here = local_at(pixel, z);
    if any(here.xy < asked_ground.area.xy) || any(here.xy > asked_ground.area.zw) {
        return;
    }
    // Beyond the known shape, the one that is seen.
    let seen = seen_up(pixel, here);
    var up = seen.xyz;
    var above = seen.w;
    // Leaves and walls far above the ground do not look at it.
    if asked_ground.levels > 0.5 {
        let place = ground_place(here.xy, 0.0, asked_ground.eye.xy, asked_ground.size, asked_ground.finest, asked_ground.levels);
        if place.inside > 0.5 {
            let texel = vec2<i32>(floor(fract(place.uv) * asked_ground.size));
            let height = height_at(texel, place.level);
            let distance = distance(here, asked_ground.eye);
            if abs(here.z - height) > NEAR_GROUND + distance * 0.02 {
                return;
            }
            // The plants and the rocks only blend with it: a level less is enough, and the
            // ground seen between them asks for itself.
            above = select(0.0, 1.0, abs(here.z - height) > 0.2 + distance * 0.005);
            // From a coarser level: the slope, not the sides of the stones.
            let wide = min(place.level + 4, i32(asked_ground.levels) - 1);
            let step = exp2(f32(wide)) * GROUND_REACH / asked_ground.size;
            let around = vec2<i32>(floor(here.xy / step));
            up = normalize(vec3<f32>(
                height_at(around - vec2<i32>(1, 0), wide) - height_at(around + vec2<i32>(1, 0), wide),
                height_at(around - vec2<i32>(0, 1), wide) - height_at(around + vec2<i32>(0, 1), wide),
                2.0 * step,
            ));
        }
    }
    let bias = exp2(view.mip_bias);
    // `ground_step` in `ground_pages.wesl`.
    let least = distance(local_at(pixel + vec2<i32>(0, 1), z), here) * up.z;
    let across = max(length(along(pixel, vec2<i32>(1, 0), here, z, up)), least) * bias;
    let down = max(length(along(pixel, vec2<i32>(0, 1), here, z, up)), least) * bias;
    // `ground_level` in `ground_pages.wesl`.
    let size = max(min(across, down), max(across, down) / ANISOTROPY);
    let last = f32(asked_ground.page_levels) - 1.0;
    let level = i32(clamp(log2(max(size, 1e-7) / asked_ground.page_texel) + asked_ground.page_bias + above, 0.0, last));
    ask(level, here.xy);
}
