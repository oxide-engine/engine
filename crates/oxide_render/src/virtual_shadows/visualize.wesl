// What the virtual shadow map of the sun is made of, in the place of the picture: the views of the
// group "Virtual Shadow Map" of the editor (`visualize.rs`). They look the pages up as the lighting
// does (`sample.wesl`), and in the records the renderer keeps of them (`pages.wesl`).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import bevy_pbr::render::mesh_view_bindings::{view, lights, directional_shadow_textures};
@if(DEFERRED_PREPASS)
import bevy_pbr::render::mesh_view_bindings::deferred_prepass_texture;
@if(DEFERRED_PREPASS)
import bevy_pbr::deferred::types::unpack_24bit_normal;
@if(DEFERRED_PREPASS)
import bevy_render::utils::octahedral_decode;
import bevy_pbr::render::shadows::{vsm_axis, vsm_is_virtual, vsm_level, vsm_level_of, vsm_param, vsm_physical, vsm_pool, vsm_sun_shadow};

/// `GpuLook` in `visualize.rs`.
struct Look {
    /// One of the `VIEW_` below.
    view: u32,
    /// The frame the records are of.
    frame: u32,
    /// The physical pages of what stands still; after them come those of what moves.
    pool_pages: u32,
    moving_pages: u32,
    /// Those of the levels, or of what is said of a page: the legend has the same.
    colors: array<vec4<f32>, 16>,
}

/// A physical page: `GpuPage` in `mod.rs`.
struct Page {
    level: u32,
    page_x: i32,
    page_y: i32,
    asked: u32,
    epoch: u32,
    light_epoch: u32,
    drift: f32,
    drawn: u32,
}

@group(1) @binding(0) var<uniform> look: Look;
@group(1) @binding(1) var depth_texture: texture_depth_2d;
@group(1) @binding(2) var picture: texture_2d<f32>;
@group(1) @binding(3) var<storage, read> table: array<u32>;
@group(1) @binding(4) var<storage, read> pool: array<Page>;
@group(1) @binding(5) var<storage, read> moving: array<u32>;
@group(1) @binding(6) var<storage, read> lists: array<u32>;

// The views, in the order of `VIEWS` in `visualize.rs`.
const VIEW_MASK: u32 = 0u;
const VIEW_LEVELS: u32 = 1u;
const VIEW_PAGES: u32 = 2u;
const VIEW_CACHE: u32 = 3u;
const VIEW_POOL: u32 = 4u;

// What is said of a page, in the order of `SAYS` in `visualize.rs`.
const ON_SCREEN: u32 = 0u;
const JUST_DRAWN: u32 = 1u;
const MOVES: u32 = 2u;
const STANDS_IN: u32 = 3u;
const OUT_OF_SIGHT: u32 = 4u;
const TABLES: u32 = 5u;

// As in `pages.wesl`.
const FREE: u32 = 0xffffffffu;
const PHYSICAL: u32 = 0x1fffu;
const VALID: u32 = 0x2000u;
const WHOLE: u32 = 0x4000u;
const WITHOUT: u32 = 0xffffffffu;
const RESERVED: u32 = 17u;
const MOVING_PLACED: u32 = 13u;

const LEVELS: u32 = 16u;
const PAGE: f32 = 128.0;
/// For how many frames a page that was drawn is told apart.
const JUST: f32 = 45.0;
/// The parts of the picture that the physical pages leave to the labels.
const ABOVE: f32 = 0.04;
const BELOW: f32 = 0.16;
/// Where nothing is.
const NOTHING: vec3<f32> = vec3(0.012, 0.012, 0.016);

/// Where a point of the world finds its shadow.
struct Found {
    /// The level its pixel asks for, and the one there is a page of: [`LEVELS`] when there is none.
    wanted: u32,
    level: u32,
    page: vec2<i32>,
    /// Its place in the tables, and where the point is in the page, from 0 to 1.
    index: u32,
    inside: vec2<f32>,
}

/// As `vsm_sun_shadow` in `sample.wesl` does.
fn find(world: vec3<f32>) -> Found {
    let pages = vsm_pool();
    let anchor = vec3<f32>(vec3(i32(vsm_param(pages, 9)), i32(vsm_param(pages, 10)), i32(vsm_param(pages, 11))) - 8388608);
    let bias = f32(vsm_param(pages, 12)) / 65536.0 - 8.0;
    let pixel = 2.0 / (abs(view.clip_from_view[1][1]) * view.viewport.w);
    let away = distance(world, view.world_position);
    let wanted = vsm_level_of(select(pixel * away, pixel, view.clip_from_view[3][3] == 1.0), away, bias);
    let from_anchor = world - anchor;
    let across = vec2(dot(vsm_axis(pages, 0), from_anchor), dot(vsm_axis(pages, 1), from_anchor));
    for (var level = wanted; level < LEVELS; level++) {
        let here = vsm_level(pages, level);
        let at = (across + here.offset) / (here.texel * PAGE);
        let page = here.anchor_page + vec2<i32>(floor(at));
        let from_window = page - here.window;
        if any(from_window < vec2(0)) || any(from_window >= vec2(128)) {
            continue;
        }
        let slot = vec2<u32>(page & vec2(127));
        let index = level * 16384u + slot.y * 128u + slot.x;
        if (table[index] & VALID) != 0u {
            return Found(wanted, level, page, index, fract(at));
        }
    }
    return Found(wanted, LEVELS, vec2(0), 0u, vec2(0.0));
}

fn color_of_page(level: u32, page: vec2<i32>) -> vec3<f32> {
    let mixed = (bitcast<u32>(page.x) * 73856093u) ^ (bitcast<u32>(page.y) * 19349663u) ^ (level * 83492791u);
    let random = (mixed ^ (mixed >> 13u)) * 1274126177u;
    let hue = f32(random & 0xffffu) / 65536.0;
    let color = saturate(abs(fract(vec3(hue, hue + 2.0 / 3.0, hue + 1.0 / 3.0)) * 6.0 - 3.0) - 1.0);
    return mix(vec3(0.35), color, 0.75) * (0.6 + 0.4 * f32((random >> 16u) & 0xffu) / 255.0);
}

/// 1 when a page has just been drawn, less and less later.
fn lately(page: Page) -> f32 {
    return saturate(1.0 - f32(look.frame - page.drawn) / JUST);
}

fn color_of_cache(found: Found) -> vec3<f32> {
    let moves = moving[found.index];
    if found.level != found.wanted || (table[found.index] & WHOLE) == 0u || moves == WITHOUT {
        return look.colors[STANDS_IN].rgb;
    }
    let kept = look.colors[select(ON_SCREEN, MOVES, moves != 0u)].rgb;
    return mix(kept, look.colors[JUST_DRAWN].rgb, lately(pool[(table[found.index] & PHYSICAL) - 1u]));
}

/// The light the pages are of.
fn virtual_sun() -> u32 {
    for (var light = 0u; light < lights.n_directional_lights; light++) {
        if vsm_is_virtual(lights.directional_lights[light].shadow_depth_bias) {
            return light;
        }
    }
    return 0u;
}

/// The shadow as the lighting reads it, without the noise that the frames are put together to hide.
fn mask(world: vec3<f32>, normal: vec3<f32>, at: vec2<f32>) -> f32 {
    let sun = virtual_sun();
    if dot(normal, lights.directional_lights[sun].direction_to_light.xyz) <= 0.0 {
        return 0.0;
    }
    let slope = lights.directional_lights[sun].soft_shadow_size;
    var lit = 0.0;
    for (var i = 0u; i < 8u; i++) {
        lit += vsm_sun_shadow(world, normal, at + vec2(f32(i) * 5.0, f32(i) * 11.0), slope);
    }
    return lit / 8.0;
}

/// All the physical pages side by side: what each holds, as a relief, in the color of what it is.
fn physical_pages(uv: vec2<f32>, picture_size: vec2<f32>) -> vec3<f32> {
    let moving_pages = min(lists[MOVING_PLACED], look.moving_pages);
    let pages = look.pool_pages + look.moving_pages;
    // As large as they can be and all in the picture, between the name of the view and its legend.
    let size = picture_size * vec2(1.0, 1.0 - ABOVE - BELOW);
    let columns = ceil(sqrt(f32(pages) * size.x / size.y));
    let side = min(size.x / columns, size.y / ceil(f32(pages) / columns));
    let at = (uv - vec2(0.0, ABOVE)) * picture_size / side;
    if at.y < 0.0 || at.x >= columns {
        return NOTHING;
    }
    let number = u32(at.y) * u32(columns) + u32(at.x);
    let inside = fract(at);
    if number >= look.pool_pages + moving_pages || any(inside < vec2(1.0 / side)) {
        return NOTHING;
    }
    var color = look.colors[MOVES].rgb;
    if number < RESERVED {
        return look.colors[TABLES].rgb;
    } else if number < look.pool_pages {
        let page = pool[number];
        if page.level == FREE {
            return NOTHING;
        }
        color = mix(look.colors[select(OUT_OF_SIGHT, ON_SCREEN, page.asked == look.frame)].rgb, look.colors[JUST_DRAWN].rgb, lately(page));
    }
    let corner = vsm_physical(vsm_pool(), i32(number));
    let texel = vec2<i32>(inside * (PAGE - 1.0));
    let depth = textureLoad(directional_shadow_textures, corner.xy + texel, corner.z, 0);
    if depth <= 0.0 {
        return color * 0.12;
    }
    // Depths are heights, in texels: `VSM_DEPTH_TEXELS` of them each way around the camera.
    let right = textureLoad(directional_shadow_textures, corner.xy + texel + vec2(1, 0), corner.z, 0);
    let above = textureLoad(directional_shadow_textures, corner.xy + texel + vec2(0, 1), corner.z, 0);
    let normal = normalize(vec3((depth - right) * 1048576.0, (depth - above) * 1048576.0, 3.0));
    return color * (0.3 + 1.1 * saturate(dot(normal, vec3(0.45, 0.55, 0.70))));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    if look.view == VIEW_POOL {
        return vec4(physical_pages(in.uv, size), 1.0);
    }
    // (What sharpens the picture leaves values below zero.)
    let grey = max(dot(textureLoad(picture, vec2<i32>(min(in.uv * size, size - 1.0)), 0).rgb, vec3(0.2126, 0.7152, 0.0722)), 0.0);
    // What the camera drew is smaller than the picture under a temporal upscaling: the point is
    // the one of its pixel.
    let drawn = vec2<f32>(textureDimensions(depth_texture));
    let at = vec2<i32>(min(in.uv * drawn, drawn - 1.0));
    let depth = textureLoad(depth_texture, at, 0);
    let from_view = view.world_from_clip * vec4((vec2<f32>(at) + 0.5) / drawn * vec2(2.0, -2.0) + vec2(-1.0, 1.0), max(depth, 1e-9), 1.0);
    let world = from_view.xyz / from_view.w;
    // (Derivatives are taken by every pixel, or by none.) Which way they turn is of the camera.
    var flat_normal = cross(dpdy(world), dpdx(world));
    flat_normal *= select(1.0, -1.0, dot(flat_normal, world - view.world_position) > 0.0);
    if depth <= 0.0 {
        // The sky.
        return vec4(vec3(grey * 0.15), 1.0);
    }
    if look.view == VIEW_MASK {
        @if(DEFERRED_PREPASS)
        let normal = octahedral_decode(unpack_24bit_normal(textureLoad(deferred_prepass_texture, at, 0).a));
        @if(!DEFERRED_PREPASS)
        let normal = flat_normal / max(length(flat_normal), 1e-20);
        return vec4(vec3(0.02 + 0.98 * mask(world, normal, vec2<f32>(at))), 1.0);
    }
    let found = find(world);
    // The scene is seen under the colors.
    let relief = 0.22 + 0.95 * sqrt(grey);
    if found.level >= LEVELS {
        return vec4(look.colors[STANDS_IN].rgb * relief, 1.0);
    }
    var color = vec3(0.0);
    switch look.view {
        case VIEW_LEVELS: {
            color = look.colors[found.level].rgb;
            // Where the page that a pixel asks for is not there.
            let stripe = fract((in.position.x + in.position.y) / 12.0) < 0.25;
            color = select(color, vec3(1.0), found.level != found.wanted && stripe);
        }
        case VIEW_PAGES: {
            color = color_of_page(found.level, found.page);
        }
        default: {
            color = color_of_cache(found);
        }
    }
    // The borders of the pages, two texels wide.
    let border = any(found.inside < vec2(2.0 / PAGE));
    return vec4(color * relief * select(1.0, 0.35, border), 1.0);
}
