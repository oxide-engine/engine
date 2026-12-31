// The pages of a virtual shadow map, managed on the GPU in the frame that needs them
// (`virtual_shadows/mod.rs`, `docs/virtual-shadow-maps.md`):
//
// 1. `mark`: a thread per pixel of the screen says which page its shadow is in. The other
//    views of the frame (split screen, a second camera of the editor) do the same in their
//    own time, for the next frame or for this one;
// 2. `coarse`: a few wide pages around each camera, for what has no depth;
// 3. `keep`: a thread per physical page frees it or lists it as one that may be taken;
// 4. `allocate`: a thread per page of a level, the wide levels first: a requested page without
//    memory takes a physical page, one that is not valid takes a place among those drawn,
//    and so does one in which something appeared: that is drawn over what the page holds;
//    in the levels near the camera every requested page also takes a page for what moves,
//    which is drawn at every frame;
// 5. `coarser`: the tables that tell the culling where there is something to draw;
// 6. `finish`, after the drawing: what was drawn is valid, if there was room for all of it;
// 7. `whole`: the pages that the squares of Bevy's meshes of this frame cover have everything;
// 8. `tell`: which pages are on screen, which of them still wait for Bevy's meshes and which
//    are older than what they show, for the main world to read.

import bevy_render::view::View;
import oxide_render::virtual_shadows::frame::{vsm_frame, vsm_level_of, vsm_mip_offset, vsm_slot, vsm_texels, VSM_LEVEL_PAGES, VSM_LEVEL_WORDS, VSM_MOVING, VSM_PAGE, VSM_SOFT_LEVEL};

/// A physical page: `GpuPage` in `mod.rs`.
struct Page {
    /// [`FREE`]: nobody's.
    level: u32,
    page_x: i32,
    page_y: i32,
    /// The last frame a pixel asked for it.
    asked: u32,
    /// Of its level and of the light when it was taken: others now, and it is of no use.
    epoch: u32,
    light_epoch: u32,
    /// How far what it holds is from where it should be, in texels, since the sun turned
    /// a little at a time after it was drawn.
    drift: f32,
    /// The frame it was last drawn whole in.
    drawn: u32,
}

struct Immediates {
    /// The level, or the coarser table.
    index: u32,
    pad: u32,
}

/// A square of pages of one level that Bevy drew its meshes into: `GpuSquare` in `mod.rs`.
struct Square {
    level: u32,
    /// Of Bevy's shadow texture, and [`AGAIN`].
    layer: u32,
    /// Its first page.
    first: vec2<i32>,
}

/// For each page of each level the place it is drawn into in this frame, and the coarser
/// tables: `VSM_LEVEL_WORDS` in `frame.wesl`.
@group(0) @binding(0) var<storage, read_write> places: array<u32>;
/// A bit per page of each level: a pixel needs it.
@group(0) @binding(1) var<storage, read_write> requests: array<atomic<u32>>;
/// For each page of each level: its physical page plus one, and [`VALID`] and [`WHOLE`].
@group(0) @binding(2) var<storage, read_write> table: array<u32>;
@group(0) @binding(3) var<storage, read_write> pool: array<Page>;
/// Counters, the physical pages that may be taken, and what is drawn in this frame.
@group(0) @binding(4) var<storage, read_write> lists: array<atomic<u32>>;
/// Three bits per page of each level, laid as the requests, for the main world: it waits for
/// Bevy's meshes, it is on screen, it is old. `Report` in `windows.rs`.
@group(0) @binding(5) var<storage, read_write> report: array<u32>;
@group(0) @binding(6) var<storage, read> squares: array<Square>;
/// For each page of each level: the physical page with what moves in it, plus one, or
/// [`WITHOUT`]. Made anew at every frame.
@group(0) @binding(7) var<storage, read_write> moving: array<u32>;
/// Three bits per page of each level, laid as the requests: [`GOES`], [`STALE`], [`ADDED`]
/// (`ShadowChanges` in `mod.rs`).
@group(0) @binding(8) var<storage, read> changes: array<u32>;

@group(1) @binding(0) var<uniform> view: View;
@group(1) @binding(1) var depth_texture: texture_depth_2d;

var<immediate> immediates: Immediates;

const FREE: u32 = 0xffffffffu;
const PHYSICAL: u32 = 0x1fffu;
/// The page has been drawn.
const VALID: u32 = 0x2000u;
/// Bevy's meshes are in it too.
const WHOLE: u32 = 0x4000u;
/// The first physical pages hold the tables and the parameters that the lighting reads.
const RESERVED: u32 = 17u;
/// Frames a page nobody asks for is kept.
const KEPT: u32 = 600u;
/// Frames after which a page nobody asked for is not one that comes and goes at the edge of
/// the screen: if it comes back older than what it shows it is drawn as a new one.
const AWAY: u32 = 8u;
/// Frames after which such a page is taken before the others.
const OLD: u32 = 30u;
/// Texels around a pixel that its shadow may be read from, and in [`VSM_SOFT_LEVEL`], where
/// the penumbra of what is high above it is read.
const AROUND: f32 = 6.0;
const SOFT_AROUND: f32 = 12.0;

// `lists`: counters, then three lists of physical pages, then the pages drawn.
const EMPTY: u32 = 0u;
const OLDER: u32 = 1u;
const RECENT: u32 = 2u;
const TAKEN: u32 = 3u;
const PLACED: u32 = 4u;
const STAT_ASKED: u32 = 5u;
const STAT_NO_MEMORY: u32 = 6u;
const STAT_WAITING: u32 = 7u;
const STAT_KEPT: u32 = 8u;
/// The frame `report` is of.
const REPORT_FRAME: u32 = 9u;
const STAT_MADE_WHOLE: u32 = 11u;
const STAT_WHOLE: u32 = 12u;
/// The pages for what moves, of this frame.
const MOVING_PLACED: u32 = 13u;
/// Not zero: what was drawn in this frame is not kept ([`finish`]).
const THROWN_AWAY: u32 = 14u;
/// How many pages were drawn in this frame: [`PLACED`] counts those without a place too.
const DRAWN: u32 = 15u;
/// What Facet's culling says of its lists in this frame, copied here after it: words 128 to
/// 159 of `args` in `cull.wesl`.
const CULLED: u32 = 16u;
/// Of those, how many nodes, groups and clusters there was no room for.
const OVERFLOWED: u32 = CULLED + 8u;
const LISTS: u32 = 48u;

/// How many pages are drawn in a frame before any has said how many can be.
const FIRST_MOST: u32 = 256u;

/// How many pages may be drawn in this frame. The lists of the culling have a size, and a
/// frame that wants every page at once (the first one, one in which the sun jumps) can ask
/// for more clusters than they hold when there is a forest in it: shapes went missing from
/// pages that were then kept. So a frame that asked for too much is thrown away and the next
/// ones draw fewer pages, more again while there is room ([`tell`]). The number is kept
/// in the record of the first physical page, which is nobody's.
fn most_pages() -> u32 {
    let most = pool[0].asked;
    return min(select(most, FIRST_MOST, most == 0u), vsm_frame.places);
}

/// In the layer of a square: its pages are drawn again, the sun has turned since.
const AGAIN: u32 = 0x80000000u;
/// In the layer of a square: Bevy drew into it its meshes that move, and only those. It goes
/// into the pages of what moves (`resolve.wesl`), at every frame, and makes no page whole.
const MOVES: u32 = 0x40000000u;
/// A page whose content is off by more than this many texels is of no use. Those on screen
/// are drawn again before (`pace` in `windows.rs`), unless the sun goes faster than the
/// squares of a frame can follow; this is for those, and for the pages nobody looks at.
const DRIFT_MOST: f32 = 6.0;

/// Something changed since the page was drawn: the sun turned, or what stands still did and
/// nobody said where.
fn is_old(page: Page) -> bool {
    return page.drift > 0.0 || i32(vsm_frame.changed_at[page.level] - page.drawn) > 0;
}

/// A page misses what appeared in it in this frame, which could not be drawn: it is old, and
/// is drawn again in its turn.
fn misses_something(physical: u32) {
    pool[physical].drift = max(pool[physical].drift, 1e-3);
}

/// Whether a page is in one of the squares that are drawn again in this frame.
fn drawn_again(level: u32, page: vec2<i32>) -> bool {
    for (var number = 0u; number < vsm_frame.squares; number++) {
        let square = squares[number];
        let inside = page - square.first;
        if square.level == level && (square.layer & AGAIN) != 0u && all(inside >= vec2(0)) && all(inside < vec2(i32(vsm_frame.square_pages))) {
            return true;
        }
    }
    return false;
}

/// What moves by itself falls on the page in this frame.
const GOES: u32 = 0u;
/// What stands still changed there. A page on screen stays as it is until it is drawn again
/// in its turn (`windows.rs`): old for some frames, never empty. One nobody looks at goes.
const STALE: u32 = 1u;
/// Something of Facet's that stands still appeared there: it goes over what the page holds,
/// in this frame.
const ADDED: u32 = 2u;
/// In the list of what is drawn: over what the page holds, not in its place.
const OVER: u32 = 0x80000000u;

fn changed(which: u32, level: u32, slot: u32) -> bool {
    return ((changes[which * 8192u + level * 512u + (slot >> 5u)] >> (slot & 31u)) & 1u) != 0u;
}

fn asked(level: u32, slot: u32) -> bool {
    return ((atomicLoad(&requests[level * 512u + (slot >> 5u)]) >> (slot & 31u)) & 1u) != 0u;
}

/// Asks for the page a point is in, if the window of the level holds it.
fn ask(level: u32, texels: vec2<f32>) {
    let page = vsm_frame.levels[level].anchor_page + vec2<i32>(floor(texels / f32(VSM_PAGE)));
    ask_for(level, page);
    // What moves is drawn in a wider level for this one: the page this one is in there
    // (the pages of a level are four of the level below).
    if level < vsm_frame.moving_first {
        ask_for(vsm_frame.moving_first, page >> vec2(vsm_frame.moving_first - level));
    }
}

fn ask_for(level: u32, page: vec2<i32>) {
    let inside = page - vsm_frame.levels[level].window;
    if any(inside < vec2(0)) || any(inside >= vec2(VSM_LEVEL_PAGES)) {
        return;
    }
    let slot = vsm_slot(page);
    let word = level * 512u + (slot >> 5u);
    let bit = 1u << (slot & 31u);
    if (atomicLoad(&requests[word]) & bit) == 0u {
        atomicOr(&requests[word], bit);
    }
}

/// Asks for the page a point is in, and near its border for the next one too: the lighting
/// moves the point a little and reads the texels around it.
fn ask_around(level: u32, texels: vec2<f32>, around: f32) {
    let inside = texels - floor(texels / f32(VSM_PAGE)) * f32(VSM_PAGE);
    let step = select(vec2(0.0), vec2(around), inside > vec2(f32(VSM_PAGE) - around)) - select(vec2(0.0), vec2(around), inside < vec2(around));
    ask(level, texels);
    if step.x != 0.0 {
        ask(level, texels + vec2(step.x, 0.0));
    }
    if step.y != 0.0 {
        ask(level, texels + vec2(0.0, step.y));
    }
    if step.x != 0.0 && step.y != 0.0 {
        ask(level, texels + step);
    }
}

/// Whether the window of a level holds a point, with a page to spare for what is read around.
fn holds(level: u32, texels: vec2<f32>) -> bool {
    let inside = vsm_frame.levels[level].anchor_page + vec2<i32>(floor(texels / f32(VSM_PAGE))) - vsm_frame.levels[level].window;
    return all(inside >= vec2(1)) && all(inside < vec2(VSM_LEVEL_PAGES - 1));
}

@compute @workgroup_size(8, 8, 1)
fn mark(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(view.viewport.zw);
    if any(id.xy >= size) {
        return;
    }
    let depth = textureLoad(depth_texture, id.xy + vec2<u32>(view.viewport.xy), 0);
    // The sky.
    if depth <= 0.0 {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(size);
    let clip = view.world_from_clip * vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let world = clip.xyz / clip.w;
    // By the pixels of this view: the size of one a metre away, or anywhere if the view is
    // orthographic.
    let away = distance(world, view.world_position);
    let pixel = 2.0 / (abs(view.clip_from_view[1][1]) * view.viewport.w);
    var level = vsm_level_of(select(pixel * away, pixel, view.clip_from_view[3][3] == 1.0), away, vsm_frame.bias);
    var texels = vsm_texels(level, world);
    // The windows are around one camera. What another sees may be outside the one of its
    // level: the first wider level that holds it.
    while level < 15u && !holds(level, texels) {
        level++;
        texels = vsm_texels(level, world);
    }
    ask_around(level, texels, AROUND);
    if level < VSM_SOFT_LEVEL {
        ask_around(VSM_SOFT_LEVEL, vsm_texels(VSM_SOFT_LEVEL, world), SOFT_AROUND);
    }
}

/// How many pages of the widest level are asked for on each side of the camera: as far as three
/// kilometres, where the march of the height fog has ended. With one the fog of a valley in the shade
/// of a mountain was in the light from some 700 m on, with an edge.
const FAR_PAGES: i32 = 3;

/// The pages around the camera of the view in the wide levels, two by two: fog, particles, glass and
/// water have no depth to mark their own with, and find these (`vsm_point_shadow` in
/// `sample.wesl`).
@compute @workgroup_size(1, 1, 1)
fn coarse() {
    for (var level = 9u; level < 16u; level++) {
        let around = select(1, FAR_PAGES, level == 15u);
        let texels = vsm_texels(level, view.world_position);
        for (var y = -around; y < around; y++) {
            for (var x = -around; x < around; x++) {
                ask(level, texels + (vec2(f32(x), f32(y)) + 0.5) * f32(VSM_PAGE));
            }
        }
    }
}

/// Appends to one of the three lists of pages that may be taken.
fn may_be_taken(list: u32, page: u32) {
    let index = atomicAdd(&lists[list], 1u);
    atomicStore(&lists[LISTS + list * vsm_frame.pool_pages + index], page);
}

@compute @workgroup_size(64, 1, 1)
fn keep(@builtin(global_invocation_id) id: vec3<u32>) {
    let index = id.x;
    if index < RESERVED || index >= vsm_frame.pool_pages {
        return;
    }
    let page = pool[index];
    if page.level != FREE {
        let level = vsm_frame.levels[page.level];
        let at = vec2(page.page_x, page.page_y);
        let inside = at - level.window;
        let slot = vsm_slot(at);
        let entry = page.level * 16384u + slot;
        let wanted = asked(page.level, slot);
        let age = vsm_frame.frame - page.asked;
        // The light turned around the camera: what the page holds moved by the angle times
        // how far it is, the farthest of its texels.
        var drift = page.drift;
        if vsm_frame.turn > 0.0 {
            let centre = (vec2<f32>(at - level.anchor_page) + 0.5) * f32(VSM_PAGE);
            drift += vsm_frame.turn * (distance(centre, vsm_texels(page.level, vsm_frame.eye.xyz)) + f32(VSM_PAGE));
            pool[index].drift = drift;
        }
        var usable = vsm_frame.reset == 0u
            && drift <= DRIFT_MOST
            && page.light_epoch == vsm_frame.light_epoch
            && page.epoch == level.epoch
            && all(inside >= vec2(0))
            && all(inside < vec2(VSM_LEVEL_PAGES));
        if wanted {
            // One on screen is kept however old it is, until its turn to be drawn again.
            usable = usable && !(age > AWAY && is_old(page));
        } else {
            usable = usable && age <= KEPT && !changed(STALE, page.level, slot);
        }
        if usable {
            if wanted {
                pool[index].asked = vsm_frame.frame;
                atomicAdd(&lists[STAT_KEPT], 1u);
            } else {
                may_be_taken(select(RECENT, OLDER, age > OLD), index);
            }
            return;
        }
        if (table[entry] & PHYSICAL) == index + 1u {
            table[entry] = 0u;
        }
        pool[index].level = FREE;
    }
    may_be_taken(EMPTY, index);
}

/// The next physical page that may be taken: the empty ones, then those nobody asked for the
/// longest. [`FREE`] when there is none.
fn take() -> u32 {
    var index = atomicAdd(&lists[TAKEN], 1u);
    for (var list = 0u; list < 3u; list++) {
        let count = atomicLoad(&lists[list]);
        if index < count {
            return atomicLoad(&lists[LISTS + list * vsm_frame.pool_pages + index]);
        }
        index -= count;
    }
    return FREE;
}

@compute @workgroup_size(64, 1, 1)
fn allocate(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = immediates.index;
    let slot = id.x;
    if slot >= 16384u || !asked(level, slot) {
        return;
    }
    atomicAdd(&lists[STAT_ASKED], 1u);
    let index = level * 16384u + slot;
    var entry = table[index];
    if (entry & PHYSICAL) == 0u {
        let taken = take();
        if taken == FREE {
            atomicAdd(&lists[STAT_NO_MEMORY], 1u);
            return;
        }
        let before = pool[taken];
        if before.level != FREE {
            let old = before.level * 16384u + vsm_slot(vec2(before.page_x, before.page_y));
            if (table[old] & PHYSICAL) == taken + 1u {
                table[old] = 0u;
            }
        }
        // The page of the window that has this place in the table.
        let window = vsm_frame.levels[level].window;
        let at = window + ((vec2(i32(slot & 127u), i32(slot >> 7u)) - window) & vec2(VSM_LEVEL_PAGES - 1));
        pool[taken] = Page(level, at.x, at.y, vsm_frame.frame, vsm_frame.levels[level].epoch, vsm_frame.light_epoch, 0.0, vsm_frame.frame);
        entry = taken + 1u;
        table[index] = entry;
    }
    // A page in a square that is drawn again is drawn again whole: Bevy's meshes are in
    // the square, in this same frame.
    let window = vsm_frame.levels[level].window;
    let page = window + ((vec2(i32(slot & 127u), i32(slot >> 7u)) - window) & vec2(VSM_LEVEL_PAGES - 1));
    let whole = (entry & VALID) == 0u || drawn_again(level, page);
    if whole || changed(ADDED, level, slot) {
        let place = atomicAdd(&lists[PLACED], 1u);
        if place >= most_pages() {
            atomicAdd(&lists[STAT_WAITING], 1u);
            if !whole {
                misses_something((entry & PHYSICAL) - 1u);
            }
        } else {
            places[level * VSM_LEVEL_WORDS + slot] = place + 1u;
            let drawn = LISTS + 3u * vsm_frame.pool_pages + place * 2u;
            atomicStore(&lists[drawn], ((entry & PHYSICAL) - 1u) | select(OVER, 0u, whole));
            atomicStore(&lists[drawn + 1u], index);
        }
    }
}

/// In `moving`: there should be a page for what moves, and there was no room for it.
const WITHOUT: u32 = 0xffffffffu;

/// A thread per page of a level: near the camera every requested page, and farther those
/// that what moves by itself falls on, take one of the pages for what moves, and the place
/// of the frame that goes with it (they come after the places of the pages that stand
/// still). A level finer than what moves is drawn in has no place: its pages are filled
/// from those of `moving_first`.
@compute @workgroup_size(64, 1, 1)
fn allocate_moving(@builtin(global_invocation_id) id: vec3<u32>) {
    let level = immediates.index;
    let slot = id.x;
    if slot >= 16384u || !asked(level, slot) || (level >= vsm_frame.moving_levels && !changed(GOES, level, slot)) {
        return;
    }
    let page = atomicAdd(&lists[MOVING_PLACED], 1u);
    let index = level * 16384u + slot;
    if page >= vsm_frame.moving_pages {
        moving[index] = WITHOUT;
        return;
    }
    moving[index] = vsm_frame.pool_pages + page + 1u;
    if level >= vsm_frame.moving_first {
        places[(level + VSM_MOVING) * VSM_LEVEL_WORDS + slot] = vsm_frame.places + page + 1u;
    }
    atomicStore(&lists[LISTS + 3u * vsm_frame.pool_pages + 2u * vsm_frame.places + page], index);
}

/// One of the coarser tables of every level, from the one below it.
@compute @workgroup_size(64, 1, 1)
fn coarser(@builtin(global_invocation_id) id: vec3<u32>) {
    let mip = immediates.index;
    let side = u32(VSM_LEVEL_PAGES) >> mip;
    // The levels of what stands still, then those of what moves.
    let level = id.x / (side * side);
    if level >= 32u {
        return;
    }
    let cell = id.x % (side * side);
    let at = vec2(cell % side, cell / side) * 2u;
    let below = level * VSM_LEVEL_WORDS + vsm_mip_offset(mip - 1u);
    var drawn = 0u;
    for (var corner = 0u; corner < 4u; corner++) {
        let child = at + vec2(corner & 1u, corner >> 1u);
        drawn |= places[below + child.y * side * 2u + child.x];
    }
    places[level * VSM_LEVEL_WORDS + vsm_mip_offset(mip) + cell] = min(drawn, 1u);
}

/// The pages drawn in this frame are valid, unless the lists of the culling were too short
/// for them: what they hold is then missing something. Those that were there before stay as
/// they were, the new ones wait. (A page that is too much by itself is taken as it is.)
@compute @workgroup_size(64, 1, 1)
fn finish(@builtin(global_invocation_id) id: vec3<u32>) {
    let drawn = min(atomicLoad(&lists[PLACED]), most_pages());
    if id.x == 0u {
        atomicStore(&lists[DRAWN], drawn);
    }
    if id.x >= drawn {
        return;
    }
    let at = LISTS + 3u * vsm_frame.pool_pages + id.x * 2u;
    let physical = atomicLoad(&lists[at]);
    if drawn > 1u && (atomicLoad(&lists[OVERFLOWED]) | atomicLoad(&lists[OVERFLOWED + 1u]) | atomicLoad(&lists[OVERFLOWED + 2u])) != 0u {
        atomicStore(&lists[THROWN_AWAY], 1u);
        if (physical & OVER) != 0u {
            misses_something(physical & ~OVER);
        }
        return;
    }
    let index = atomicLoad(&lists[at + 1u]);
    // `immediates.index`: whether Bevy's meshes come later, through their windows.
    table[index] |= VALID | select(WHOLE, 0u, immediates.index != 0u);
    if (physical & OVER) == 0u {
        pool[physical].drift = 0.0;
        pool[physical].drawn = vsm_frame.frame;
    }
}

/// A thread per page of each square: a page that is drawn has Bevy's meshes too, from this frame.
@compute @workgroup_size(64, 1, 1)
fn whole(@builtin(global_invocation_id) id: vec3<u32>) {
    let side = vsm_frame.square_pages;
    let number = id.x / (side * side);
    if number >= vsm_frame.squares {
        return;
    }
    let cell = id.x % (side * side);
    let square = squares[number];
    let page = square.first + vec2(i32(cell % side), i32(cell / side));
    let inside = page - vsm_frame.levels[square.level].window;
    if (square.layer & MOVES) != 0u || any(inside < vec2(0)) || any(inside >= vec2(VSM_LEVEL_PAGES)) {
        return;
    }
    let index = square.level * 16384u + vsm_slot(page);
    if (table[index] & (VALID | WHOLE)) == VALID {
        table[index] |= WHOLE;
        atomicAdd(&lists[STAT_MADE_WHOLE], 1u);
    }
}

/// A thread per word of the requests: what the main world reads to place the squares of the
/// next frames. And how many pages those may draw.
@compute @workgroup_size(64, 1, 1)
fn tell(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= 8192u {
        return;
    }
    let level = id.x / 512u;
    let first = (id.x % 512u) * 32u;
    let asked = atomicLoad(&requests[id.x]);
    var wait = 0u;
    var old = 0u;
    var whole_pages = 0u;
    for (var bit = 0u; bit < 32u; bit++) {
        if ((asked >> bit) & 1u) == 0u {
            continue;
        }
        let entry = table[level * 16384u + first + bit];
        if (entry & VALID) == 0u {
            continue;
        }
        if (entry & WHOLE) == 0u {
            wait |= 1u << bit;
        } else {
            whole_pages++;
        }
        if is_old(pool[(entry & PHYSICAL) - 1u]) {
            old |= 1u << bit;
        }
    }
    report[id.x] = wait;
    report[8192u + id.x] = asked;
    report[16384u + id.x] = old;
    if whole_pages != 0u {
        atomicAdd(&lists[STAT_WHOLE], whole_pages);
    }
    if id.x == 0u {
        atomicStore(&lists[REPORT_FRAME], vsm_frame.frame);
        let most = most_pages();
        if atomicLoad(&lists[THROWN_AWAY]) != 0u {
            pool[0].asked = max(atomicLoad(&lists[DRAWN]) / 2u, 1u);
        } else if atomicLoad(&lists[STAT_WAITING]) != 0u {
            pool[0].asked = min(most + max(most / 8u, 1u), vsm_frame.places);
        }
    }
}
