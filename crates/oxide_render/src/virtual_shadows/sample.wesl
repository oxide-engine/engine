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
/// `VSM_SOFT_LEVEL` in `virtual_shadows/frame.wesl`.
const VSM_SOFT_LEVEL: u32 = 6u;

/// A virtual light: `VIRTUAL_BIAS` in `virtual_shadows/mod.rs`. (A light may well have been given a
/// bias a little below zero.)
fn vsm_is_virtual(depth_bias: f32) -> bool {
    return depth_bias < -1e8;
}

/// Where the pool is in the texture.
struct VsmPool {
    /// How many pages the side of a layer has is a power of two: which one.
    side: u32,
    /// The first layer of the pool: the others are before it.
    layer: i32,
}

fn vsm_pool() -> VsmPool {
    let size = textureDimensions(view_bindings::directional_shadow_textures).x;
    return VsmPool(firstTrailingBit(size) - 7u, i32(textureNumLayers(view_bindings::directional_shadow_textures)) - 1);
}

/// The corner of a physical page in its layer, and the layer. (With shifts: dividing by a
/// number that the compiler does not know takes tens of instructions, and the fog looks up
/// pages all along its rays.)
fn vsm_physical(pool: VsmPool, page: i32) -> vec3<i32> {
    let in_row = (1 << pool.side) - 1;
    return vec3((page & in_row) * VSM_PAGE, ((page >> pool.side) & in_row) * VSM_PAGE, pool.layer - (page >> (2u * pool.side)));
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
    return vsm_code(vec3(page.x + (index & (VSM_PAGE - 1)), page.y + (index >> 7u), page.z));
}

fn vsm_axis(pool: VsmPool, row: i32) -> vec3<f32> {
    let codes = vec3(vsm_param(pool, row * 3), vsm_param(pool, row * 3 + 1), vsm_param(pool, row * 3 + 2));
    return vec3<f32>(codes) / f32(VSM_ZERO) - 1.0;
}

/// `vsm_level_of` in `virtual_shadows/frame.wesl`.
fn vsm_level_of(footprint: f32, distance: f32, bias: f32) -> u32 {
    let wanted = floor(log2(max(footprint / VSM_FIRST_TEXEL, 1e-6)) + bias);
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

/// The pages under the filter of a point. A disc of texels less than a page wide falls on
/// one, on two or on four around a corner: they are looked up once, before the samples, and
/// each sample picks its own. (Looked up as the samples came to them, and kept in arrays with a
/// place each, they cost more than the samples.)
struct VsmPages {
    /// The page of the first texel; the others are the next ones along x, along y, along both.
    first: vec2<i32>,
    /// The corner of each physical page and its layer; `z` below zero: no valid page there.
    at: vec3<i32>,
    at_x: vec3<i32>,
    at_y: vec3<i32>,
    at_xy: vec3<i32>,
    /// They are all there, and Bevy's meshes are in all of them. A page that is not there
    /// says nothing of what is above it: the wider level does. (The filter reads farther
    /// around a point than the pages are asked for, and where the pixels change level the
    /// page next to theirs is nobody's.)
    whole: bool,
}

/// The pages from texel `low` to texel `high` of a level, less than a page apart, counted from
/// the corner of the page of the anchor.
fn vsm_pages(pool: VsmPool, level: u32, here: VsmLevel, low: vec2<i32>, high: vec2<i32>) -> VsmPages {
    let first = low >> vec2(7u);
    let more = (high >> vec2(7u)) > first;
    let none = vec3(-1);
    let page = vsm_page(pool, level, here.anchor_page + first, here.window);
    var pages = VsmPages(first, page.at, none, none, none, page.whole);
    if more.x {
        let next = vsm_page(pool, level, here.anchor_page + first + vec2(1, 0), here.window);
        pages.at_x = next.at;
        pages.whole = pages.whole && next.whole;
    }
    if more.y {
        let next = vsm_page(pool, level, here.anchor_page + first + vec2(0, 1), here.window);
        pages.at_y = next.at;
        pages.whole = pages.whole && next.whole;
        if more.x {
            let last = vsm_page(pool, level, here.anchor_page + first + vec2(1, 1), here.window);
            pages.at_xy = last.at;
            pages.whole = pages.whole && last.whole;
        }
    }
    return pages;
}

/// The depth a level holds at one of its texels (counted from the corner of the page of the
/// anchor), or below zero where it has no valid page.
fn vsm_stored(pages: VsmPages, texel_at: vec2<i32>) -> f32 {
    let beyond = (texel_at >> vec2(7u)) > pages.first;
    let at = select(select(pages.at, pages.at_x, beyond.x), select(pages.at_y, pages.at_xy, beyond.x), beyond.y);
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

/// A point as the levels see it.
struct VsmPoint {
    /// Metres across the light from the anchor, and towards it.
    across: vec2<f32>,
    towards: f32,
    /// The normal of the surface, along the axes of the light.
    normal: vec3<f32>,
    /// `r.shadows.virtual_normal_offset` and `r.shadows.virtual_depth_offset`.
    offsets: vec2<f32>,
    /// The tangent of half the angle of the sun.
    slope: f32,
    frag_coord_xy: vec2<f32>,
}

/// The widest penumbra the filter of a level can make, in texels.
fn vsm_widest() -> f32 {
    return select(SUN_WIDEST_STILL, SUN_WIDEST, view_bindings::view.mip_bias < 0.0);
}

/// A level opened around a point.
struct VsmOpen {
    here: VsmLevel,
    pages: VsmPages,
    /// The point in texels of the level, and its depth, a little off its surface.
    at: vec2<f32>,
    depth: f32,
    /// What a texel towards the light adds to a depth.
    texel_depth: f32,
}

/// Opens a level around a point, for samples up to `far` texels from it.
fn vsm_open(pool: VsmPool, level: u32, point: VsmPoint, far: f32) -> VsmOpen {
    let here = vsm_level(pool, level);
    // Read a little off the surface, along its normal and towards the light: so many texels
    // of the level.
    let offsets = point.offsets * here.texel;
    let at = (point.across + point.normal.xy * offsets.x + here.offset) / here.texel;
    let depth = here.anchor_depth + (point.towards + point.normal.z * offsets.x + offsets.y) * here.depth_per_metre;
    // As far as the disc goes, or the sixteen texels.
    let around = max(far, 2.5);
    let pages = vsm_pages(pool, level, here, vec2<i32>(floor(at - around)), vec2<i32>(floor(at + around)));
    return VsmOpen(here, pages, at, depth, here.depth_per_metre * here.texel);
}

/// Whether the level has the page the point is in.
fn vsm_there(open: VsmOpen) -> bool {
    return vsm_stored(open.pages, vec2<i32>(floor(open.at))) >= 0.0;
}

/// What hides the sun around a point: how high it is on average, in texels, and in how many of
/// `SUN_SEARCH` places it is, over a disc `reach` texels wide.
fn vsm_search(open: VsmOpen, slope: f32, reach: f32) -> vec2<f32> {
    var above = 0.0;
    var found = 0.0;
    for (var i = 0u; i < SUN_SEARCH; i++) {
        let p = sun_disc(i, SUN_SEARCH, 0.0) * reach;
        let stored = vsm_stored(open.pages, vec2<i32>(floor(open.at + p.xy)));
        let height = (stored - open.depth) / open.texel_depth;
        // Before the disc of the sun only when it is high enough for how far aside it is.
        // (Where there is no page `stored` is below everything.)
        if height > 0.0 && height * slope >= p.z - SUN_NARROWEST {
            above += height;
            found += 1.0;
        }
    }
    return vec2(above / max(found, 1.0), found);
}

/// How lit a point is, over a disc of `radius` texels, or where that is narrower than the texels
/// can show over sixteen of them, weighted as the point sits among them.
fn vsm_filter(open: VsmOpen, radius: f32, frag_coord_xy: vec2<f32>) -> f32 {
    var lit = 0.0;
    var known = 0.0;
    if radius >= SUN_NARROWEST {
        var random = 0.0;
        if view_bindings::view.mip_bias < 0.0 {
            random = utils::interleaved_gradient_noise(frag_coord_xy, view_bindings::globals.frame_count);
        }
        for (var i = 0u; i < SUN_SAMPLES; i++) {
            let p = sun_disc(i, SUN_SAMPLES, random) * radius;
            // Away from the middle a surface that leans is not a shadow on itself.
            let lean = open.depth + max(p.z - SUN_NARROWEST, 0.0) * 3.0 * open.texel_depth;
            let stored = vsm_stored(open.pages, vec2<i32>(floor(open.at + p.xy)));
            // A page that is not there is not light: it is not counted.
            if stored >= 0.0 {
                known += 1.0;
                lit += f32(stored <= lean);
            }
        }
        return lit / max(known, 1.0);
    }
    let corner = vec2<i32>(floor(open.at - 1.5));
    let share = fract(open.at - 0.5);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let weight_x = select(select(1.0, share.x, x == 3), 1.0 - share.x, x == 0);
            let weight_y = select(select(1.0, share.y, y == 3), 1.0 - share.y, y == 0);
            let stored = vsm_stored(open.pages, corner + vec2(x, y));
            if stored >= 0.0 {
                known += weight_x * weight_y;
                lit += f32(stored <= open.depth) * weight_x * weight_y;
            }
        }
    }
    return lit / max(known, 1e-4);
}

/// The shadow at a point in one level.
///
/// The sun is a disc: what is far above a point leaves a soft shadow, what touches it a sharp
/// one, as in the cascades (`shaders/sun_shadow.wesl`, whose samples and limits these are).
/// First how high what hides the sun is, then as wide a filter as that makes the penumbra.
fn vsm_level_shadow(pool: VsmPool, level: u32, point: VsmPoint) -> VsmLit {
    let reach = min(point.slope * SUN_REACH / (VSM_FIRST_TEXEL * f32(1u << level)), vsm_widest());
    let open = vsm_open(pool, level, point, reach);
    if !vsm_there(open) {
        return VsmLit(-1.0, false);
    }
    var radius = 0.0;
    if reach >= SUN_NARROWEST * 1.75 {
        let over = vsm_search(open, point.slope, reach);
        if over.y == 0.0 {
            return VsmLit(1.0, open.pages.whole);
        }
        radius = min(over.x * point.slope, reach);
        if over.y == f32(SUN_SEARCH) {
            // Something high enough all around: no part of the disc of the sun is seen.
            if radius >= reach {
                return VsmLit(0.0, open.pages.whole);
            }
            // Something low all around: no wide edge to soften.
            radius = select(radius, 0.0, radius < reach * 0.5);
        }
    }
    return VsmLit(vsm_filter(open, radius, point.frag_coord_xy), open.pages.whole);
}

/// The same in level `first`, or in the next wider one that has the page. A page without
/// Bevy's meshes yet says what it knows, and a wider one adds the rest.
fn vsm_shadow_from(pool: VsmPool, first: u32, point: VsmPoint) -> f32 {
    var lit = 1.0;
    for (var level = first; level < VSM_LEVELS; level++) {
        let here = vsm_level_shadow(pool, level, point);
        if here.lit < 0.0 {
            continue;
        }
        lit = min(lit, here.lit);
        if here.whole {
            break;
        }
    }
    return lit;
}

/// The shadow at a point near the camera, whose pixel reads level `first`.
///
/// The texels there are so fine that the filter of the level is a few centimetres wide at
/// most, and the penumbra of a tree fifteen metres high is ten: under it the ground had
/// spots of light with sharp edges. So how high what hides the sun is, is asked first in a
/// wider level (`mark` in `pages.wesl` asks for its page too), and a penumbra that does not fit
/// the level of the pixel is made in one in which it does.
fn vsm_near_shadow(pool: VsmPool, first: u32, point: VsmPoint) -> f32 {
    let widest = vsm_widest();
    let texel = VSM_FIRST_TEXEL * f32(1u << VSM_SOFT_LEVEL);
    let reach = min(point.slope * SUN_REACH / texel, widest);
    let open = vsm_open(pool, VSM_SOFT_LEVEL, point, reach);
    if vsm_there(open) && open.pages.whole {
        let over = vsm_search(open, point.slope, reach);
        if over.y == f32(SUN_SEARCH) && over.x * point.slope >= reach {
            // In the shade of a wood nothing else is to be read.
            return 0.0;
        }
        // In metres, and the widest the level of the pixel can make.
        let radius = min(over.x * point.slope, reach) * texel;
        let fits = widest * VSM_FIRST_TEXEL * f32(1u << first);
        if over.y > 0.0 && radius > fits {
            // A level between the two, where the finer pixels have one: that of what moves.
            if first < VSM_SOFT_LEVEL - 2u && radius <= widest * texel * 0.25 {
                let between = vsm_open(pool, VSM_SOFT_LEVEL - 2u, point, radius * 4.0 / texel);
                if vsm_there(between) && between.pages.whole {
                    return vsm_filter(between, radius * 4.0 / texel, point.frag_coord_xy);
                }
            }
            return vsm_filter(open, radius / texel, point.frag_coord_xy);
        }
    }
    return vsm_shadow_from(pool, first, point);
}

/// `r.shadows.virtual_debug`, from 1 to 5: what the pixel reads from.
fn vsm_look_inside(pool: VsmPool, first: u32, point: VsmPoint, debug: u32) -> f32 {
    var level = first;
    var here = vsm_level_shadow(pool, level, point);
    while here.lit < 0.0 && level + 1u < VSM_LEVELS {
        level++;
        here = vsm_level_shadow(pool, level, point);
    }
    let info = vsm_level(pool, level);
    let texels = (point.across + info.offset) / info.texel;
    switch debug {
        case 1u: {
            // Bands: the level each pixel reads.
            return f32(level & 1u) * 0.75 + 0.25;
        }
        case 2u: {
            // Dark where a wider level stands in for the one of the pixel.
            return select(0.0, 1.0, level == first);
        }
        case 4u: {
            // The shadow as it is, half as dark, with the borders of the pages of the level
            // each pixel reads drawn black, two texels wide.
            return select(here.lit * 0.5 + 0.5, 0.0, any(fract(texels / f32(VSM_PAGE)) < vec2(2.0 / f32(VSM_PAGE))));
        }
        case 5u: {
            // How far above the point what its texel holds is, towards the light: black on
            // the surface itself, white four metres above it or more.
            let texel_at = vec2<i32>(floor(texels));
            let stored = vsm_stored(vsm_pages(pool, level, info, texel_at, texel_at), texel_at);
            return clamp((stored - info.anchor_depth) / info.depth_per_metre - point.towards, 0.0, 4.0) / 4.0;
        }
        default: {
            // 3: no shadow of the sun at all.
            return 1.0;
        }
    }
}

/// The shadow of the virtual sun at a point of the world: 1 in the light.
fn vsm_sun_shadow(world: vec3<f32>, surface_normal: vec3<f32>, frag_coord_xy: vec2<f32>, slope: f32) -> f32 {
    let pool = vsm_pool();
    let axis_x = vsm_axis(pool, 0);
    let axis_y = vsm_axis(pool, 1);
    let axis_z = vsm_axis(pool, 2);
    let anchor = vec3<f32>(vec3(i32(vsm_param(pool, 9)), i32(vsm_param(pool, 10)), i32(vsm_param(pool, 11))) - VSM_ZERO);
    let bias = f32(vsm_param(pool, 12)) / 65536.0 - 8.0;

    // As `mark` in `pages.wesl` has it: an orthographic view has pixels of one size.
    let pixel = 2.0 / (abs(view_bindings::view.clip_from_view[1][1]) * view_bindings::view.viewport.w);
    let away = distance(world, view_bindings::view.world_position);
    let first = vsm_level_of(select(pixel * away, pixel, view_bindings::view.clip_from_view[3][3] == 1.0), away, bias);

    let from_anchor = world - anchor;
    let point = VsmPoint(
        vec2(dot(axis_x, from_anchor), dot(axis_y, from_anchor)),
        dot(axis_z, from_anchor),
        vec3(dot(axis_x, surface_normal), dot(axis_y, surface_normal), dot(axis_z, surface_normal)),
        vec2(f32(vsm_param(pool, 13)), f32(vsm_param(pool, 14))) / 65536.0,
        slope,
        frag_coord_xy,
    );
    let debug = vsm_param(pool, 15) & 15u;
    if debug != 0u {
        return vsm_look_inside(pool, first, point, debug);
    }

    if first >= VSM_SOFT_LEVEL || slope <= 0.0 {
        return vsm_shadow_from(pool, first, point);
    }
    return vsm_near_shadow(pool, first, point);
}

/// What the points of one pixel share when they ask for the shadow of the virtual sun one
/// after the other (the fog marches along a ray): the light, read once, and the level
/// and the page the last point read from.
var<private> vsm_point_known: bool = false;
var<private> vsm_point_pool: VsmPool;
var<private> vsm_point_axes: mat3x3<f32>;
var<private> vsm_point_anchor: vec3<f32>;
var<private> vsm_point_level: u32 = 0xffffffffu;
var<private> vsm_point_here: VsmLevel;
var<private> vsm_point_page: vec2<i32>;
var<private> vsm_point_at: vec3<i32>;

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
    var lit = 1.0;
    for (var level = first; level < VSM_LEVELS; level++) {
        let another = level != vsm_point_level;
        if another {
            vsm_point_level = level;
            vsm_point_here = vsm_level(pool, level);
        }
        let here = vsm_point_here;
        let texel_at = vec2<i32>(floor((along.xy + here.offset) / here.texel));
        let page = texel_at >> vec2(7u);
        if another || any(page != vsm_point_page) {
            vsm_point_page = page;
            vsm_point_at = vsm_page(pool, level, here.anchor_page + page, here.window).at;
        }
        // Two texels towards the light: a point of the fog just over the ground is not under it.
        let depth = here.anchor_depth + (along.z + 2.0 * here.texel) * here.depth_per_metre;
        let corner = vsm_point_at;
        if corner.z >= 0 {
            let stored = textureLoad(view_bindings::directional_shadow_textures, corner.xy + (texel_at & vec2(VSM_PAGE - 1)), corner.z, 0);
            lit = f32(stored <= depth);
            break;
        }
    }
    return lit;
}

/// A ray from the camera through the air, along the axes of the light: where it begins, from the
/// anchor, and what a metre along it adds.
struct VsmRay {
    start: vec3<f32>,
    metre: vec3<f32>,
}

fn vsm_ray(camera: vec3<f32>, direction: vec3<f32>) -> VsmRay {
    let pool = vsm_pool();
    let anchor = vec3<f32>(vec3(i32(vsm_param(pool, 9)), i32(vsm_param(pool, 10)), i32(vsm_param(pool, 11))) - VSM_ZERO);
    // (The axes are the columns here.)
    let axes = mat3x3(vsm_axis(pool, 0), vsm_axis(pool, 1), vsm_axis(pool, 2));
    vsm_point_pool = pool;
    return VsmRay((camera - anchor) * axes, direction * axes);
}

/// [`vsm_point_shadow`] `away` metres along a ray, for who asks for one point of it after the other: the
/// height fog, tens of times for each pixel of the screen. The page of a level that holds the
/// point is there, or the point is farther than any level reaches around the camera.
fn vsm_ray_shadow(ray: VsmRay, away: f32) -> f32 {
    let level = u32(clamp(ceil(log2(max(away, 1e-3) / (VSM_FIRST_TEXEL * 64.0))), 9.0, 15.0));
    let another = level != vsm_point_level;
    if another {
        vsm_point_level = level;
        vsm_point_here = vsm_level(vsm_point_pool, level);
    }
    let at = ray.start + ray.metre * away;
    let texel_at = vec2<i32>(floor((at.xy + vsm_point_here.offset) / vsm_point_here.texel));
    let page = texel_at >> vec2(7u);
    if another || any(page != vsm_point_page) {
        vsm_point_page = page;
        vsm_point_at = vsm_page(vsm_point_pool, level, vsm_point_here.anchor_page + page, vsm_point_here.window).at;
    }
    if vsm_point_at.z < 0 {
        return 1.0;
    }
    // Two texels towards the light: a point of the fog just over the ground is not under it.
    let depth = vsm_point_here.anchor_depth + (at.z + 2.0 * vsm_point_here.texel) * vsm_point_here.depth_per_metre;
    let stored = textureLoad(view_bindings::directional_shadow_textures, vsm_point_at.xy + (texel_at & vec2(VSM_PAGE - 1)), vsm_point_at.z, 0);
    return f32(stored <= depth);
}

