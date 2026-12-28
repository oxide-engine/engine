// Reading a streaming virtual texture (`stream.rs`): the finest tile that is there for the
// pixel, blended with the coarser one, and the ordinary texture of the small levels behind
// them. And asking for the tile that the pixel would like.
//
// The bindings are of group 0 in Facet, and of the material in the pipelines of Bevy
// (`VIRTUAL_TEXTURE_IN_MATERIAL`).

@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(152) var<storage, read> vt_words: array<u32>;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(60) var<storage, read> vt_words: array<u32>;
@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(153) var vt_color: texture_2d_array<f32>;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(61) var vt_color: texture_2d_array<f32>;
@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(154) var vt_linear: texture_2d_array<f32>;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(62) var vt_linear: texture_2d_array<f32>;
@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(155) var vt_normal: texture_2d_array<f32>;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(63) var vt_normal: texture_2d_array<f32>;
@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(156) var vt_sampler: sampler;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(64) var vt_sampler: sampler;
@if(VIRTUAL_TEXTURE_IN_MATERIAL)
@group(constants::MATERIAL_BIND_GROUP) @binding(157) var<storage, read_write> vt_requests: array<atomic<u32>>;
@if(!VIRTUAL_TEXTURE_IN_MATERIAL)
@group(0) @binding(65) var<storage, read_write> vt_requests: array<atomic<u32>>;

// `PAGE`, `BORDER` and `SLOT` in `texture_files/tiles.rs`, `SLOTS` in `stream.rs`.
const VT_PAGE: f32 = 128.0;
const VT_BORDER: f32 = 4.0;
const VT_SLOT: f32 = 136.0;
const VT_SLOTS: u32 = 15u;
const VT_ATLAS_SIDE: f32 = 2040.0;
// `REQUEST_CAPACITY` in `requests.rs`, `FEEDBACK_STEP` in `texture_streaming`.
const VT_REQUEST_CAPACITY: u32 = 8191u;
const VT_STEP: u32 = 8u;
// The sampler looks at the short side of a pixel, up to this many times shorter than the
// long one.
const VT_ANISOTROPY: f32 = 8.0;
// The longest that a pixel may be in a tile, in texels: beyond, the filter would read past
// the border.
const VT_REACH: f32 = 7.0;

// Where a pixel falls in a texture, in all its levels: the same for the textures of a
// material that have the same shape (`vt_alike`).
struct VirtualPlace {
    // In the picture, from 0 to 1, with the repetitions taken away.
    uv: vec2<f32>,
    // The same with them, for the ordinary texture, and from a pixel to the next ones.
    free: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
    // Texels of level 0.
    size: vec2<f32>,
    // The level whose texels are as large as the pixel.
    wanted: f32,
    // Levels cut into tiles: from there on they are in the ordinary texture.
    levels: i32,
}

// What was read, for the view modes.
struct VirtualLook {
    index: u32,
    place: VirtualPlace,
    level: f32,
    entry: u32,
}

// Whether what is read is asked for as well: only where the camera sees it, on the pixels
// that `vt_asks` says.
var<private> vt_asking: bool = false;
// The first virtual texture that the pixel read.
var<private> vt_seen: VirtualLook;

// The sides where a texture does not repeat, as its file says.
fn vt_clamped(index: u32) -> vec2<bool> {
    let kind = vt_words[index * 16u + 2u];
    return vec2<bool>((kind & 0x10000u) != 0u, (kind & 0x20000u) != 0u);
}

// The place of a pixel in the texture number `index`: `dx`, `dy` go from a pixel to the next
// ones, in UVs.
fn vt_place(index: u32, clamped: vec2<bool>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> VirtualPlace {
    let at = index * 16u;
    var place: VirtualPlace;
    place.levels = i32(vt_words[at + 2u] & 0xffu);
    // The pictures of a UDIM set: the first one is the lowest on the left.
    let pictures = vt_words[at + 14u];
    let rows = f32(max(pictures >> 16u, 1u));
    let scale = 1.0 / vec2<f32>(f32(max(pictures & 0xffffu, 1u)), rows);
    place.free = vec2<f32>(uv.x, uv.y + rows - 1.0) * scale;
    place.dx = dx * scale;
    place.dy = dy * scale;
    place.size = vec2<f32>(f32(vt_words[at]), f32(vt_words[at + 1u]));
    let half_texel = 0.5 / max(place.size, vec2<f32>(1.0));
    place.uv = select(fract(place.free), clamp(place.free, half_texel, 1.0 - half_texel), clamped);
    let across = length(place.dx * place.size);
    let down = length(place.dy * place.size);
    place.wanted = log2(max(max(min(across, down), max(across, down) / VT_ANISOTROPY), 1e-7));
    return place;
}

// The place of a point seen by who has no derivatives: `lod` is the level of the texture that
// a pixel reads.
fn vt_place_at(index: u32, clamped: vec2<bool>, uv: vec2<f32>, lod: f32) -> VirtualPlace {
    let texel = exp2(lod) / max(vt_texels_in_uv(index), vec2<f32>(1.0));
    return vt_place(index, clamped, uv, vec2<f32>(texel.x, 0.0), vec2<f32>(0.0, texel.y));
}

// The texels in a unit of the UVs.
fn vt_texels_in_uv(index: u32) -> vec2<f32> {
    let at = index * 16u;
    let pictures = vt_words[at + 14u];
    return vec2<f32>(f32(vt_words[at]), f32(vt_words[at + 1u]))
        / vec2<f32>(f32(max(pictures & 0xffffu, 1u)), f32(max(pictures >> 16u, 1u)));
}

// One of the five numbers that two words hold, twelve bits each (`pack` in `stream.rs`).
fn vt_packed(words: vec2<u32>, k: u32) -> u32 {
    switch k {
        case 0u: { return words.x & 0xfffu; }
        case 1u: { return (words.x >> 12u) & 0xfffu; }
        case 2u: { return (words.x >> 24u) | ((words.y & 0xfu) << 8u); }
        case 3u: { return (words.y >> 4u) & 0xfffu; }
        default: { return (words.y >> 16u) & 0xfffu; }
    }
}

// Whether two textures have the same places.
fn vt_alike(a: u32, b: u32) -> bool {
    let at = vec2<u32>(a, b) * 16u;
    return vt_words[at.x] == vt_words[at.y] && vt_words[at.x + 1u] == vt_words[at.y + 1u]
        && vt_words[at.x + 14u] == vt_words[at.y + 14u];
}

// The level to read: a coarser one when the tiles that are seen do not fit in the memory.
fn vt_wanted(index: u32, place: VirtualPlace) -> f32 {
    return max(place.wanted + bitcast<f32>(vt_words[index * 16u + 3u]), 0.0);
}

// The word of the table for the tile under a pixel in a level.
fn vt_index(index: u32, place: VirtualPlace, level: i32) -> u32 {
    let texels = place.size * exp2(f32(-level));
    let pages = vec2<u32>(ceil(texels / VT_PAGE));
    let page = min(vec2<u32>(place.uv * texels / VT_PAGE), pages - 1u);
    return vt_words[index * 16u + 4u + u32(level)] + page.y * pages.x + page.x;
}

fn vt_entry(index: u32, place: VirtualPlace, level: i32) -> u32 {
    return vt_words[vt_words[2] + vt_index(index, place, level)];
}

// The texels of a tile that is there.
fn vt_texels(index: u32, place: VirtualPlace, entry: u32, level: i32) -> vec4<f32> {
    let texels = place.size * exp2(f32(-level));
    let at = place.uv * texels;
    let page = min(floor(at / VT_PAGE), ceil(texels / VT_PAGE) - 1.0);
    let slot = entry & 0xffffu;
    let in_layer = slot % (VT_SLOTS * VT_SLOTS);
    let corner = vec2<f32>(vec2<u32>(in_layer % VT_SLOTS, in_layer / VT_SLOTS)) * VT_SLOT;
    let uv = (corner + VT_BORDER + at - page * VT_PAGE) / VT_ATLAS_SIDE;
    let layer = i32(slot / (VT_SLOTS * VT_SLOTS));
    let longest = max(max(length(place.dx * texels), length(place.dy * texels)), 1e-6);
    let to_atlas = texels * min(1.0, VT_REACH / longest) / VT_ATLAS_SIDE;
    let ddx = place.dx * to_atlas;
    let ddy = place.dy * to_atlas;
    let kind = (vt_words[index * 16u + 2u] >> 8u) & 0xffu;
    if kind == 0u {
        return textureSampleGrad(vt_color, vt_sampler, uv, layer, ddx, ddy);
    }
    if kind == 1u {
        return textureSampleGrad(vt_linear, vt_sampler, uv, layer, ddx, ddy);
    }
    return vec4<f32>(textureSampleGrad(vt_normal, vt_sampler, uv, layer, ddx, ddy).xy, 0.0, 1.0);
}

// What the tiles say of a place, and how much of the ordinary texture is to be added.
struct VirtualTexel {
    texel: vec4<f32>,
    small: f32,
}

// The tiles under a place: the finest one that is there, blended with the coarser one. One
// that has just come appears little by little.
fn vt_tiles(index: u32, place: VirtualPlace) -> VirtualTexel {
    let nothing = VirtualTexel(vec4<f32>(0.0), 1.0);
    let wanted = vt_wanted(index, place);
    let first = vt_seen.index == 0u;
    if first {
        vt_seen = VirtualLook(index, place, f32(place.levels), 0u);
    }
    if wanted >= f32(place.levels) {
        return nothing;
    }
    if vt_asking {
        vt_ask(index, place);
    }
    var level = i32(floor(wanted));
    var entry = 0u;
    loop {
        entry = vt_entry(index, place, level);
        if entry != 0u || level + 1 >= place.levels {
            break;
        }
        level += 1;
    }
    if entry == 0u {
        return nothing;
    }
    let appeared = f32((entry >> 16u) & 31u) / 31.0;
    let at = max(wanted, f32(level) + 1.0 - appeared);
    let near = i32(floor(at));
    let part = at - f32(near);
    if first {
        vt_seen.level = at;
    }
    if near >= place.levels {
        return nothing;
    }
    // A tile is never there without the coarser ones behind it.
    if near > level {
        entry = vt_entry(index, place, near);
    }
    if first {
        vt_seen.entry = entry;
    }
    let fine = vt_texels(index, place, entry, near);
    if part <= 0.01 {
        return VirtualTexel(fine, 0.0);
    }
    let coarse = near + 1;
    if coarse >= place.levels {
        return VirtualTexel(fine * (1.0 - part), part);
    }
    let behind = vt_entry(index, place, coarse);
    if behind == 0u {
        return VirtualTexel(fine, 0.0);
    }
    return VirtualTexel(mix(fine, vt_texels(index, place, behind, coarse), part), 0.0);
}

// The texture at a place. `small` is the ordinary texture with the levels that are not cut
// into tiles, and its sampler: what is seen from afar, and what is seen of a tile that is not
// there yet.
fn vt_read(index: u32, place: VirtualPlace, small: texture_2d<f32>, small_sampler: sampler) -> vec4<f32> {
    let tiles = vt_tiles(index, place);
    if tiles.small <= 0.0 {
        return tiles.texel;
    }
    return tiles.texel + tiles.small * textureSampleGrad(small, small_sampler, place.free, place.dx, place.dy);
}

// Whether a pixel is the one of its square that asks for tiles in this frame.
fn vt_asks(pixel: vec2<u32>) -> bool {
    let turn = vt_words[0];
    return all(pixel % VT_STEP == vec2<u32>(turn & 0xffu, turn >> 8u));
}

// Asks for the tile a place would like.
fn vt_ask(index: u32, place: VirtualPlace) {
    let wanted = vt_wanted(index, place);
    if wanted >= f32(place.levels) {
        return;
    }
    let page = vt_index(index, place, i32(floor(wanted)));
    let word = VT_REQUEST_CAPACITY + 1u + (page >> 5u);
    let bit = 1u << (page & 31u);
    if (atomicOr(&vt_requests[word], bit) & bit) != 0u {
        return;
    }
    let at = atomicAdd(&vt_requests[0], 1u);
    if at < VT_REQUEST_CAPACITY {
        atomicStore(&vt_requests[at + 1u], page);
    }
}

// The view mode, 0 for none (`Ground.view`).
fn vt_view() -> u32 {
    return vt_words[1];
}

fn vt_level_color(level: f32) -> vec3<f32> {
    let hue = fract(level * 0.381966);
    return saturate(abs(fract(hue + vec3<f32>(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0) * 0.8 + 0.1;
}

// The texture number `index` where the UVs are `uv`: the place and the reading together, for
// who reads one texture at a time.
fn vt_sample(index: u32, clamped: vec2<bool>, small: texture_2d<f32>, small_sampler: sampler, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    return vt_read(index, vt_place(index, clamped, uv, dx, dy), small, small_sampler);
}

// What a view mode shows in place of the colour of a material: the first virtual texture it
// read, grey if there is none.
fn vt_view_color(color: vec3<f32>) -> vec3<f32> {
    let look = vt_seen;
    let grey = vec3<f32>(dot(color, vec3<f32>(0.2126, 0.7152, 0.0722)));
    if look.index == 0u {
        return grey * 0.5 + 0.02;
    }
    if vt_view() == 2u {
        return vt_level_color(floor(look.level));
    }
    if vt_view() == 3u {
        // Green what is as sharp as it should be, up to red three levels away.
        let off = look.level - clamp(look.place.wanted, 0.0, f32(look.place.levels));
        return mix(vec3<f32>(0.05, 0.6, 0.1), vec3<f32>(0.9, 0.05, 0.02), saturate((off - 0.5) / 2.5));
    }
    // Each tile a colour of its own, with its border; the ordinary texture stays grey.
    if look.entry == 0u {
        return mix(grey, vec3<f32>(0.3), 0.4);
    }
    let texels = look.place.size * exp2(-floor(look.level));
    let page = fract(look.place.uv * texels / VT_PAGE);
    let slot = f32(look.entry & 0xffffu);
    let tone = fract(vec3<f32>(slot) * vec3<f32>(0.754877, 0.569840, 0.447214) + vec3<f32>(0.1, 0.4, 0.7));
    let edge = min(min(page.x, page.y), min(1.0 - page.x, 1.0 - page.y));
    return mix(mix(color, tone, 0.55), vec3<f32>(1.0), step(edge, 0.012));
}
