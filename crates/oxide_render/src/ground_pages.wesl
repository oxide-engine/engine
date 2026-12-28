// The look of the ground from its pages (`ground_pages.rs`): colour, normal, roughness,
// occlusion and metallic of the terrain with the decals and the roads on it, at the price of
// a few reads.
//
// The bindings are of group 0 in Facet, and of the material in the pipelines of Bevy
// (`GROUND_IN_MATERIAL`): the terrain and the graph materials.

import oxide_render::ground::{Ground, GroundPlace};

@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(145) var<storage, read> ground: Ground;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(50) var<storage, read> ground: Ground;
@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(147) var ground_color: texture_2d_array<f32>;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(54) var ground_color: texture_2d_array<f32>;
@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(148) var ground_page_sampler: sampler;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(59) var ground_page_sampler: sampler;
@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(149) var ground_normal: texture_2d_array<f32>;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(55) var ground_normal: texture_2d_array<f32>;
@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(150) var ground_surface: texture_2d_array<f32>;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(58) var ground_surface: texture_2d_array<f32>;
// The height of the ground, in the levels around the camera (`ground.rs`).
@if(GROUND_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(151) var ground_height: texture_2d_array<f32>;
@if(!GROUND_IN_MATERIAL)
@group(0) @binding(53) var ground_height: texture_2d_array<f32>;

// `PAGE`, `BORDER` and `SLOT` in `virtual_texture/cache.rs`.
const GROUND_PAGE: f32 = 128.0;
const GROUND_BORDER: f32 = 4.0;
const GROUND_SLOT: f32 = 136.0;
// The sampler looks at the short side of a pixel, up to this many times shorter than the
// long one. Twice as much takes two or three times the pages on flat ground, for a sharpness
// that is hard to see at that angle.
const GROUND_ANISOTROPY: f32 = 4.0;
// The longest that a pixel may be in a page, in texels: beyond, the filter would read past
// the border.
const GROUND_REACH_IN_PAGE: f32 = 7.0;

// What the pages say of a point.
struct GroundSurface {
    color: vec3<f32>,
    metallic: f32,
    // In the space of the terrain.
    normal: vec3<f32>,
    roughness: f32,
    occlusion: f32,
    // 0 where there are no pages, 1 well inside.
    weight: f32,
    // The layers of the terrain changed since the page was drawn (`OLD` in
    // `virtual_texture/cache.rs`).
    old: bool,
    // Decals or roads are on the page (`COVERED`): only the page has them.
    covered: bool,
    // For the view modes: the level that was wanted, the one that was read, and the slot.
    wanted: f32,
    level: f32,
    entry: u32,
}

// The level whose texels are as large as a pixel. `dx`, `dy`: from a pixel to the next
// ones, in metres. Negative when even the finest level is too coarse.
fn ground_level(dx: vec2<f32>, dy: vec2<f32>) -> f32 {
    let across = length(dx);
    let down = length(dy);
    let size = max(min(across, down), max(across, down) / GROUND_ANISOTROPY);
    return log2(max(size, 1e-7) / ground.page_texel);
}

// A step from a pixel to the next one, for ground whose stones have sides much steeper than
// it: they are small, and would ask for pages far finer than the ones around. `pixel`: metres
// a pixel is wide there. `up`: how much the ground, without its stones, looks up.
fn ground_step(step: vec2<f32>, pixel: f32, up: f32) -> vec2<f32> {
    return step * max(1.0, pixel * up / max(length(step), 1e-9));
}

// How much the pages count for who can work out the layers instead: not where they are
// sharper, because the point is very near, or its page is out of reach or has still to come
// after a jump of the camera, nor where they have just changed. What is drawn over the layers
// is only in the pages.
fn ground_trust(look: GroundSurface, level: f32) -> f32 {
    if look.covered || look.weight <= 0.0 {
        return look.weight;
    }
    if look.old {
        return 0.0;
    }
    // A page that has just come is less than a level away.
    return look.weight * smoothstep(-1.6, -0.6, level) * (1.0 - smoothstep(1.0, 2.0, look.level - max(look.wanted, 0.0)));
}

// How far inside the area of the pages a point is, from 0 to 1.
fn ground_area_weight(xy: vec2<f32>) -> f32 {
    if ground.page_levels == 0u {
        return 0.0;
    }
    let from_border = min(xy - ground.area.xy, ground.area.zw - xy);
    return saturate(min(from_border.x, from_border.y) * 2.0);
}

// The word of a page in the table, 0 if it is not there.
fn ground_page_entry(level: i32, page: vec2<i32>) -> u32 {
    let side = i32(ground.page_window);
    let two = ground.page_origins[level >> 1u];
    let origin = select(two.xy, two.zw, (level & 1) == 1);
    let inside = page - origin;
    if any(inside < vec2<i32>(0)) || any(inside >= vec2<i32>(side)) {
        return 0u;
    }
    let cell = page & vec2<i32>(side - 1);
    return ground.page_table[(level * side + cell.y) * side + cell.x];
}

// Where a point falls in the atlas: `xy` its texels in the layer, `z` the layer.
fn ground_page_place(entry: u32, in_page: vec2<f32>) -> vec3<f32> {
    let slot = entry & 0xffffu;
    let per_layer = ground.atlas_slots * ground.atlas_slots;
    let at = slot % per_layer;
    let corner = vec2<f32>(vec2<u32>(at % ground.atlas_slots, at / ground.atlas_slots)) * GROUND_SLOT;
    return vec3<f32>(corner + GROUND_BORDER + in_page * GROUND_PAGE, f32(slot / per_layer));
}

struct GroundTexels {
    color: vec4<f32>,
    normal: vec2<f32>,
    surface: vec2<f32>,
}

fn ground_page_texels(entry: u32, level: i32, xy: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> GroundTexels {
    let texel = ground.page_texel * exp2(f32(level));
    let place = ground_page_place(entry, fract(xy / (texel * GROUND_PAGE)));
    let layer = i32(place.z);
    let uv = place.xy / ground.atlas_side;
    let longest = max(max(length(dx), length(dy)) / texel, 1e-6);
    let to_uv = min(1.0, GROUND_REACH_IN_PAGE / longest) / (texel * ground.atlas_side);
    let ddx = dx * to_uv;
    let ddy = dy * to_uv;
    return GroundTexels(
        textureSampleGrad(ground_color, ground_page_sampler, uv, layer, ddx, ddy),
        textureSampleGrad(ground_normal, ground_page_sampler, uv, layer, ddx, ddy).xy,
        textureSampleGrad(ground_surface, ground_page_sampler, uv, layer, ddx, ddy).xy,
    );
}

// The look of the ground at `xy`, in the space of the terrain, for a pixel that goes from
// there to `xy + dx` and `xy + dy`. A page that is not there is seen as the coarser one, and
// one that has just come appears little by little.
fn ground_surface_at(xy: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> GroundSurface {
    var out: GroundSurface;
    out.weight = ground_area_weight(xy);
    if out.weight <= 0.0 {
        return out;
    }
    let last = i32(ground.page_levels) - 1;
    let wanted = clamp(ground_level(dx, dy) + ground.page_bias, 0.0, f32(last));
    let pages = xy / (ground.page_texel * GROUND_PAGE);
    var level = i32(floor(wanted));
    var entry = 0u;
    loop {
        entry = ground_page_entry(level, vec2<i32>(floor(pages * exp2(f32(-level)))));
        if entry != 0u || level >= last {
            break;
        }
        level += 1;
    }
    if entry == 0u {
        out.weight = 0.0;
        return out;
    }
    let appeared = f32((entry >> 16u) & 31u) / 31.0;
    var at = max(wanted, f32(level) + select(1.0 - appeared, 0.0, level == last));
    let near = i32(floor(at));
    if near > level {
        entry = ground_page_entry(near, vec2<i32>(floor(pages * exp2(f32(-near)))));
    }
    var texels = ground_page_texels(entry, near, xy, dx, dy);
    let part = at - f32(near);
    if part > 0.01 && near < last {
        let coarse = near + 1;
        let behind = ground_page_entry(coarse, vec2<i32>(floor(pages * exp2(f32(-coarse)))));
        if behind != 0u {
            let more = ground_page_texels(behind, coarse, xy, dx, dy);
            texels.color = mix(texels.color, more.color, part);
            texels.normal = mix(texels.normal, more.normal, part);
            texels.surface = mix(texels.surface, more.surface, part);
        }
    }
    let across = texels.normal * 2.0 - 1.0;
    out.color = texels.color.rgb;
    out.metallic = texels.color.a;
    out.normal = vec3<f32>(across, sqrt(max(1.0 - dot(across, across), 0.0)));
    out.roughness = texels.surface.x;
    out.occlusion = texels.surface.y;
    out.old = (entry & 0x40000000u) != 0u;
    out.covered = (entry & 0x20000000u) != 0u;
    out.wanted = wanted;
    out.level = at;
    out.entry = entry;
    return out;
}

// The height of the ground in a level: the four texels around, not every GPU filters
// this format.
fn ground_height_in(uv: vec2<f32>, level: i32) -> f32 {
    let size = i32(ground.size);
    let at = uv * ground.size - 0.5;
    let low = vec2<i32>(floor(at));
    let part = at - floor(at);
    let a = ((low % size) + size) % size;
    let b = (a + 1) % size;
    let first = mix(textureLoad(ground_height, a, level, 0).r, textureLoad(ground_height, vec2<i32>(b.x, a.y), level, 0).r, part.x);
    let second = mix(textureLoad(ground_height, vec2<i32>(a.x, b.y), level, 0).r, textureLoad(ground_height, b, level, 0).r, part.x);
    return mix(first, second, part.y);
}

// The height of the ground at a place of its levels, with the whole relief, in the space
// of the terrain.
fn ground_height_at(place: GroundPlace) -> f32 {
    let fine = ground_height_in(place.uv, place.level);
    if place.blend <= 0.0 {
        return fine;
    }
    return mix(fine, ground_height_in(place.coarse_uv, place.coarse_level), place.blend);
}

// ---------------------------------------------------------------------------
// The view modes of the virtual texture (`Ground.view`).

const GROUND_VIEW_PAGES: u32 = 1u;
const GROUND_VIEW_LEVELS: u32 = 2u;
const GROUND_VIEW_MISSING: u32 = 3u;

fn ground_level_color(level: f32) -> vec3<f32> {
    let hue = fract(level * 0.381966);
    return saturate(abs(fract(hue + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0) * 0.8 + 0.1;
}

// What a view mode shows in place of the colour of the ground.
fn ground_view_color(look: GroundSurface, xy: vec2<f32>) -> vec3<f32> {
    if look.weight <= 0.0 {
        return vec3<f32>(0.25);
    }
    if ground.view == GROUND_VIEW_LEVELS {
        return ground_level_color(floor(look.level));
    }
    if ground.view == GROUND_VIEW_MISSING {
        // Green what is as sharp as it should be, up to red three levels away.
        let off = saturate((look.level - max(look.wanted, floor(look.wanted))) / 3.0);
        return mix(vec3<f32>(0.05, 0.6, 0.1), vec3<f32>(0.9, 0.05, 0.02), off);
    }
    // Each page a colour of its own, with its border.
    let page = xy / (ground.page_texel * GROUND_PAGE * exp2(floor(look.level)));
    let slot = look.entry & 0xffffu;
    let tone = fract(vec3<f32>(f32(slot)) * vec3<f32>(0.754877, 0.569840, 0.447214) + vec3<f32>(0.1, 0.4, 0.7));
    let edge = min(min(fract(page.x), fract(page.y)), min(1.0 - fract(page.x), 1.0 - fract(page.y)));
    return mix(mix(look.color, tone, 0.55), vec3<f32>(1.0), step(edge, 0.012));
}
