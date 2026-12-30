// What a frame drew of a virtual shadow map goes into the pool, and the page table into the
// texels the lighting reads it from (`virtual_shadows/mod.rs`).
//
// The pool is a depth texture of several layers; each pass draws into one of them
// (`immediates.layer`) a square for every page that is of that layer: first the pages drawn
// in this frame, whole, then on top of them what Bevy drew of its meshes, where it is nearer
// to the light.

import oxide_render::virtual_shadows::frame::{vsm_frame, VSM_PAGE};

struct Immediates {
    /// The layer of the pool this pass draws into.
    layer: u32,
    pad: u32,
}

/// `table` in `pages.wesl`.
@group(0) @binding(2) var<storage, read> table: array<u32>;
/// `lists` in `pages.wesl`.
@group(0) @binding(4) var<storage, read> lists: array<u32>;
/// The depth the rasters wrote in this frame (bits of a float), a square for each place.
@group(0) @binding(5) var scratch: texture_storage_2d<r32uint, read_write>;
/// `Square` in `pages.wesl`.
struct Square {
    level: u32,
    layer: u32,
    first: vec2<i32>,
}
@group(0) @binding(6) var<storage, read> squares: array<Square>;
/// Bevy's own shadow texture: the cascades of the sun are the squares.
@group(0) @binding(7) var theirs: texture_depth_2d_array;

var<immediate> immediates: Immediates;

const PLACED: u32 = 4u;
const LISTS: u32 = 16u;
const RESERVED: u32 = 17u;
const PHYSICAL: u32 = 0x1fffu;
const VALID: u32 = 0x2000u;

struct PageVertex {
    @builtin(position) position: vec4<f32>,
    /// The corner of the page in its layer, in texels, and its place (or its number, for the tables).
    @location(0) @interpolate(flat) origin: vec2<u32>,
    @location(1) @interpolate(flat) number: u32,
}

/// The square of a physical page in its layer, or nothing if it is of another layer.
fn page_square(physical: u32, corner: u32, number: u32) -> PageVertex {
    let side = vsm_frame.layer_pages;
    if physical / (side * side) != immediates.layer {
        return PageVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), 0u);
    }
    let page = vec2(physical % side, (physical / side) % side);
    // Two triangles: 0 1 2, 2 1 3.
    let which = array(0u, 1u, 2u, 2u, 1u, 3u)[corner];
    let at = (vec2<f32>(page) + vec2(f32(which & 1u), f32(which >> 1u))) / f32(side);
    return PageVertex(vec4(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), page * u32(VSM_PAGE), number);
}

@vertex
fn drawn_vertex(@builtin(instance_index) place: u32, @builtin(vertex_index) corner: u32) -> PageVertex {
    if place >= min(lists[PLACED], vsm_frame.places) {
        return PageVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), 0u);
    }
    return page_square(lists[LISTS + 3u * vsm_frame.pool_pages + place * 2u], corner, place);
}

/// The whole page as it was drawn: what was there before is of an earlier time.
@fragment
fn drawn_fragment(in: PageVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    let place = vec2(in.number % vsm_frame.scratch_pages, in.number / vsm_frame.scratch_pages);
    let at = place * u32(VSM_PAGE) + inside;
    let bits = textureLoad(scratch, at).r;
    textureStore(scratch, at, vec4(0u));
    return bitcast<f32>(bits);
}

@vertex
fn table_vertex(@builtin(instance_index) page: u32, @builtin(vertex_index) corner: u32) -> PageVertex {
    return page_square(page, corner, page);
}

/// The reserved pages: the table of a level each, then one with the parameters. Numbers of 24
/// bits, which a depth keeps whole.
@fragment
fn table_fragment(in: PageVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    var code = 0u;
    if in.number < 16u {
        code = table[in.number * 16384u + inside.y * u32(VSM_PAGE) + inside.x] & 0xffffffu;
    } else {
        // Parameter `i` is at `(i % 128, i / 128)` of its page.
        let index = inside.y * u32(VSM_PAGE) + inside.x;
        if index < 144u {
            code = vsm_frame.params[index];
        }
    }
    return f32(code) / 16777216.0;
}

struct SquareVertex {
    @builtin(position) position: vec4<f32>,
    /// The corner of the page in its layer of the pool, in texels.
    @location(0) @interpolate(flat) origin: vec2<u32>,
    /// The corner of the page in the square, in texels, and the layer of Bevy's texture.
    @location(1) @interpolate(flat) source: vec3<u32>,
}

/// A page of a square of Bevy's meshes, onto its physical page if that is drawn.
@vertex
fn square_vertex(@builtin(instance_index) instance: u32, @builtin(vertex_index) corner: u32) -> SquareVertex {
    let nothing = SquareVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), vec3(0u));
    let side = vsm_frame.square_pages;
    let number = instance / (side * side);
    if number >= vsm_frame.squares {
        return nothing;
    }
    let cell = vec2((instance % (side * side)) % side, (instance % (side * side)) / side);
    let square = squares[number];
    let page = square.first + vec2<i32>(cell);
    let inside = page - vsm_frame.levels[square.level].window;
    if any(inside < vec2(0)) || any(inside >= vec2(128)) {
        return nothing;
    }
    let slot = page & vec2(127);
    let entry = table[square.level * 16384u + u32(slot.y * 128 + slot.x)];
    if (entry & VALID) == 0u {
        return nothing;
    }
    let at = page_square((entry & PHYSICAL) - 1u, corner, 0u);
    return SquareVertex(at.position, at.origin, vec3(cell * u32(VSM_PAGE), square.layer));
}

/// The rows of what Bevy draws go down while those of a level go up
/// (`Levels::square_view`). Where it drew nothing the page stays as it is.
@fragment
fn square_fragment(in: SquareVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    let at = in.source.xy + inside;
    let rows = textureDimensions(theirs).y;
    var from_theirs = vec2(at.x, rows - 1u - at.y);
    // To try the other ways round (`r.shadows.virtual_debug` 4 to 6).
    let debug = vsm_frame.params[15];
    if debug == 4u || debug == 6u {
        from_theirs.y = at.y;
    }
    if debug == 5u || debug == 6u {
        from_theirs.x = rows - 1u - at.x;
    }
    let depth = textureLoad(theirs, from_theirs, in.source.z, 0);
    if depth <= 0.0 {
        discard;
    }
    return depth;
}
