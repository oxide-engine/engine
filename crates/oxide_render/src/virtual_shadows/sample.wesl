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

/// A number of 24 bits from a texel. The texel holds it over 2^24 with nothing lost, and the
/// product is that number again, exactly: nothing to round. (Adding a half first did harm:
/// from 2^23 on a float has no halves, and every odd number came back as the next one. The
/// pages of one level in two were read a page aside wherever the anchor was on the positive
/// side of an axis of the light.)
fn vsm_code(at: vec3<i32>) -> u32 {
    return u32(textureLoad(view_bindings::directional_shadow_textures, at.xy, at.z, 0) * 16777216.0);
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

/// What the lighting needs of a level: `Level` in `clipmap.rs`, from its texels of the pool.
struct VsmLevel {
    anchor_page: vec2<i32>,
    window: vec2<i32>,
    /// Where the anchor is in its page, in metres.
    offset: vec2<f32>,
    /// Metres along a texel.
    texel: f32,
    /// The depth of the anchor, and what a metre towards the light adds to it.
    anchor_depth: f32,
    depth_per_metre: f32,
}

fn vsm_level(pool: VsmPool, level: u32) -> VsmLevel {
    let base = 16 + i32(level) * 8;
    let texel = VSM_FIRST_TEXEL * f32(1u << level);
    return VsmLevel(
        vec2(i32(vsm_param(pool, base)), i32(vsm_param(pool, base + 1))) - VSM_ZERO,
        vec2(i32(vsm_param(pool, base + 2)), i32(vsm_param(pool, base + 3))) - VSM_ZERO,
        vec2<f32>(vec2(vsm_param(pool, base + 4), vsm_param(pool, base + 5))) * (texel * f32(VSM_PAGE) / 16777216.0),
        texel,
        f32(vsm_param(pool, base + 6)) / 16777216.0,
        0.5 / (texel * VSM_DEPTH_TEXELS),
    );
}

/// The pages the last texels were read from. The filter of a point reads a disc of texels
/// at most a quarter of a page wide, in no order: it falls on up to four pages, two by two,
/// and each has a place of its own here by whether its numbers are odd or even. (With one
/// place, a point near the border of a page looked its pages up again at every texel.)
struct VsmKept {
    page: array<vec2<i32>, 4>,
    /// The corner of the physical page and the layer; `z` below zero: no valid page.
    at: array<vec3<i32>, 4>,
    /// Every page read so far has Bevy's meshes in it.
    whole: bool,
}

fn vsm_nothing_kept() -> VsmKept {
    let none = vec2(i32(-2147483647));
    return VsmKept(array(none, none, none, none), array(vec3(-1), vec3(-1), vec3(-1), vec3(-1)), true);
}

/// The depth a level holds at one of its texels (counted from the corner of the page of
/// the anchor), or below zero where it has no valid page.
fn vsm_stored(pool: VsmPool, level: u32, here: VsmLevel, texel_at: vec2<i32>, kept: ptr<function, VsmKept>) -> f32 {
    let page = texel_at >> vec2(7u);
    let place = (page.x & 1) + (page.y & 1) * 2;
    if any(page != (*kept).page[place]) {
        let found = vsm_page(pool, level, here.anchor_page + page, here.window);
        (*kept).page[place] = page;
        (*kept).at[place] = found.at;
        // A page that is not there says nothing of what is above it: the wider level does.
        // (The filter reads farther around a point than the pages are asked for, and
        // where the pixels change level the page next to theirs is nobody's.)
        (*kept).whole = (*kept).whole && found.whole && found.at.z >= 0;
    }
    let at = (*kept).at[place];
    if at.z < 0 {
        return -1.0;
    }
    return textureLoad(view_bindings::directional_shadow_textures, at.xy + (texel_at & vec2(VSM_PAGE - 1)), at.z, 0);
}

/// What the level says: how lit the point is, or below zero when it has no page there, and
/// whether everything that casts a shadow is in it.
struct VsmLit {
    lit: f32,
    whole: bool,
}

/// The shadow at `across` metres across the light from the anchor and `towards` metres
/// towards it, in one level.
///
/// The sun is a disc (`slope` is the tangent of half its angle): what is far above a point
/// leaves a soft shadow, what touches it a sharp one, as in the cascades
/// (`shaders/sun_shadow.wesl`, whose samples and limits these are). First how high what
/// hides the sun is, then as wide a filter as that makes the penumbra. Where the texels
/// are larger than the penumbra, sixteen of them weighted as the point sits among them.
fn vsm_level_shadow(pool: VsmPool, level: u32, across: vec2<f32>, towards: f32, normal: vec3<f32>, offsets: vec2<f32>, slope: f32, frag_coord_xy: vec2<f32>) -> VsmLit {
    let here = vsm_level(pool, level);
    // Read a little off the surface, along its normal and towards the light: so many texels
    // of the level (`r.shadows.virtual_normal_offset`, `r.shadows.virtual_depth_offset`).
    let at = (across + normal.xy * (offsets.x * here.texel) + here.offset) / here.texel;
    let depth = here.anchor_depth + (towards + (normal.z * offsets.x + offsets.y) * here.texel) * here.depth_per_metre;

    var kept = vsm_nothing_kept();
    if vsm_stored(pool, level, here, vec2<i32>(floor(at)), &kept) < 0.0 {
        return VsmLit(-1.0, false);
    }

    // Everything below is in texels of the level.
    let texel_depth = here.depth_per_metre * here.texel;
    let temporal = view_bindings::view.mip_bias < 0.0;
    let widest = select(SUN_WIDEST_STILL, SUN_WIDEST, temporal);
    let reach = min(slope * SUN_REACH / here.texel, widest);
    if reach >= SUN_NARROWEST * 1.75 {
        var above = 0.0;
        var found = 0.0;
        for (var i = 0u; i < SUN_SEARCH; i++) {
            let p = sun_disc(i, SUN_SEARCH, 0.0) * reach;
            let stored = vsm_stored(pool, level, here, vec2<i32>(floor(at + p.xy)), &kept);
            let height = (stored - depth) / texel_depth;
            // Before the disc of the sun only when it is high enough for how far aside it is.
            if stored >= 0.0 && height > 0.0 && height * slope >= p.z - SUN_NARROWEST {
                above += height;
                found += 1.0;
            }
        }
        if found == 0.0 {
            return VsmLit(1.0, kept.whole);
        }
        // Something high enough all around: no part of the disc of the sun is seen.
        if found == f32(SUN_SEARCH) && above / found * slope >= reach {
            return VsmLit(0.0, kept.whole);
        }
        let radius = min(above / found * slope, reach);
        let all_close = found == f32(SUN_SEARCH) && above / found * slope < reach * 0.5;
        if !all_close && radius >= SUN_NARROWEST {
            var random = 0.0;
            if temporal {
                random = utils::interleaved_gradient_noise(frag_coord_xy, view_bindings::globals.frame_count);
            }
            var lit = 0.0;
            var known = 0.0;
            for (var i = 0u; i < SUN_SAMPLES; i++) {
                let p = sun_disc(i, SUN_SAMPLES, random) * radius;
                // Away from the middle a surface that leans is not a shadow on itself.
                let lean = max(p.z - SUN_NARROWEST, 0.0) * 3.0 * texel_depth;
                let stored = vsm_stored(pool, level, here, vec2<i32>(floor(at + p.xy)), &kept);
                // A page that is not there is not light: it is not counted.
                if stored >= 0.0 {
                    known += 1.0;
                    lit += f32(stored <= depth + lean);
                }
            }
            return VsmLit(lit / max(known, 1.0), kept.whole);
        }
    }

    let corner = vec2<i32>(floor(at - 1.5));
    let share = fract(at - 0.5);
    var lit = 0.0;
    var known = 0.0;
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let weight_x = select(select(1.0, share.x, x == 3), 1.0 - share.x, x == 0);
            let weight_y = select(select(1.0, share.y, y == 3), 1.0 - share.y, y == 0);
            // A page that is not there is not counted.
            let stored = vsm_stored(pool, level, here, corner + vec2(x, y), &kept);
            if stored >= 0.0 {
                known += weight_x * weight_y;
                lit += f32(stored <= depth) * weight_x * weight_y;
            }
        }
    }
    return VsmLit(lit / max(known, 1e-4), kept.whole);
}

/// The shadow of the virtual sun at a point of the world: 1 in the light.
fn vsm_sun_shadow(world: vec3<f32>, surface_normal: vec3<f32>, frag_coord_xy: vec2<f32>, slope: f32) -> f32 {
    let pool = vsm_pool();
    let axis_x = vsm_axis(pool, 0);
    let axis_y = vsm_axis(pool, 1);
    let axis_z = vsm_axis(pool, 2);
    let anchor = vec3<f32>(vec3(i32(vsm_param(pool, 9)), i32(vsm_param(pool, 10)), i32(vsm_param(pool, 11))) - VSM_ZERO);
    let bias = f32(vsm_param(pool, 12)) / 65536.0 - 8.0;
    let offsets = vec2(f32(vsm_param(pool, 13)), f32(vsm_param(pool, 14))) / 65536.0;
    // `r.shadows.virtual_debug`.
    let debug = vsm_param(pool, 15) & 15u;
    if debug == 3u {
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
        let here = vsm_level_shadow(pool, level, across, towards, normal, offsets, slope, frag_coord_xy);
        if here.lit < 0.0 {
            continue;
        }
        if debug == 1u {
            // Bands: the level each pixel reads.
            return f32(level & 1u) * 0.75 + 0.25;
        }
        if debug == 2u {
            // Dark where a wider level stands in for the one of the pixel.
            return select(0.0, 1.0, level == first);
        }
        if debug == 5u {
            // How far above the point what its texel holds is, towards the light: black on
            // the surface itself, white four metres above it or more.
            let info = vsm_level(pool, level);
            var kept = vsm_nothing_kept();
            let stored = vsm_stored(pool, level, info, vec2<i32>(floor((across + info.offset) / info.texel)), &kept);
            return clamp((stored - info.anchor_depth) / info.depth_per_metre - towards, 0.0, 4.0) / 4.0;
        }
        if debug == 4u {
            // The shadow as it is, half as dark, with the borders of the pages of the level
            // each pixel reads drawn black, two texels wide.
            let info = vsm_level(pool, level);
            let in_page = fract((across + info.offset) / (info.texel * f32(VSM_PAGE)));
            return select(here.lit * 0.5 + 0.5, 0.0, any(in_page < vec2(2.0 / f32(VSM_PAGE))));
        }
        lit = min(lit, here.lit);
        if here.whole {
            break;
        }
    }
    return lit;
}

/// What the points of one pixel share when they ask for the shadow of the virtual sun one
/// after the other (the fog marches along a ray): the light, read once, and the level
/// and the pages the last point read from.
var<private> vsm_point_known: bool = false;
var<private> vsm_point_pool: VsmPool;
var<private> vsm_point_axes: mat3x3<f32>;
var<private> vsm_point_anchor: vec3<f32>;
var<private> vsm_point_level: u32 = 0xffffffffu;
var<private> vsm_point_here: VsmLevel;
var<private> vsm_point_kept: VsmKept;

/// The shadow of the virtual sun at a point that is not on a surface: a place in the fog, a
/// particle. 1 in the light. One texel of a wide level, without a filter: around the camera
/// the pages of the levels from 9 on are always there (`coarse` in `pages.wesl`), whatever
/// the pixels ask for, and a point in the air has no pixel to ask for its own. For the fog
/// of the engine and of Bevy and for the particles, which used to look in the cascades.
fn vsm_point_shadow(world: vec3<f32>) -> f32 {
    if !vsm_point_known {
        let pool = vsm_pool();
        vsm_point_pool = pool;
        vsm_point_axes = mat3x3(vsm_axis(pool, 0), vsm_axis(pool, 1), vsm_axis(pool, 2));
        vsm_point_anchor = vec3<f32>(vec3(i32(vsm_param(pool, 9)), i32(vsm_param(pool, 10)), i32(vsm_param(pool, 11))) - VSM_ZERO);
        vsm_point_known = true;
    }
    let pool = vsm_point_pool;
    let from_anchor = world - vsm_point_anchor;
    // (The axes are the columns here.)
    let along = from_anchor * vsm_point_axes;
    // The level whose pages around the camera reach the point: half a page at least.
    let away = distance(world, view_bindings::view.world_position);
    let first = u32(clamp(ceil(log2(max(away, 1e-3) / (VSM_FIRST_TEXEL * 64.0))), 9.0, 15.0));
    var kept = vsm_point_kept;
    var lit = 1.0;
    for (var level = first; level < VSM_LEVELS; level++) {
        if level != vsm_point_level {
            vsm_point_level = level;
            vsm_point_here = vsm_level(pool, level);
            kept = vsm_nothing_kept();
        }
        let here = vsm_point_here;
        let at = (along.xy + here.offset) / here.texel;
        // Two texels towards the light: a point of the fog just over the ground is not under it.
        let depth = here.anchor_depth + (along.z + 2.0 * here.texel) * here.depth_per_metre;
        let stored = vsm_stored(pool, level, here, vec2<i32>(floor(at)), &kept);
        if stored >= 0.0 {
            lit = f32(stored <= depth);
            break;
        }
    }
    vsm_point_kept = kept;
    return lit;
}
