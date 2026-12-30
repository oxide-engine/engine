// The shadow of the sun from its virtual shadow map (`docs/virtual-shadow-maps.md`). This text
// goes into Bevy's `shadows.wesl` (`axes.rs`): every shader that asks Bevy for the shadow of
// the sun gets it from here when the light says so.
//
// Bevy's shaders have one texture for the shadows of the directional lights. In virtual mode
// it is ours (`virtual_shadows/mod.rs`): its last layers are the pool of pages, and the first
// pages of the pool hold the page table of each level and the parameters, as numbers of 24
// bits that a depth keeps whole.

const VSM_PAGE: i32 = 128;
const VSM_LEVELS: u32 = 16u;
const VSM_FIRST_TEXEL: f32 = 0.0003125;
const VSM_DEPTH_TEXELS: f32 = 524288.0;
const VSM_ZERO: i32 = 8388608;
const VSM_PHYSICAL: u32 = 0x1fffu;
const VSM_VALID: u32 = 0x2000u;
const VSM_WHOLE: u32 = 0x4000u;
/// The physical page that holds the parameters; those before it hold the tables.
const VSM_PARAMS: i32 = 16;

/// A virtual light: `mark_the_sun` in `virtual_shadows/mod.rs`.
fn vsm_is_virtual(depth_bias: f32) -> bool {
    return depth_bias < 0.0;
}

/// Where the pool is in the texture.
struct VsmPool {
    /// Pages along the side of a layer.
    side: i32,
    /// The first layer of the pool: the others are before it.
    layer: i32,
}

fn vsm_pool() -> VsmPool {
    let size = vec2<i32>(textureDimensions(view_bindings::directional_shadow_textures));
    return VsmPool(size.x / VSM_PAGE, i32(textureNumLayers(view_bindings::directional_shadow_textures)) - 1);
}

/// The corner of a physical page in its layer, and the layer.
fn vsm_physical(pool: VsmPool, page: i32) -> vec3<i32> {
    return vec3((page % pool.side) * VSM_PAGE, ((page / pool.side) % pool.side) * VSM_PAGE, pool.layer - page / (pool.side * pool.side));
}

fn vsm_code(at: vec3<i32>) -> u32 {
    return u32(textureLoad(view_bindings::directional_shadow_textures, at.xy, at.z, 0) * 16777216.0 + 0.5);
}

/// Parameter `index`: `GpuFrame::params` in `virtual_shadows/mod.rs`.
fn vsm_param(pool: VsmPool, index: i32) -> u32 {
    let page = vsm_physical(pool, VSM_PARAMS);
    return vsm_code(vec3(page.x + index % VSM_PAGE, page.y + index / VSM_PAGE, page.z));
}

fn vsm_axis(pool: VsmPool, row: i32) -> vec3<f32> {
    let codes = vec3(vsm_param(pool, row * 3), vsm_param(pool, row * 3 + 1), vsm_param(pool, row * 3 + 2));
    return vec3<f32>(codes) / f32(VSM_ZERO) - 1.0;
}

/// `vsm_level_of` in `virtual_shadows/frame.wesl`.
fn vsm_level_of(pixel: f32, distance: f32, bias: f32) -> u32 {
    let wanted = floor(log2(max(distance * pixel / VSM_FIRST_TEXEL, 1e-6)) + bias);
    let reach = ceil(log2(max(distance / (VSM_FIRST_TEXEL * 7168.0), 1e-6)));
    return u32(clamp(max(wanted, reach), 0.0, 15.0));
}

/// A page of a level as the lighting finds it.
struct VsmPage {
    /// The corner of its physical page and the layer; `z` below zero: no valid page.
    at: vec3<i32>,
    /// Bevy's meshes are in it.
    whole: bool,
}

fn vsm_page(pool: VsmPool, level: u32, page: vec2<i32>, window: vec2<i32>) -> VsmPage {
    let inside = page - window;
    if any(inside < vec2(0)) || any(inside >= vec2(VSM_PAGE)) {
        return VsmPage(vec3(-1), false);
    }
    let slot = page & vec2(VSM_PAGE - 1);
    let table = vsm_physical(pool, i32(level));
    let entry = vsm_code(vec3(table.xy + slot, table.z));
    if (entry & VSM_VALID) == 0u {
        return VsmPage(vec3(-1), false);
    }
    return VsmPage(vsm_physical(pool, i32(entry & VSM_PHYSICAL) - 1), (entry & VSM_WHOLE) != 0u);
}

/// What the level says: how lit the point is, or below zero when it has no page there, and
/// whether everything that casts a shadow is in it.
struct VsmLit {
    lit: f32,
    whole: bool,
}

/// The shadow at `across` metres across the light from the anchor and `towards` metres
/// towards it, in one level: sixteen texels, weighted as the point sits among them.
fn vsm_level_shadow(pool: VsmPool, level: u32, across: vec2<f32>, towards: f32, normal: vec3<f32>, offsets: vec2<f32>) -> VsmLit {
    let base = 16 + i32(level) * 8;
    let anchor_page = vec2(i32(vsm_param(pool, base)), i32(vsm_param(pool, base + 1))) - VSM_ZERO;
    let window = vec2(i32(vsm_param(pool, base + 2)), i32(vsm_param(pool, base + 3))) - VSM_ZERO;
    let texel = VSM_FIRST_TEXEL * f32(1u << level);
    let offset = vec2<f32>(vec2(vsm_param(pool, base + 4), vsm_param(pool, base + 5))) * (texel * f32(VSM_PAGE) / 16777216.0);
    let depth_per_metre = 0.5 / (texel * VSM_DEPTH_TEXELS);
    let anchor_depth = f32(vsm_param(pool, base + 6)) / 16777216.0;

    // Read a little off the surface, along its normal and towards the light: so many texels
    // of the level (`r.shadows.virtual_normal_offset`, `r.shadows.virtual_depth_offset`).
    let at = (across + normal.xy * (offsets.x * texel) + offset) / texel;
    let depth = anchor_depth + (towards + (normal.z * offsets.x + offsets.y) * texel) * depth_per_metre;

    let middle = vsm_page(pool, level, anchor_page + vec2<i32>(floor(at / f32(VSM_PAGE))), window);
    if middle.at.z < 0 {
        return VsmLit(-1.0, false);
    }
    let corner = vec2<i32>(floor(at - 1.5));
    let share = fract(at - 0.5);
    var kept_page = vec2(i32(-2147483647));
    var kept = middle;
    var lit = 0.0;
    var whole = middle.whole;
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let texel_at = corner + vec2(x, y);
            let page = texel_at >> vec2(7u);
            if any(page != kept_page) {
                kept_page = page;
                kept = vsm_page(pool, level, anchor_page + page, window);
            }
            let weight_x = select(select(1.0, share.x, x == 3), 1.0 - share.x, x == 0);
            let weight_y = select(select(1.0, share.y, y == 3), 1.0 - share.y, y == 0);
            // A page that is not there hides nothing.
            var open = 1.0;
            if kept.at.z >= 0 {
                let inside = texel_at & vec2(VSM_PAGE - 1);
                open = f32(textureLoad(view_bindings::directional_shadow_textures, kept.at.xy + inside, kept.at.z, 0) <= depth);
                whole = whole && kept.whole;
            }
            lit += open * weight_x * weight_y;
        }
    }
    return VsmLit(lit / 9.0, whole);
}

/// The shadow of the virtual sun at a point of the world: 1 in the light.
fn vsm_sun_shadow(world: vec3<f32>, surface_normal: vec3<f32>) -> f32 {
    let pool = vsm_pool();
    let axis_x = vsm_axis(pool, 0);
    let axis_y = vsm_axis(pool, 1);
    let axis_z = vsm_axis(pool, 2);
    let anchor = vec3<f32>(vec3(i32(vsm_param(pool, 9)), i32(vsm_param(pool, 10)), i32(vsm_param(pool, 11))) - VSM_ZERO);
    let bias = f32(vsm_param(pool, 12)) / 65536.0 - 8.0;
    let offsets = vec2(f32(vsm_param(pool, 13)), f32(vsm_param(pool, 14))) / 65536.0;
    // `r.shadows.virtual_debug`.
    let debug = vsm_param(pool, 15) & 15u;
    if debug == 9u {
        // No shadow of the sun at all.
        return 1.0;
    }

    let pixel = 2.0 / (abs(view_bindings::view.clip_from_view[1][1]) * view_bindings::view.viewport.w);
    let first = vsm_level_of(pixel, distance(world, view_bindings::view.world_position), bias);

    let from_anchor = world - anchor;
    let across = vec2(dot(axis_x, from_anchor), dot(axis_y, from_anchor));
    let towards = dot(axis_z, from_anchor);
    let normal = vec3(dot(axis_x, surface_normal), dot(axis_y, surface_normal), dot(axis_z, surface_normal));

    // The level of the pixel, or the next wider one that has the page. A page without
    // Bevy's meshes yet says what it knows, and a wider one adds the rest.
    var lit = 1.0;
    for (var level = first; level < VSM_LEVELS; level++) {
        let here = vsm_level_shadow(pool, level, across, towards, normal, offsets);
        if here.lit < 0.0 {
            if debug == 10u {
                // Only the level of the pixel: no wider one in its place.
                return 1.0;
            }
            continue;
        }
        if debug == 11u {
            // Dark where a wider level stands in for the one of the pixel.
            return select(0.0, 1.0, level == first);
        }
        if debug >= 12u && debug <= 14u {
            // Dark only where what casts is more than 8, 64 or 512 texels nearer to the light.
            let far = array(8.0, 64.0, 512.0)[debug - 12u];
            return vsm_level_shadow(pool, level, across, towards, normal, vec2(0.0, far)).lit;
        }
        if debug == 1u {
            // Bands: the level each pixel reads.
            return f32(level & 1u) * 0.75 + 0.25;
        }
        if debug == 2u {
            // Dark where what casts is at the very beginning of what the level tells apart.
            let base = 16 + i32(level) * 8;
            let anchor_page = vec2(i32(vsm_param(pool, base)), i32(vsm_param(pool, base + 1))) - VSM_ZERO;
            let window = vec2(i32(vsm_param(pool, base + 2)), i32(vsm_param(pool, base + 3))) - VSM_ZERO;
            let texel = VSM_FIRST_TEXEL * f32(1u << level);
            let offset = vec2<f32>(vec2(vsm_param(pool, base + 4), vsm_param(pool, base + 5))) * (texel * f32(VSM_PAGE) / 16777216.0);
            let at = vec2<i32>(floor((across + offset) / texel));
            let page = vsm_page(pool, level, anchor_page + (at >> vec2(7u)), window);
            let stored = textureLoad(view_bindings::directional_shadow_textures, page.at.xy + (at & vec2(VSM_PAGE - 1)), page.at.z, 0);
            return select(1.0, 0.0, stored >= 0.9999) * select(0.6, 1.0, stored > 0.0);
        }
        if debug == 7u || debug == 8u {
            // The depth of what casts, or of the point itself: from black to white over
            // sixty-four metres around the anchor.
            let base = 16 + i32(level) * 8;
            let anchor_page = vec2(i32(vsm_param(pool, base)), i32(vsm_param(pool, base + 1))) - VSM_ZERO;
            let window = vec2(i32(vsm_param(pool, base + 2)), i32(vsm_param(pool, base + 3))) - VSM_ZERO;
            let texel = VSM_FIRST_TEXEL * f32(1u << level);
            let offset = vec2<f32>(vec2(vsm_param(pool, base + 4), vsm_param(pool, base + 5))) * (texel * f32(VSM_PAGE) / 16777216.0);
            let anchor_depth = f32(vsm_param(pool, base + 6)) / 16777216.0;
            let depth_per_metre = 0.5 / (texel * VSM_DEPTH_TEXELS);
            let at = vec2<i32>(floor((across + offset) / texel));
            let page = vsm_page(pool, level, anchor_page + (at >> vec2(7u)), window);
            let stored = textureLoad(view_bindings::directional_shadow_textures, page.at.xy + (at & vec2(VSM_PAGE - 1)), page.at.z, 0);
            let metres = select(towards, (stored - anchor_depth) / depth_per_metre, debug == 7u);
            return select(saturate(metres / 128.0 + 0.5), 0.0, debug == 7u && stored <= 0.0);
        }
        lit = min(lit, here.lit);
        if here.whole {
            break;
        }
    }
    return lit;
}

