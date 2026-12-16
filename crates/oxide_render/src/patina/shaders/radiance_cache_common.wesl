// Radiance cache (ch. 06 §2): types, constants and functions common to the update and
// to the lookup. No bindings here.

// Probe clipmaps around the camera and grid per clipmap.
const RC_CLIPMAPS: u32 = 4u;
const RC_GRID: u32 = 48u;
// Resolution of the rays of a probe (16×16) and of the final probe with the border.
const RC_RES: u32 = 16u;
const RC_FINAL_RES: u32 = 18u;
// Probe atlas: 128 per row, at most 8192 probes.
const RC_ATLAS_PROBES_X: u32 = 128u;
const RC_MAX_PROBES: u32 = 8192u;
// Temporary filter atlas: 32 probes per row, at most 1024 traced per frame.
const RC_TEMP_PROBES_X: u32 = 32u;
const RC_MAX_TRACES: u32 = 1024u;
// Values of the indirection.
const RC_EMPTY: u32 = 0xFFFFFFFFu;
const RC_USED: u32 = 0xFFFFFFFEu;
// Frames for which a probe no longer marked stays alive (opaque: 8).
const RC_FRAMES_TO_KEEP: u32 = 8u;
const RC_SQRT3: f32 = 1.7320508;
const RC_PI: f32 = 3.14159265;

struct CacheParams {
    // xyz: corner of the clipmap; w: side of the cell.
    clipmaps: array<vec4<f32>, 4>,
    // The same as in the previous frame (to move the surviving probes).
    previous: array<vec4<f32>, 4>,
    // x: frame (from 1); y: budget of traced probes; z: flags (1 = reset, 2 = active);
    // w: number of screen probes.
    info: vec4<u32>,
    // x: pre-exposure; y: maximum ray distance; z: weight of the new frame;
    // w: maximum angle of the spatial filter (radians).
    values: vec4<f32>,
    // Sky radiance (linear).
    // w: maximum radiance of a ray (not pre-exposed).
    sky: vec4<f32>,
};

struct ProbeRecord {
    // bit 0..7 x, 8..15 y, 16..23 z, 24..26 clipmap, 31 valid.
    coord: u32,
    // Priority bucket (0 = never traced).
    bucket: u32,
    last_used: u32,
    // 0 = never traced.
    last_traced: u32,
};

const RC_FLAG_RESET: u32 = 1u;
const RC_FLAG_ENABLED: u32 = 2u;
// Irradiance field instance (Low quality): TMin 0 and irradiance SH per probe.
const RC_FLAG_IRRADIANCE: u32 = 8u;
// vec4 per probe in the SH buffer: r, g, b (L00, L1-1, L10, L11), validity.
const RC_SH_STRIDE: u32 = 4u;

fn rc_pack(coord: vec3<u32>, level: u32) -> u32 {
    return coord.x | (coord.y << 8u) | (coord.z << 16u) | (level << 24u) | 0x80000000u;
}

fn rc_valid(record: ProbeRecord) -> bool {
    return (record.coord >> 31u) != 0u;
}

fn rc_coord(record: ProbeRecord) -> vec3<u32> {
    return vec3(record.coord & 0xFFu, (record.coord >> 8u) & 0xFFu, (record.coord >> 16u) & 0xFFu);
}

fn rc_level(record: ProbeRecord) -> u32 {
    return (record.coord >> 24u) & 7u;
}

// The clipmaps sit side by side along X in the indirection volume.
fn rc_texel_index(coord: vec3<u32>, level: u32) -> u32 {
    return (coord.z * RC_GRID + coord.y) * (RC_GRID * RC_CLIPMAPS) + level * RC_GRID + coord.x;
}

// Continuous coordinates in the clipmap: probe k has its centre at k + 0.5.
fn rc_grid_position(clipmap: vec4<f32>, p: vec3<f32>) -> vec3<f32> {
    return (p - clipmap.xyz) / clipmap.w;
}

// Fade at the edge of the clipmap, with a band of one cell (§2.3.2).
fn rc_fade(coord: vec3<f32>) -> f32 {
    let low = saturate(coord - 0.5);
    let high = saturate(f32(RC_GRID) - 0.5 - coord);
    return min(min(min(low.x, low.y), low.z), min(min(high.x, high.y), high.z));
}

fn rc_probe_center(clipmap: vec4<f32>, coord: vec3<u32>) -> vec3<f32> {
    return clipmap.xyz + (vec3<f32>(coord) + 0.5) * clipmap.w;
}

// First useful ray of a probe: the nearest light belongs to the consumer.
fn rc_probe_t_min(cell: f32) -> f32 {
    return RC_SQRT3 * cell;
}

// Corner of the atlas of a probe (in texels).
fn rc_atlas_origin(probe: u32, res: u32) -> vec2<u32> {
    return vec2(probe % RC_ATLAS_PROBES_X, probe / RC_ATLAS_PROBES_X) * res;
}

fn rc_sign(v: f32) -> f32 {
    return select(1.0, -1.0, v < 0.0);
}

// Equal-area octahedral map from the square [0, 1]² to the sphere (§2.3.9).
fn rc_square_to_sphere(uv: vec2<f32>) -> vec3<f32> {
    let p = uv * 2.0 - 1.0;
    let d = 1.0 - (abs(p.x) + abs(p.y));
    let r = 1.0 - abs(d);
    let phi = select(0.0, ((abs(p.y) - abs(p.x)) / r + 1.0) * RC_PI / 4.0, r > 0.0);
    let s = r * sqrt(max(2.0 - r * r, 0.0));
    return normalize(vec3(s * rc_sign(p.x) * abs(cos(phi)), s * rc_sign(p.y) * abs(sin(phi)), rc_sign(d) * (1.0 - r * r)));
}

// The inverse: direction → [0, 1]².
fn rc_sphere_to_square(dir: vec3<f32>) -> vec2<f32> {
    let a = abs(dir);
    let r = sqrt(max(1.0 - a.z, 0.0));
    var phi = atan2(min(a.x, a.y), max(max(a.x, a.y), 1e-12)) * 2.0 / RC_PI;
    if a.x < a.y {
        phi = 1.0 - phi;
    }
    var uv = vec2(r - phi * r, phi * r);
    if dir.z < 0.0 {
        uv = 1.0 - uv.yx;
    }
    uv = vec2(uv.x * rc_sign(dir.x), uv.y * rc_sign(dir.y));
    return uv * 0.5 + 0.5;
}
