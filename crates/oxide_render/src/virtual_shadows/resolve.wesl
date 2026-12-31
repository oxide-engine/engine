// What a frame drew of a virtual shadow map goes into the pool, and the page table into the
// texels the lighting reads it from (`virtual_shadows/mod.rs`).
//
// The pool is a depth texture of several layers; each pass draws into one of them
// (`immediates.layer`) a square for every page that is of that layer: first the pages drawn
// in this frame, whole, then on top of them what Bevy drew of its meshes, where it is nearer
// to the light. The pages for what moves come last, in layers of their own: what moved in this
// frame over what their page holds of what stands still.

import oxide_render::virtual_shadows::frame::{vsm_frame, vsm_moving_from, vsm_slot, VSM_DEPTH_TEXELS, VSM_LEVEL_WORDS, VSM_MOVING, VSM_PAGE};

struct Immediates {
    /// The layer of the pool this pass draws into.
    layer: u32,
    /// `drawn_vertex`: 0 the pages drawn whole, 1 those in which something appeared, which
    /// goes over what they hold (`OVER` in `pages.wesl`).
    over: u32,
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
/// `moving` in `pages.wesl`.
@group(0) @binding(8) var<storage, read> moving: array<u32>;
/// The layers of the pool with the pages that stand still, the first one last: only where
/// the pass draws into the layers of what moves.
@if(MOVING)
@group(0) @binding(9) var still: texture_depth_2d_array;
/// `places` in `pages.wesl`.
@if(MOVING)
@group(0) @binding(0) var<storage, read> places: array<u32>;

var<immediate> immediates: Immediates;

const MOVING_PLACED: u32 = 13u;
const THROWN_AWAY: u32 = 14u;
const DRAWN: u32 = 15u;
/// In `moving` (`pages.wesl`).
const WITHOUT: u32 = 0xffffffffu;
const LISTS: u32 = 48u;
const WHOLE: u32 = 0x4000u;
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
    if place >= lists[DRAWN] {
        return PageVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), 0u);
    }
    let drawn = lists[LISTS + 3u * vsm_frame.pool_pages + place * 2u];
    if (drawn >> 31u) != immediates.over {
        return PageVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), 0u);
    }
    return page_square(drawn & 0x7fffffffu, corner, place);
}

/// The whole page as it was drawn in this frame. The depth test of the pipeline is the
/// difference between a page drawn anew (always) and one in which something appeared, which
/// keeps what it held where that is nearer to the light. Of a frame that is thrown away the
/// places are emptied, and the pages keep what they held (`finish` in `pages.wesl`).
@fragment
fn drawn_fragment(in: PageVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    let place = vec2(in.number % vsm_frame.scratch_pages, in.number / vsm_frame.scratch_pages);
    let at = place * u32(VSM_PAGE) + inside;
    let bits = textureLoad(scratch, at).r;
    textureStore(scratch, at, vec4(0u));
    if lists[THROWN_AWAY] != 0u {
        discard;
    }
    return bitcast<f32>(bits);
}

/// A layer of Bevy's texture into ours, whole: the shadow map of a spot light, or a cascade of
/// another sun. (Bevy's texture may not be copied from.) `immediates.layer` is the layer.
@vertex
fn mirror_vertex(@builtin(vertex_index) corner: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32(corner & 1u) * 4.0 - 1.0, f32(corner >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

@fragment
fn mirror_fragment(@builtin(position) at: vec4<f32>) -> @builtin(frag_depth) f32 {
    return textureLoad(theirs, vec2<i32>(at.xy), i32(immediates.layer), 0);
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
        let index = in.number * 16384u + inside.y * u32(VSM_PAGE) + inside.x;
        code = table[index] & 0xffffffu;
        // Where a page has what moves the lighting reads that one: it holds the rest too,
        // once the page that stands still is drawn, and whether everything that stands
        // still is in it is what that one says. One that should have it and has not (there
        // was no room, or no pixel asked for it and only a wide filter reaches into it)
        // says that something is missing, and the lighting looks in the wider level too:
        // near the camera the trees are in what moves, and without this the ground under
        // them was in the light.
        if (code & VALID) != 0u {
            if moving[index] != 0u && moving[index] != WITHOUT {
                code = moving[index] | VALID | (code & WHOLE);
            } else if moving[index] == WITHOUT || in.number < vsm_frame.moving_levels {
                code &= ~WHOLE;
            }
        }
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
    // A square of what moves is not for the pages that stand still.
    if (square.layer & MOVES) != 0u || any(inside < vec2(0)) || any(inside >= vec2(128)) {
        return nothing;
    }
    let slot = page & vec2(127);
    let entry = table[square.level * 16384u + u32(slot.y * 128 + slot.x)];
    if (entry & VALID) == 0u {
        return nothing;
    }
    let at = page_square((entry & PHYSICAL) - 1u, corner, 0u);
    // The high bits of the layer say something else (`AGAIN` and `MOVES` in `pages.wesl`).
    return SquareVertex(at.position, at.origin, vec3(cell * u32(VSM_PAGE), square.layer & LAYER));
}

/// The rows of what Bevy draws go down while those of a level go up
/// (`Levels::square_view`). Where it drew nothing the page stays as it is.
@fragment
fn square_fragment(in: SquareVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    let at = in.source.xy + inside;
    let rows = textureDimensions(theirs).y;
    let depth = textureLoad(theirs, vec2(at.x, rows - 1u - at.y), in.source.z, 0);
    if depth <= 0.0 {
        discard;
    }
    return depth;
}

struct MovingVertex {
    @builtin(position) position: vec4<f32>,
    /// The corner of the page in its layer of the pool, in texels, its place in the scratch
    /// and its level and place in the table (`level * 16384 + slot`).
    @location(0) @interpolate(flat) origin: vec2<u32>,
    @location(1) @interpolate(flat) place: u32,
    @location(3) @interpolate(flat) entry: u32,
    /// The corner of the page that stands still in its layer, and that layer of the pool;
    /// `z` below zero: there is none drawn.
    @location(2) @interpolate(flat) under: vec3<i32>,
}

/// A page for what moves: instance `n` is the `n`th of the frame, physical page
/// `pool_pages + n`, place `places + n`.
@vertex
fn moving_vertex(@builtin(instance_index) page: u32, @builtin(vertex_index) corner: u32) -> MovingVertex {
    if page >= min(lists[MOVING_PLACED], vsm_frame.moving_pages) {
        return MovingVertex(vec4(0.0, 0.0, 0.0, 1.0), vec2(0u), 0u, 0u, vec3(-1));
    }
    let at = page_square(vsm_frame.pool_pages + page, corner, 0u);
    let index = lists[LISTS + 3u * vsm_frame.pool_pages + 2u * vsm_frame.places + page];
    let entry = table[index];
    var under = vec3(-1);
    if (entry & VALID) != 0u {
        let side = vsm_frame.layer_pages;
        let physical = (entry & PHYSICAL) - 1u;
        under = vec3<i32>(vec3((physical % side) * u32(VSM_PAGE), ((physical / side) % side) * u32(VSM_PAGE), physical / (side * side)));
    }
    return MovingVertex(at.position, at.origin, vsm_frame.places + page, index, under);
}

/// How far behind itself what moves is put in a level finer than the one it is drawn in, in
/// texels of that one: a texel there covers many here, and a leaf would shade itself.
const MOVING_BEHIND: f32 = 1.5;
/// `MOVES` in `pages.wesl`, and the layer itself.
const MOVES: u32 = 0x40000000u;
const LAYER: u32 = 0x3fffffffu;

/// What Bevy drew of its meshes that move, in a texel of a page: the nearest to the light
/// of what the squares of this frame hold there. A square is of one level, whichever the
/// page is of: a finer page takes the texel that covers its own, a wider one the nearest
/// to the light of those it covers (of up to four by four of them).
@if(MOVING)
fn moved_meshes(level: u32, page: vec2<i32>, inside: vec2<u32>) -> f32 {
    var nearest = 0.0;
    let rows = i32(textureDimensions(theirs).y);
    let size = i32(vsm_frame.square_pages) * VSM_PAGE;
    let texel = page * VSM_PAGE + vec2<i32>(inside);
    for (var number = 0u; number < vsm_frame.squares; number++) {
        let square = squares[number];
        if (square.layer & MOVES) == 0u {
            continue;
        }
        let layer = i32(square.layer & LAYER);
        let origin = square.first * VSM_PAGE;
        let there = vsm_frame.levels[square.level].depth;
        let here = vsm_frame.levels[level].depth;
        if level <= square.level {
            let shift = square.level - level;
            let at = (texel >> vec2(shift)) - origin;
            if any(at < vec2(0)) || any(at >= vec2(size)) {
                continue;
            }
            let depth = textureLoad(theirs, vec2(at.x, rows - 1 - at.y), layer, 0);
            if depth > 0.0 {
                // The depths of a level are those of the one above, twice as far apart.
                let scale = f32(1u << shift);
                let behind = select(0.0, MOVING_BEHIND * scale * 0.5 / VSM_DEPTH_TEXELS, shift > 0u);
                nearest = max(nearest, clamp(here + (depth - there) * scale - behind, 0.0, 1.0));
            }
        } else {
            let shift = level - square.level;
            // From the corner of the square, counted in texels of the page: far from it
            // the texels of the square would not fit a number.
            let from_corner = texel - (origin >> vec2(shift));
            if any(from_corner < vec2(-1)) || any(from_corner > vec2((size >> shift) + 1)) {
                continue;
            }
            let taps = min(1i << shift, 4);
            let step = (1i << shift) / taps;
            let first = (from_corner << vec2(shift)) - (origin & vec2((1i << shift) - 1)) + vec2(step / 2);
            var depth = 0.0;
            for (var tap = 0; tap < taps * taps; tap++) {
                let at = first + vec2(tap % taps, tap / taps) * step;
                if all(at >= vec2(0)) && all(at < vec2(size)) {
                    depth = max(depth, textureLoad(theirs, vec2(at.x, rows - 1 - at.y), layer, 0));
                }
            }
            if depth > 0.0 {
                nearest = max(nearest, clamp(here + (depth - there) / f32(1u << shift), 0.0, 1.0));
            }
        }
    }
    return nearest;
}

/// What moves in a texel of a page: as it was drawn in this frame, or, in a level it is not
/// drawn in, the texel of the wider level that covers it.
@if(MOVING)
fn moved(in: MovingVertex, inside: vec2<u32>) -> f32 {
    let level = in.entry / 16384u;
    let slot = in.entry % 16384u;
    let window = vsm_frame.levels[level].window;
    let page = window + ((vec2(i32(slot % 128u), i32(slot / 128u)) - window) & vec2(127));
    return max(moved_facet(in, level, page, inside), moved_meshes(level, page, inside));
}

/// What Facet drew of what moves in a texel of a page.
@if(MOVING)
fn moved_facet(in: MovingVertex, level: u32, page: vec2<i32>, inside: vec2<u32>) -> f32 {
    let drawn_in = vsm_moving_from(level);
    if drawn_in == level {
        let place = vec2(in.place % vsm_frame.scratch_pages, in.place / vsm_frame.scratch_pages);
        return bitcast<f32>(textureLoad(scratch, place * u32(VSM_PAGE) + inside).r);
    }
    let shift = drawn_in - level;
    let above = page >> vec2(shift);
    let place = places[(drawn_in + VSM_MOVING) * VSM_LEVEL_WORDS + vsm_slot(above)];
    if place == 0u {
        return 0.0;
    }
    let texel = (vec2<u32>(page - (above << vec2(shift))) * u32(VSM_PAGE) + inside) >> vec2(shift);
    let corner = vec2((place - 1u) % vsm_frame.scratch_pages, (place - 1u) / vsm_frame.scratch_pages) * u32(VSM_PAGE);
    let wide = bitcast<f32>(textureLoad(scratch, corner + texel).r);
    if wide <= 0.0 {
        return 0.0;
    }
    // The depths of a level are those of the one above, twice as far apart.
    let scale = f32(1u << shift);
    let depth = vsm_frame.levels[level].depth + (wide - vsm_frame.levels[drawn_in].depth) * scale;
    return clamp(depth - MOVING_BEHIND * scale * 0.5 / VSM_DEPTH_TEXELS, 0.0, 1.0);
}

/// What moved in this frame, or what stands still where that is nearer to the light.
@if(MOVING)
@fragment
fn moving_fragment(in: MovingVertex) -> @builtin(frag_depth) f32 {
    let inside = vec2<u32>(in.position.xy) - in.origin;
    var depth = moved(in, inside);
    if in.under.z >= 0 {
        // The first layer of the pool is the last of the texture.
        depth = max(depth, textureLoad(still, in.under.xy + vec2<i32>(inside), i32(textureNumLayers(still)) - 1 - in.under.z, 0));
    }
    return depth;
}

/// The places of what moves are read by more than one page: they are emptied after all of
/// them, a thread per texel of each.
@compute @workgroup_size(8, 8, 1)
fn clear_moving(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.z >= min(lists[MOVING_PLACED], vsm_frame.moving_pages) {
        return;
    }
    let place = vsm_frame.places + id.z;
    let corner = vec2(place % vsm_frame.scratch_pages, place / vsm_frame.scratch_pages) * u32(VSM_PAGE);
    textureStore(scratch, corner + id.xy, vec4(0u));
}
