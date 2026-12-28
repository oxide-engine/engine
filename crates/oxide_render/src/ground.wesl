// Reading the runtime virtual texture of the ground (`ground.rs`): what the terrain looks
// like around the camera, drawn once and kept.
//
// Its levels are the layers of an array, each twice as wide as the one before and with as
// many texels. A point of the ground always falls on the same texel of a level, whatever
// the camera does: the textures repeat, and the new ground takes the place of the ground
// left behind.

struct Ground {
    local_from_world: mat4x4<f32>,
    world_from_local: mat4x4<f32>,
    // The camera the levels follow, in the space of the terrain.
    eye: vec3<f32>,
    // Texels per side of a level.
    size: f32,
    // Metres from the camera: where the relief begins to go flat, and where it is.
    relief: vec2<f32>,
    // The first level that can be read: the finer ones are still to be drawn.
    finest: f32,
    // How many levels there are: 0, there is no ground to read.
    levels: f32,

    // The pages of the look (`ground_pages.wesl`). Where they are, in the space of the
    // terrain: the smallest and the largest X and Y.
    area: vec4<f32>,
    // Metres per texel of level 0.
    page_texel: f32,
    // Levels given up because the atlas does not hold what is seen.
    page_bias: f32,
    // How many levels of pages there are: 0, there are none.
    page_levels: u32,
    // Pages per side of the window of a level.
    page_window: u32,
    // Slots per side of a layer of the atlas, and texels.
    atlas_slots: u32,
    atlas_side: f32,
    // 1: the terrain reads the pages. 0: its layers, as if there were none.
    terrain_reads: u32,
    // Bits of `VIEW_*` in `ground_pages.wesl`.
    view: u32,
    // First page of the window of each level: two levels per vector.
    page_origins: array<vec4<i32>, 8>,
    // The page table: per level, a word for each page of its window.
    page_table: array<u32>,
}

// `REACH` in `ground.rs`: metres per side of the first level.
const GROUND_REACH: f32 = 10.24;

// Where to read a point of the ground: two levels to blend.
struct GroundPlace {
    uv: vec2<f32>,
    coarse_uv: vec2<f32>,
    level: i32,
    coarse_level: i32,
    // How much the coarser one counts.
    blend: f32,
    // 0 beyond the last level, where nothing is known.
    inside: f32,
}

// `xy`: the point in the space of the terrain. `wanted`: how large its texels may be, in
// metres. The rest comes from `Ground`.
fn ground_place(xy: vec2<f32>, wanted: f32, eye: vec2<f32>, size: f32, finest: f32, levels: f32) -> GroundPlace {
    let away = abs(xy - eye);
    let distance = max(max(away.x, away.y), 0.001);
    let texel = GROUND_REACH / size;
    // How far the first level surely reaches: its window follows the camera in steps.
    let sure = (0.5 * size - 10.0) * texel;
    let level = max(max(log2(distance / sure), log2(max(wanted, 0.0001) / texel) - 1.0), finest - 1.0);
    let last = max(levels - 1.0, 0.0);
    let near = clamp(floor(level) + 1.0, 0.0, last);
    let far = min(near + 1.0, last);
    var place: GroundPlace;
    place.uv = xy / (GROUND_REACH * exp2(near));
    place.coarse_uv = xy / (GROUND_REACH * exp2(far));
    place.level = i32(near);
    place.coarse_level = i32(far);
    place.blend = saturate(level + 1.0 - near);
    place.inside = select(0.0, 1.0 - smoothstep(0.8, 1.0, distance / (sure * exp2(last))), levels > 0.5);
    return place;
}
