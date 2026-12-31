// The levels of a frame, for whoever draws into the pages of a virtual shadow map
// (`virtual_shadows/clipmap.rs`, `docs/virtual-shadow-maps.md`): the passes that manage the
// pages, and Facet's culling and raster. Binding 37 of group 0 in all of them.

/// One level: `Level` in `clipmap.rs`, with the codes turned into numbers.
struct VsmLevel {
    /// The page the anchor is in.
    anchor_page: vec2<i32>,
    /// The first page of the window.
    window: vec2<i32>,
    /// Where the anchor is in its page, in metres.
    offset: vec2<f32>,
    /// The depth of the anchor.
    depth: f32,
    epoch: u32,
}

/// `GpuFrame` in `virtual_shadows/mod.rs`.
struct VsmFrame {
    /// The axes of the light: `x` and `y` across it, `z` towards it.
    axis_x: vec4<f32>,
    axis_y: vec4<f32>,
    axis_z: vec4<f32>,
    /// A point in whole metres near the camera: positions are taken from here.
    anchor: vec4<f32>,
    /// The camera the levels follow, and in `w` the size of one of its pixels a metre away.
    eye: vec4<f32>,
    /// `r.shadows.virtual.resolution_bias`.
    bias: f32,
    frame: u32,
    light_epoch: u32,
    /// Physical pages in the pool, the reserved ones included.
    pool_pages: u32,
    /// Pages along the side of a layer of the pool.
    layer_pages: u32,
    /// Pages that may be drawn in a frame.
    places: u32,
    /// Places along the side of the scratch texture.
    scratch_pages: u32,
    /// 1: nothing kept from the frames before.
    reset: u32,
    /// The squares of pages Bevy drew its meshes into in this frame, and the pages along
    /// the side of one.
    squares: u32,
    square_pages: u32,
    /// The first so many levels draw what moves again at every frame, into pages of their own.
    moving_levels: u32,
    /// How many such pages there may be in a frame: the physical pages after `pool_pages`.
    moving_pages: u32,
    /// The levels what moves is drawn in, a bit each. The pages of the others take it from the
    /// page they are in of the next wider level that is ([`vsm_moving_from`]).
    moving_drawn: u32,
    /// By how much the light turned since the frame before, around the camera, in radians.
    turn: f32,
    /// Texels the shape of what moves may be off by (`r.shadows.virtual_moving_error`).
    moving_error: f32,
    /// What has a smaller radius than this, in texels, is not drawn: where it stands the
    /// lighting reads the shadow from above it (`r.shadows.virtual_normal_offset`).
    smallest: f32,
    /// Of the error the camera sees in the shape of what moves, how much counts: 1 up to the
    /// rows of a window of 1080 with upscaling, less the more there are. The penumbra it is
    /// seen through is as wide on any screen.
    moving_seen: f32,
    pad_a: f32,
    pad_b: f32,
    pad_c: f32,
    /// For each level the last frame in which what stands still changed and nobody said
    /// where: a page drawn before it may not be as it would be drawn now.
    changed_at: array<u32, 16>,
    levels: array<VsmLevel, 16>,
    /// What the lighting reads, as it is written into the texels of the pool.
    params: array<u32, 144>,
}

@group(0) @binding(37) var<storage, read> vsm_frame: VsmFrame;

const VSM_LEVELS: u32 = 16u;
const VSM_PAGE: i32 = 128;
const VSM_LEVEL_PAGES: i32 = 128;
const VSM_LEVEL_TEXELS: f32 = 16384.0;
/// Metres along a texel of the first level.
const VSM_FIRST_TEXEL: f32 = 0.0003125;
/// Texels a level tells depths apart over, each way.
const VSM_DEPTH_TEXELS: f32 = 524288.0;
/// The words of a level in the places of a frame: for each page of its table the place it is
/// drawn into ([`vsm_place_code`]; 0: not drawn), then seven coarser tables that say whether any
/// page under them is drawn. Sixteen levels for what stands still, then sixteen for what moves:
/// a caster is drawn into one or the other ([`VSM_MOVING`]).
const VSM_LEVEL_WORDS: u32 = 21845u;
/// Added to a level: its pages for what moves.
const VSM_MOVING: u32 = 16u;
/// The level (texels of 2 cm) in which the pixels of finer ones look for what is so high above
/// them that its penumbra is wider than the filter of their own (`vsm_sun_shadow`).
const VSM_SOFT_LEVEL: u32 = 6u;
/// The hardware raster draws a cluster into a square of so many pages a side, its viewport
/// (`BLOCK` in `facet/render/virtual_shadows.rs`).
const VSM_BLOCK: i32 = 4;

fn vsm_texel(level: u32) -> f32 {
    return VSM_FIRST_TEXEL * f32(1u << level);
}

/// Where the coarser table `mip` of a level begins, in its words.
fn vsm_mip_offset(mip: u32) -> u32 {
    // 16384 * (1 + 1/4 + ... + 1/4^(mip-1)) = (16384 * 4 - 16384 * 4 / 4^mip) / 3.
    return (65536u - (65536u >> (2u * mip))) / 3u;
}

/// Where a place is in the scratch texture: its column and its row in a byte each, plus one.
/// (Whoever draws a texel asks: with the number of the place each of them divided by one that
/// the shader does not know, which takes tens of instructions.)
fn vsm_place_code(place: u32) -> u32 {
    return ((place / vsm_frame.scratch_pages) << 8u) + place % vsm_frame.scratch_pages + 1u;
}

/// The first texel of a place, from its code.
fn vsm_place_corner(code: u32) -> vec2<u32> {
    return vec2((code - 1u) & 0xffu, (code - 1u) >> 8u) * u32(VSM_PAGE);
}

/// The level the pages of a level take what moves from: itself if it is drawn there.
fn vsm_moving_from(level: u32) -> u32 {
    return level + firstTrailingBit(vsm_frame.moving_drawn >> level);
}

/// The finest of the levels that take what moves from one it is drawn in.
fn vsm_moving_to(level: u32) -> u32 {
    return 32u - countLeadingZeros(vsm_frame.moving_drawn & ((1u << level) - 1u));
}

/// A point of the world in texels of a level, from the corner of the page of the anchor.
fn vsm_texels(level: u32, world: vec3<f32>) -> vec2<f32> {
    let from_anchor = world - vsm_frame.anchor.xyz;
    let across = vec2(dot(vsm_frame.axis_x.xyz, from_anchor), dot(vsm_frame.axis_y.xyz, from_anchor));
    return (across + vsm_frame.levels[level].offset) / vsm_texel(level);
}

/// The depth of a point of the world in a level: 1 towards the light.
fn vsm_depth(level: u32, world: vec3<f32>) -> f32 {
    let from_anchor = world - vsm_frame.anchor.xyz;
    return vsm_frame.levels[level].depth + dot(vsm_frame.axis_z.xyz, from_anchor) * (0.5 / (vsm_texel(level) * VSM_DEPTH_TEXELS));
}

/// The level whose texels are about as large as a pixel that is `footprint` metres wide,
/// `distance` metres from the camera. `level_of` in `clipmap.rs`.
fn vsm_level_of(footprint: f32, distance: f32, bias: f32) -> u32 {
    let wanted = floor(log2(max(footprint / VSM_FIRST_TEXEL, 1e-6)) + bias);
    let reach = ceil(log2(max(distance / (VSM_FIRST_TEXEL * 7168.0), 1e-6)));
    return u32(clamp(max(wanted, reach), 0.0, 15.0));
}

/// Where a page is in the table of its level: around.
fn vsm_slot(page: vec2<i32>) -> u32 {
    let wrapped = page & vec2(VSM_LEVEL_PAGES - 1);
    return u32(wrapped.y * VSM_LEVEL_PAGES + wrapped.x);
}
